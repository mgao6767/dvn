//! Selection for add and stash. Discover each path before reading files,
//! settling conflicts or preparing an index that the caller can publish.
use super::{AddOptions, IGNORE, Ignores, Staged};
use crate::{
    Error, FileState, Repo, Result, lock,
    model::{State, Tree},
    paths, scan,
};
use std::{collections::BTreeSet, fs, path::Path};

#[derive(Default)]
struct Selection {
    present: BTreeSet<String>,
    gone: BTreeSet<String>,
    /// A partial stash also takes matching removals already in the index.
    removed: BTreeSet<String>,
    settled: BTreeSet<String>,
    skipped: u64,
}

/// Both sides of an unpublished add. A stash needs the exact trees that
/// were compared, including files that did not change in this add.
pub(crate) struct Prepared {
    pub state: State,
    pub head: Tree,
    pub before: Tree,
    pub after: Tree,
    pub selected: Option<Vec<String>>,
}
impl Selection {
    /// Tracked files include those missing on disk. A folder walk alone
    /// would miss the removals and any tracked paths that are now ignored.
    fn tracked(&mut self, repo: &Repo, matcher: &paths::Pathspec<'_>) -> Result<bool> {
        let mut paths = Vec::new();
        matcher.select(&repo.state.tracked, &mut paths);
        for &p in &paths {
            match paths::inspect(&repo.root, p)? {
                Some(_) => self.present.insert(p.clone()),
                None => self.gone.insert(p.clone()),
            };
        }
        Ok(!paths.is_empty())
    }
}

impl Repo {
    /// Store what files hold, and note it in the index. A name stands for a file, or for
    /// every file in a folder, and a tracked file that is gone is staged as removed.
    pub fn add(
        &mut self,
        cwd: &Path,
        inputs: &[String],
        options: AddOptions,
        progress: impl FnMut(crate::CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Staged> {
        let (done, Prepared { state, .. }) =
            self.prepare_add(cwd, inputs, options, false, progress)?;
        if state.tracked != self.state.tracked
            || state.staged != self.state.staged
            || state.packs != self.state.packs
            || state.merge != self.state.merge
        {
            let staged = self.stage_stored(state)?;
            self.publish_state(staged, None)?;
        }
        Ok(done)
    }
    /// Store the files without publishing the index. A stash needs both this index
    /// and the one it started with until the entry and the files are in place.
    pub(crate) fn prepare_add(
        &self,
        cwd: &Path,
        inputs: &[String],
        options: AddOptions,
        stash: bool,
        mut progress: impl FnMut(crate::CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<(Staged, Prepared)> {
        self.worktree()?;
        self.mutation()?;
        self.no_index()?;
        let base = self.base()?;
        let was = self.state.index(&base.tree);
        let Selection {
            present,
            gone,
            mut removed,
            skipped,
            settled,
        } = self.select_add(cwd, inputs, options, stash, &base.tree)?;
        let files: Vec<_> = present.into_iter().collect();
        let gone: Vec<_> = gone.into_iter().collect();
        // Avoid writing another copy of forgotten content even to an unused
        // pack. The stash also checks the IDs it actually got before publishing.
        if stash && !self.forgotten.is_empty() {
            for p in &files {
                if let Some(id) = self.working_id(p, was.get(p).copied())? {
                    self.can_stash(p, id)?;
                }
            }
        }
        let mut state = self.state.clone();
        for p in &files {
            state.tracked.entry(p.clone()).or_insert(None);
        }
        if let Some(merge) = &mut state.merge {
            merge.conflicts.retain(|p, _| !settled.contains(p))
        }
        paths::names(state.tracked.keys())?;
        let stored_bytes = self.stage_files(
            &mut state,
            (&base, &was),
            &files,
            &gone,
            stash,
            &mut progress,
        )?;
        // Count unchanged files by the IDs from the same scan that stores them.
        // A program can keep the time and length when rewriting a dataset.
        let now = state.index(&base.tree);
        let mut staged = Vec::new();
        let mut unchanged = 0;
        for p in files.iter().chain(&gone) {
            match (was.get(p), now.get(p)) {
                (None, Some(_)) => staged.push((p.clone(), FileState::Added)),
                (Some(_), None) => staged.push((p.clone(), FileState::Removed)),
                (Some(a), Some(b)) if a != b => staged.push((p.clone(), FileState::Modified)),
                _ => unchanged += 1,
            }
        }
        staged.sort_by(|a, b| a.0.cmp(&b.0));
        let done = Staged {
            files: staged,
            unchanged,
            skipped,
            stored_bytes,
            settled: settled.into_iter().collect(),
        };
        let selected = (stash && !inputs.is_empty()).then(|| {
            removed.extend(files);
            removed.extend(gone);
            removed.into_iter().collect()
        });
        Ok((
            done,
            Prepared {
                state,
                head: base.tree,
                before: was,
                after: now,
                selected,
            },
        ))
    }

    fn select_add(
        &self,
        cwd: &Path,
        inputs: &[String],
        options: AddOptions,
        stash: bool,
        head: &Tree,
    ) -> Result<Selection> {
        let mut selected = Selection::default();
        let partial = stash && !inputs.is_empty();
        let mut ignores = (!options.force).then(|| Ignores::new(&self.root));
        // An unmerged file is settled by its own name, and not by its folder: nothing in
        // the file shows that it is unmerged.
        let open = |p: &str| {
            let merge = self.state.merge.as_ref();
            merge.is_some_and(|merge| merge.conflicts.contains_key(p))
        };
        let top = [".".to_string()];
        let (inputs, cwd) = match (options.all || options.update) && inputs.is_empty() {
            true => (&top[..], self.root.as_path()),
            false => (inputs, cwd),
        };
        let mut candidates = None;
        for input in inputs {
            let spec = self.pathspec(cwd, input)?;
            let matcher = paths::Pathspec::new(&spec)?;
            if partial {
                let mut names = Vec::new();
                matcher.select(head, &mut names);
                let removed = names
                    .into_iter()
                    .filter(|p| !self.state.tracked.contains_key(*p));
                selected.removed.extend(removed.cloned());
            }
            let tracked = selected.tracked(self, &matcher)?;
            if matcher.pattern() {
                if !options.update && candidates.is_none() {
                    let (all, more) = self.find_with(cwd, &top, ignores.as_mut())?;
                    selected.skipped += more;
                    candidates = Some(all);
                }
                let mut matched = tracked || partial && matcher.in_tree(head);
                for p in candidates.iter().flatten().filter(|p| matcher.matches(p)) {
                    selected.present.insert(p.clone());
                    matched = true;
                }
                if !matched {
                    return Err(scan::missing(&spec));
                }
                continue;
            }
            let meta = fs::symlink_metadata(cwd.join(input)).ok();
            let folder = meta.as_ref().is_some_and(|m| m.is_dir() && !paths::link(m));
            if !folder && open(&spec) {
                selected.settled.insert(spec.clone());
            }
            // A staged removal belongs in the stash even when nothing is left
            // here to add. With -u a new file in its place is taken as well.
            if stash && !tracked && (options.update || meta.is_none()) && matcher.in_tree(head) {
                continue;
            }
            if options.update {
                if !tracked && !selected.settled.contains(&spec) {
                    return Err(Error::invalid(format!("{input} is not tracked"))
                        .named("unknown-path")
                        .about(spec)
                        .next("list the files", "dvn status"));
                }
                continue;
            }
            if folder {
                let (found, more) =
                    self.find_with(cwd, std::slice::from_ref(input), ignores.as_mut())?;
                selected.skipped += more;
                selected.present.extend(found);
            } else if meta.is_some() {
                let known = self.state.tracked.contains_key(&spec);
                if !known
                    && ignores
                        .as_mut()
                        .is_some_and(|rules| rules.ignored(&spec, false))
                {
                    return Err(Error::invalid(format!("{spec} is left out by {IGNORE}"))
                        .named("ignored")
                        .about(spec.clone())
                        .next(
                            "add it all the same",
                            format!("dvn add -f -- {}", crate::word(&spec)),
                        ));
                }
                selected.present.insert(spec);
            } else if !tracked && !selected.settled.contains(&spec) {
                return Err(scan::missing(&spec));
            }
        }
        for p in &selected.present {
            if lock::is_lock(p) {
                return Err(lock::itself(p));
            }
            paths::outside_git(p)?;
        }
        Ok(selected)
    }

    /// The files that are meant by these names, in which a folder stands for all files in
    /// it, and how many links and repositories in folders were left out.
    pub fn find(&self, cwd: &Path, inputs: &[String]) -> Result<(Vec<String>, u64)> {
        self.find_with(cwd, inputs, None)
    }
    /// Folder scans and path patterns use the same rules for the entire add.
    /// A tracked file is always eligible, even if a newer rule ignores it.
    fn find_with(
        &self,
        cwd: &Path,
        inputs: &[String],
        mut ignores: Option<&mut Ignores<'_>>,
    ) -> Result<(Vec<String>, u64)> {
        let mut found = BTreeSet::new();
        let mut skipped = 0;
        for input in inputs {
            let full = cwd.join(input);
            let folder = fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir() && !paths::link(&m));
            if !folder {
                found.insert(self.path(cwd, input)?);
                continue;
            }
            // The same rules as for a file, whose name does not matter here.
            let start = self.path(cwd, &format!("{input}/x"))?;
            let mut folders = vec![start[..start.len() - 1].to_string()];
            while let Some(folder) = folders.pop() {
                for item in fs::read_dir(self.root.join(&folder))? {
                    let item = item?;
                    let name = item.file_name();
                    let own = name.eq_ignore_ascii_case(".dvn");
                    if own || name.eq_ignore_ascii_case(".git") {
                        continue;
                    }
                    if folder.is_empty() && name.to_str().is_some_and(lock::is_lock) {
                        continue;
                    }
                    let meta = item.metadata()?;
                    let name = name.to_str().ok_or_else(|| {
                        Error::invalid(format!("a name in {folder} is not UTF-8"))
                            .named("unsupported-path")
                    })?;
                    let path = format!("{folder}{name}");
                    let top = |name| item.path().join(name).try_exists();
                    let other = meta.is_dir() && (top(".dvn")? || top(".git")?);
                    let left_out = ignores.as_deref_mut().is_some_and(|rules| {
                        !self.state.tracked.contains_key(&path)
                            && rules.ignored(&path, meta.is_dir())
                    });
                    if paths::link(&meta) || other || !(meta.is_dir() || meta.is_file()) {
                        skipped += 1
                    } else if left_out {
                        continue;
                    } else if meta.is_dir() {
                        folders.push(path + "/")
                    } else {
                        paths::key(&path).map_err(|e| e.about(path.clone()))?;
                        found.insert(path);
                    }
                }
            }
        }
        Ok((found.into_iter().collect(), skipped))
    }
}
