//! The index: the content of each file that the next commit takes.
//!
//! Without a lock, `add` stores what a file holds and notes it in the index, and a commit
//! takes the index as it is. With a lock, Git has the index of the project: dvn tracks
//! files and a commit takes them as they are, as it did before there was an index.
use crate::{
    Committed, Error, FileState, Repo, Result, bad,
    checkout::Goal,
    format::*,
    lock,
    model::{State, Tree, save_tree},
    paths,
    repo::{Take, count},
    scan,
};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// The revision that stands for the index, where a commit can stand.
pub const INDEX: &str = ":index";
/// No files at all: what the first commit is compared with.
pub const EMPTY: &str = ":empty";
/// The revision that stands for the commit of `HEAD`, and for no files before the first one.
pub const HEAD: &str = ":head";
/// The file with the names that `status` and `add` pass over, in the syntax of `.gitignore`.
pub const IGNORE: &str = ".dvnignore";

/// Which files `add` takes.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct AddOptions {
    /// Every file below the top folder, and every tracked file that is gone.
    pub all: bool,
    /// Only files that are tracked already.
    pub update: bool,
    /// Also files that `.dvnignore` names.
    pub force: bool,
}
impl AddOptions {
    pub fn new(all: bool, update: bool, force: bool) -> Self {
        Self { all, update, force }
    }
}
/// What `add` staged.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Staged {
    /// The files whose content in the index changed, and how the index has them now,
    /// compared with what it had: `Added`, `Modified` or `Removed`.
    pub files: Vec<(String, FileState)>,
    /// Files that the index had with this content already.
    pub unchanged: u64,
    /// Links and repositories in a folder, which are never followed.
    pub skipped: u64,
    /// Bytes that were added to the packs.
    pub stored_bytes: u64,
    /// Unmerged files that are settled by this.
    pub settled: Vec<String>,
}
/// How far `reset` goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reset {
    /// Only `HEAD` and its branch move. What was committed since is staged.
    Soft,
    /// The index is that of the commit as well. The working files stay.
    Mixed,
    /// The working files are those of the commit as well.
    Hard,
}
/// What `reset` did.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Moved {
    pub head: crate::Head,
    /// The working files that were changed, with `Reset::Hard`.
    pub files: Vec<(String, FileState)>,
    /// The commit where `HEAD` was, if no branch and no tag leads to it any more.
    pub left: Option<String>,
}

/// A file in the status: its path, the working file against the last commit, what is staged
/// of it, and what is not.
pub(crate) type Row = (String, FileState, Option<FileState>, Option<FileState>);
/// The rules of the `.dvnignore` files, each read when a file below it is asked about.
pub struct Ignores<'a> {
    root: &'a Path,
    rules: BTreeMap<String, Option<Gitignore>>,
}
impl<'a> Ignores<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self {
            root,
            rules: BTreeMap::new(),
        }
    }
    /// Whether the rules leave out this file or folder. The rules of a folder come before
    /// those of the folders above it, as in Git.
    pub fn ignored(&mut self, p: &str, folder: bool) -> bool {
        let full = self.root.join(p);
        let mut dir = p;
        loop {
            dir = dir.rsplit_once('/').map_or("", |(dir, _)| dir);
            let root = self.root;
            let rules = self.rules.entry(dir.to_string()).or_insert_with(|| {
                let at = root.join(dir);
                let file = at.join(IGNORE);
                let there = fs::symlink_metadata(&file).is_ok_and(|m| m.is_file());
                there.then(|| {
                    let mut builder = GitignoreBuilder::new(&at);
                    // A line that is no pattern is passed over, as Git does.
                    let _ = builder.add(&file);
                    builder.build().unwrap_or_else(|_| Gitignore::empty())
                })
            });
            if let Some(rules) = rules {
                let found = rules.matched_path_or_any_parents(&full, folder);
                if found.is_ignore() {
                    return true;
                }
                if found.is_whitelist() {
                    return false;
                }
            }
            if dir.is_empty() {
                return false;
            }
        }
    }
}
/// Whether a folder is one that dvn never looks into: its own, that of Git, or another
/// repository.
fn foreign(path: &Path, name: &str, folder: bool) -> bool {
    let own = name.eq_ignore_ascii_case(".dvn") || name.eq_ignore_ascii_case(".git");
    let top = |name: &str| path.join(name).try_exists().unwrap_or(true);
    own || folder && (top(".dvn") || top(".git"))
}

impl Repo {
    /// Whether dvn keeps an index of its own. With a lock, Git has it.
    pub fn indexing(&self) -> Result<bool> {
        self.check_incoming_lock()?;
        // A lock that cannot be read is a lock all the same, and its commands say so.
        Ok(matches!(self.locked(), Ok(None)))
    }
    /// Git can bring a lock into a project without going through start_lock.
    /// The index and a sequence under way still belong to dvn in that case.
    pub(crate) fn check_incoming_lock(&self) -> Result<()> {
        if self.lock().is_none() {
            return Ok(());
        }
        let (what, name) = match self.under_way() {
            Some((operation, _, name)) => (format!("a {operation} was under way"), name),
            None if !self.state.staged.is_empty() => {
                ("files were staged in dvn".into(), "pending-changes")
            }
            None => return Ok(()),
        };
        Err(Error::conflict(format!(
            "dvn.lock appeared while {what}. Move dvn.lock outside the project until you finish that work"
        ))
        .named(name)
        .about(crate::Lock::NAME)
        .next("after moving dvn.lock, see what is pending", "dvn status"))
    }
    fn no_index(&self) -> Result<()> {
        match self.indexing()? {
            true => Ok(()),
            false => Err(Error::invalid(
                "this repository follows Git, which has the index of the project. dvn commits the tracked files as they are",
            )
            .named("follows-git")),
        }
    }
    /// Refuse if the index holds content that is in no commit yet: with a lock there is no
    /// index of dvn any more.
    pub fn nothing_staged(&self) -> Result<()> {
        self.check_incoming_lock()?;
        self.not_merging()?;
        match self.state.staged.is_empty() {
            true => Ok(()),
            false => Err(Error::conflict(
                "files are staged, and with dvn git on the index is that of Git",
            )
            .named("pending-changes")
            .next("commit them first", "dvn commit -m \"...\"")
            .next("or take them out of the index", "dvn restore --staged .")),
        }
    }
    /// The files of the index.
    pub(crate) fn index(&self) -> Result<Tree> {
        Ok(self.state.index(&self.tree(self.state.tip)?))
    }
    fn below<'t>(names: impl Iterator<Item = &'t String>, spec: &str) -> Result<Vec<String>> {
        let spec = paths::Pathspec::new(spec)?;
        Ok(names.filter(|p| spec.matches(p)).cloned().collect())
    }
    /// Store what files hold, and note it in the index. A name stands for a file, or for
    /// every file in a folder, and a tracked file that is gone is staged as removed.
    pub fn add(
        &mut self,
        cwd: &Path,
        inputs: &[String],
        options: AddOptions,
        progress: impl FnMut(crate::CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Staged> {
        let (done, mut state) = self.prepare_add(cwd, inputs, options, false, progress)?;
        if state.tracked != self.state.tracked
            || state.staged != self.state.staged
            || state.packs != self.state.packs
            || state.merge != self.state.merge
        {
            let key = self.stage_stored(&mut state)?;
            self.switch(key, state)?;
        }
        Ok(done)
    }
    /// Store the files without publishing the index. A stash needs both this index
    /// and the one it started with until the entry and the files are in place.
    pub(crate) fn prepare_add(
        &mut self,
        cwd: &Path,
        inputs: &[String],
        options: AddOptions,
        stash: bool,
        mut progress: impl FnMut(crate::CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<(Staged, State)> {
        self.worktree()?;
        self.mutation()?;
        self.no_index()?;
        let head = self.tree(self.state.tip)?;
        let was = self.state.index(&head);
        let mut ignores = Ignores::new(&self.root);
        let mut present = BTreeSet::new();
        let mut gone = BTreeSet::new();
        let mut skipped = 0;
        // An unmerged file is settled by its own name, and not by its folder: nothing in
        // the file shows that it is unmerged.
        let mut settled = BTreeSet::new();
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
            let mut tracked = false;
            for p in self.state.tracked.keys().filter(|p| matcher.matches(p)) {
                tracked = true;
                match paths::inspect(&self.root, p)? {
                    Some(_) => present.insert(p.clone()),
                    None => gone.insert(p.clone()),
                };
            }
            if matcher.pattern() {
                let mut matched = tracked;
                if !options.update {
                    if candidates.is_none() {
                        let (all, more) = self.find_with(cwd, &top, !options.force)?;
                        skipped += more;
                        candidates = Some(all);
                    }
                    for p in candidates.iter().flatten().filter(|p| matcher.matches(p)) {
                        present.insert(p.clone());
                        matched = true;
                    }
                }
                if !matched {
                    return Err(scan::missing(&spec));
                }
                continue;
            }
            let meta = fs::symlink_metadata(cwd.join(input)).ok();
            let folder = meta.as_ref().is_some_and(|m| m.is_dir() && !paths::link(m));
            if !folder && open(&spec) {
                settled.insert(spec.clone());
            }
            // A staged removal belongs in the stash even when nothing is left
            // here to add. With -u a new file in its place is taken as well.
            if stash && !tracked && (options.update || meta.is_none()) && matcher.in_tree(&head) {
                continue;
            }
            if options.update {
                if !tracked && !settled.contains(&spec) {
                    return Err(Error::invalid(format!("{input} is not tracked"))
                        .named("unknown-path")
                        .about(spec)
                        .next("list the files", "dvn status"));
                }
                continue;
            }
            if folder {
                let (found, more) = self.find_with(cwd, std::slice::from_ref(input), true)?;
                skipped += more;
                present.extend(found);
            } else if meta.is_some() {
                let known = self.state.tracked.contains_key(&spec);
                if !known && !options.force && ignores.ignored(&spec, false) {
                    return Err(Error::invalid(format!("{spec} is left out by {IGNORE}"))
                        .named("ignored")
                        .about(spec.clone())
                        .next(
                            "add it all the same",
                            format!("dvn add -f -- {}", crate::word(&spec)),
                        ));
                }
                present.insert(spec);
            } else if !tracked && !settled.contains(&spec) {
                return Err(scan::missing(&spec));
            }
        }
        for p in &present {
            if lock::is_lock(p) {
                return Err(lock::itself(p));
            }
            paths::outside_git(p)?;
        }
        // A program can keep the time and length when it rewrites a dataset.
        // Count unchanged files by the IDs from the same scan that stores them.
        let files: Vec<_> = present.into_iter().collect();
        // Avoid writing another copy of forgotten content even to an unused
        // pack. The stash also checks the IDs it actually got before publishing.
        if stash && !self.forgotten.is_empty() {
            for p in &files {
                if let Some(id) = self.working_id(p, was.get(p).copied())? {
                    self.can_stash(p, id)?;
                }
            }
        }
        let gone: Vec<String> = gone.into_iter().collect();
        let before = self.state.clone();
        for p in &files {
            self.state.tracked.entry(p.clone()).or_insert(None);
        }
        if let Some(merge) = &mut self.state.merge {
            merge.conflicts.retain(|p, _| !settled.contains(p))
        }
        let stored = paths::names(self.state.tracked.keys()).and_then(|()| {
            if files.is_empty() {
                if !gone.is_empty() {
                    let mut index = was.clone();
                    for p in &gone {
                        index.remove(p);
                    }
                    self.state.set_index(&was, &head, &index);
                }
                return Ok(0);
            }
            let take = if stash {
                Take::Stash(&gone)
            } else {
                Take::Stage(&gone)
            };
            let done = self.commit_now(take, &files, &mut progress)?;
            Ok(done.stored_bytes)
        });
        let state = std::mem::replace(&mut self.state, before);
        let stored_bytes = stored?;
        let now = state.index(&head);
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
        Ok((done, state))
    }
    /// Commit what the index holds. Only an empty stage needs a check for unstaged edits.
    pub fn commit_staged(&mut self, message: &str) -> Result<Committed> {
        self.worktree()?;
        self.mutation()?;
        self.no_index()?;
        self.settled()?;
        let merging = self.state.merge.is_some();
        let head = self.tree(self.state.tip)?;
        let index = self.state.index(&head);
        let mut bytes = 0u64;
        for id in index.values() {
            bytes = bytes.saturating_add(self.file_size(*id)?)
        }
        let done = |repo: &Repo, id: Option<Id>, new: bool, (added, modified, removed)| Committed {
            id: id.map(|id| hex(&id)).unwrap_or_default(),
            head: Some(repo.head()),
            new,
            added,
            modified,
            removed,
            tracked_bytes: bytes,
            stored_bytes: 0,
            reused_bytes: bytes,
            repeated_bytes: 0,
            lock_written: false,
            base_bytes: 0,
            amended: None,
        };
        if index == head && !merging && self.amend.is_none() {
            // Nothing is staged. If files changed, the person means them, and has to say so.
            let status = self.status(true)?;
            let changed = status.unstaged.first().map(|(p, _)| p.clone());
            let Some(p) = changed else {
                if self.state.tip.is_none() {
                    return self.commit_files(
                        message,
                        &[],
                        |_| std::ops::ControlFlow::Continue(()),
                    );
                }
                return Ok(done(self, self.state.tip, false, (0, 0, 0)));
            };
            let more = status.unstaged.len() - 1;
            let others = match more {
                0 => String::new(),
                1 => " and 1 other file".into(),
                n => format!(" and {n} other files"),
            };
            return Err(Error::conflict(format!(
                "nothing is staged, and {p}{others} changed since the last commit"
            ))
            .named("nothing-staged")
            .next("stage every change to the tracked files", "dvn add -u")
            .next(
                "commit every tracked file as it is",
                format!("dvn commit -a -m {}", crate::word(message)),
            ));
        }
        // The packs can have changed since add. Check what the index supplies
        // to this commit, even if the working file has since changed again.
        if !self.state.staged.is_empty() {
            let staged = self.state.staged.iter().map(|(p, &id)| (p.as_str(), id));
            self.check_saved(&self.store()?, staged)?;
        }
        let tree = save_tree(&self.db.join("manifests"), &index)?;
        let tip = self.new_commit(tree, message)?;
        let mut state = self.state.clone();
        state.set_tip(Some(tip));
        // The index stays what it is, and is now what the commit has.
        state.staged.clear();
        let key = self.stage_state(&mut state)?;
        self.switch(key, state)?;
        Ok(done(self, Some(tip), true, count(&head, &index)))
    }
    /// Let the index have files as a commit has them, `HEAD` if none is named. The working
    /// files stay. A file that the commit does not have is not tracked any more.
    pub fn unstage(
        &mut self,
        rev: Option<&str>,
        specs: &[String],
    ) -> Result<Vec<(String, FileState)>> {
        self.worktree()?;
        self.mutation()?;
        self.no_index()?;
        let head = self.tree(self.state.tip)?;
        let version = rev.map(|rev| self.version(rev)).transpose()?;
        let source = version.as_ref().map_or(&head, |v| &v.tree);
        let was = self.state.index(&head);
        let mut index = was.clone();
        let mut changed = Vec::new();
        for spec in specs {
            let names = was
                .keys()
                .chain(source.keys())
                .chain(self.state.tracked.keys());
            let names: BTreeSet<String> = Self::below(names, spec)?.into_iter().collect();
            if names.is_empty() {
                return Err(Error::invalid(format!(
                    "neither the index nor the commit has a file {spec}"
                ))
                .named("unknown-path")
                .about(spec.clone())
                .next("list the files", "dvn status"));
            }
            for p in names {
                if self
                    .state
                    .merge
                    .as_ref()
                    .is_some_and(|merge| merge.conflicts.contains_key(&p))
                {
                    if p != *spec {
                        continue;
                    }
                    return Err(Error::conflict(format!(
                        "{p} is unmerged, so nothing of it is staged"
                    ))
                    .named("unmerged")
                    .about(p.clone())
                    .next("go back to before the merge", "dvn merge --abort"));
                }
                let file = source.get(&p);
                if let Some(version) = &version
                    && version.lacks(file.copied())
                {
                    return Err(self.lacking(file.copied(), &p, &version.from));
                }
                match file {
                    Some(id) => index.insert(p, *id),
                    None => index.remove(&p),
                };
            }
        }
        for p in was.keys().chain(index.keys()).collect::<BTreeSet<_>>() {
            match (was.get(p), index.get(p)) {
                (Some(_), None) => changed.push((p.clone(), FileState::Removed)),
                (None, Some(_)) => changed.push((p.clone(), FileState::Added)),
                (Some(a), Some(b)) if a != b => changed.push((p.clone(), FileState::Modified)),
                _ => {}
            }
        }
        let mut state = self.state.clone();
        state.set_index(&was, &head, &index);
        // A file that was tracked without content, and is none of the commit, goes as well.
        for spec in specs {
            for p in Self::below(self.state.tracked.keys(), spec)? {
                let gone = !index.contains_key(&p) && state.tracked.remove(&p).is_some();
                if gone && !was.contains_key(&p) {
                    changed.push((p, FileState::Removed))
                }
            }
        }
        changed.sort_by(|a, b| a.0.cmp(&b.0));
        if state.tracked != self.state.tracked || state.staged != self.state.staged {
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?;
        }
        Ok(changed)
    }
    /// Even when the working file stays, removing the entry can lose the only copy of
    /// what was staged. Check the whole list before changing anything.
    pub(crate) fn check_untrack(&self, names: &[String]) -> Result<()> {
        let staged = &self.state.staged;
        if !self.indexing()? || staged.is_empty() {
            return Ok(());
        }
        let head = self.tree(self.state.tip)?;
        let files: Vec<_> = names
            .iter()
            .filter(|p| staged.contains_key(*p))
            .map(|p| (p.as_str(), head.get(p).copied()))
            .collect();
        for (&(p, committed), found) in files.iter().zip(self.working_ids(&files)) {
            let actual = found?.map(|(id, _)| id);
            self.check_removal(p, committed, actual, true)?;
        }
        Ok(())
    }
    pub(crate) fn check_removal(
        &self,
        p: &str,
        committed: Option<Id>,
        actual: Option<Id>,
        cached: bool,
    ) -> Result<()> {
        let staged = self.state.staged.get(p).copied();
        if staged.is_some() && staged != committed && staged != actual {
            let word = crate::word(p);
            return Err(
                Error::conflict(format!("the staged version of {p} would be lost"))
                    .named("pending-changes")
                    .about(p)
                    .next("see what is staged", format!("dvn diff --staged -- {word}"))
                    .next(
                        "discard that version and stop tracking the file",
                        format!("dvn rm -f --cached -- {word}"),
                    ),
            );
        }
        if !cached && (staged.is_some() || actual.is_some() && actual != committed) {
            let word = crate::word(p);
            return Err(
                Error::conflict(format!("{p} has content that no commit has"))
                    .named("pending-changes")
                    .about(p)
                    .next(
                        "keep the file and stop tracking it",
                        format!("dvn rm --cached -- {word}"),
                    )
                    .next("delete it all the same", format!("dvn rm -f -- {word}")),
            );
        }
        Ok(())
    }
    /// Take files out of the index, and with `cached` leave the working files.
    /// Refuse to lose uncommitted content unless `force` says so.
    pub fn remove(
        &mut self,
        specs: &[String],
        cached: bool,
        force: bool,
        recursive: bool,
    ) -> Result<crate::Tracked> {
        self.worktree()?;
        self.mutation()?;
        let mut names = BTreeSet::new();
        // An unmerged file that is not here is settled as removed.
        let mut settled = Vec::new();
        for spec in specs {
            let found = Self::below(self.state.tracked.keys(), spec)?;
            let folder = !spec.contains(['*', '?']) && found.iter().any(|p| p != spec);
            let merge = self.state.merge.as_ref();
            if found.is_empty() && merge.is_some_and(|merge| merge.conflicts.contains_key(spec)) {
                settled.push(spec.clone());
                continue;
            }
            if found.is_empty() {
                return Err(Error::invalid(format!("{spec} is not tracked"))
                    .named("unknown-path")
                    .about(spec.clone())
                    .next("list the files", "dvn status --json"));
            }
            if folder && !recursive {
                return Err(
                    Error::invalid(format!("{spec} is a folder with tracked files"))
                        .about(spec.clone())
                        .next(
                            "take all of them",
                            format!(
                                "dvn rm -r {}-- {}",
                                if cached { "--cached " } else { "" },
                                crate::word(spec)
                            ),
                        ),
                );
            }
            names.extend(found)
        }
        let names: Vec<String> = names.into_iter().collect();
        let settle = |state: &mut State| {
            if let Some(merge) = &mut state.merge {
                merge.conflicts.retain(|p, _| !settled.contains(p))
            }
        };
        if cached || names.is_empty() {
            if !force {
                self.check_untrack(&names)?;
            }
            let mut state = self.state.clone();
            for p in &names {
                state.tracked.remove(p);
                state.staged.remove(p);
                if let Some(merge) = &mut state.merge {
                    merge.conflicts.remove(p);
                }
            }
            settle(&mut state);
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?;
        } else {
            // A removal is a checkout that leaves none of these files. Keep
            // the backups until the index that omits them is published.
            let target = lock::Version::committed(String::new(), Tree::new());
            self.install(&target, &names, force, Goal::With(&Goal::Remove, &settle))?;
        }
        Ok(crate::Tracked {
            changed: names,
            ..Default::default()
        })
    }
    /// Move `HEAD` and its branch to a commit, and with it the index and the working files
    /// as far as `mode` says.
    pub fn reset(&mut self, mode: Reset, rev: Option<&str>) -> Result<Moved> {
        self.worktree()?;
        self.mutation()?;
        self.leads()?;
        if mode == Reset::Soft || self.state.sequence.is_some() {
            self.not_merging()?
        }
        let name = rev.unwrap_or("HEAD");
        let to = self.resolve(name)?;
        self.doing(|| format!("reset: moving to {name}"));
        let was_tip = self.state.tip;
        let mut files = Vec::new();
        if mode == Reset::Hard {
            files = self.move_head(self.state.head.clone(), Some(to), true)?
        } else {
            self.whole_at(to)?;
            let head = self.tree(self.state.tip)?;
            let target = self.tree(Some(to))?;
            let was = self.state.index(&head);
            let mut state = self.state.clone();
            state.set_tip(Some(to));
            state.merge = None;
            match mode {
                Reset::Soft => state.set_index(&was, &target, &was),
                _ => state.set_index(&was, &target, &target),
            }
            if mode == Reset::Soft {
                // The files that were tracked without content stay so.
                for p in self.state.tracked.keys() {
                    state.tracked.entry(p.clone()).or_insert(None);
                }
            }
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?;
        }
        if let Some(was) = was_tip {
            self.original_head(was);
        }
        let left = match was_tip {
            Some(was) if !self.reached()?.contains(&was) => Some(hex(&was)),
            _ => None,
        };
        Ok(Moved {
            head: self.head(),
            files,
            left,
        })
    }
    /// The files that are not in the index and that no `.dvnignore` leaves out. A folder
    /// without a tracked file is named once, with `/` at its end.
    pub fn untracked(&self) -> Result<Vec<String>> {
        self.worktree()?;
        let mut out = Vec::new();
        let mut ignores = Ignores::new(&self.root);
        self.walk("", &mut ignores, Some(&mut out))?;
        Ok(out)
    }
    /// Look through a folder. With a list, every untracked file goes there. Without one,
    /// this only says whether there is a file at all.
    fn walk(
        &self,
        dir: &str,
        ignores: &mut Ignores,
        mut out: Option<&mut Vec<String>>,
    ) -> Result<bool> {
        let mut entries = Vec::new();
        for item in fs::read_dir(self.root.join(dir))? {
            let item = item?;
            if let Some(name) = item.file_name().to_str() {
                entries.push((name.to_string(), item.path(), item.metadata()?))
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut any = false;
        for (name, path, meta) in entries {
            let folder = meta.is_dir();
            let p = format!("{dir}{name}");
            if paths::link(&meta) || !(folder || meta.is_file()) || foreign(&path, &name, folder) {
                continue;
            }
            if dir.is_empty() && lock::is_lock(&name) {
                continue;
            }
            if !folder {
                if self.state.tracked.contains_key(&p) || ignores.ignored(&p, false) {
                    continue;
                }
                match out.as_deref_mut() {
                    Some(out) => out.push(p),
                    None => return Ok(true),
                }
                any = true;
                continue;
            }
            if ignores.ignored(&p, true) {
                continue;
            }
            let below = format!("{p}/");
            let tracked = self.state.tracked.range(below.clone()..).next();
            let tracked = tracked.is_some_and(|(k, _)| k.starts_with(&below));
            match out.as_deref_mut() {
                Some(out) if tracked => any |= self.walk(&below, ignores, Some(out))?,
                Some(out) => {
                    if self.walk(&below, ignores, None)? {
                        out.push(below);
                        any = true
                    }
                }
                None => {
                    if self.walk(&below, ignores, None)? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(any)
    }
    /// What is staged and what is not, file by file, for a repository with an index. The
    /// first state is that of the working file against the last commit, as before the
    /// index.
    pub(crate) fn index_status(&self, exact: bool) -> Result<Vec<Row>> {
        self.worktree()?;
        let known = self.known()?;
        let head = &known.head;
        let all: BTreeSet<&String> = head.keys().chain(self.state.tracked.keys()).collect();
        let all: Vec<&String> = all.into_iter().collect();
        type Found = (FileState, Option<FileState>, Option<FileState>);
        let against = |id: Id, committed: Option<&Id>| match committed {
            None => FileState::Added,
            Some(old) if *old == id => FileState::Unchanged,
            Some(_) => FileState::Modified,
        };
        let describe = |p: &&String| -> Result<Option<Found>> {
            let p = *p;
            let committed = head.get(p);
            let indexed = self.state.indexed(head, p);
            let staged = match (committed, self.state.tracked.contains_key(p), indexed) {
                (Some(_), false, _) => Some(FileState::Removed),
                (None, true, Some(_)) => Some(FileState::Added),
                (Some(old), true, Some(new)) if *old != new => Some(FileState::Modified),
                _ => None,
            };
            if !self.state.tracked.contains_key(p) {
                return Ok(Some((FileState::Removed, staged, None)));
            }
            let Some(stamp) = scan::stamp(&self.root, p)? else {
                return Ok(Some((FileState::Missing, staged, Some(FileState::Missing))));
            };
            let Some(indexed) = indexed else {
                // Tracked, and nothing of it is stored yet.
                return Ok(Some((FileState::Added, None, Some(FileState::Added))));
            };
            let now = stamp.hint();
            if !exact && let Some(id) = known.id(p, now) {
                let unstaged = (id != indexed).then_some(FileState::Modified);
                return Ok(Some((against(id, committed), staged, unstaged)));
            }
            // Another size is another content, and nothing has to be read to know it.
            let differs = |id: Id| -> Result<bool> {
                let size = self.file_size(id)?;
                Ok(now.is_some_and(|now| now.0 != size))
            };
            if differs(indexed)? {
                let state = match committed {
                    None => Some(FileState::Added),
                    Some(old) if *old == indexed || differs(*old)? => Some(FileState::Modified),
                    Some(_) => None,
                };
                if let Some(state) = state {
                    return Ok(Some((state, staged, Some(FileState::Modified))));
                }
            }
            Ok(None)
        };
        let first = crate::parallel::map(self.limits.threads.min(4), &all, describe);
        let first = first.into_iter().collect::<Result<Vec<_>>>()?;
        let scans: Vec<_> = all
            .iter()
            .zip(&first)
            .filter(|(_, row)| row.is_none())
            .map(|(p, _)| (p.as_str(), self.state.indexed(head, p)))
            .collect();
        let mut found = self.working_ids(&scans).into_iter();
        let mut rows = Vec::with_capacity(all.len());
        for (p, row) in all.iter().zip(first) {
            let (state, staged, unstaged) = match row {
                Some(row) => row,
                None => {
                    let id = found.next().ok_or_else(|| bad("lost a file"))??;
                    let committed = head.get(*p);
                    let indexed = self.state.indexed(head, p);
                    let staged = match (committed, indexed) {
                        (None, Some(_)) => Some(FileState::Added),
                        (Some(old), Some(new)) if *old != new => Some(FileState::Modified),
                        _ => None,
                    };
                    match id.map(|(id, _)| id) {
                        None => (FileState::Missing, staged, Some(FileState::Missing)),
                        Some(id) => {
                            let unstaged = (Some(id) != indexed).then_some(FileState::Modified);
                            (against(id, committed), staged, unstaged)
                        }
                    }
                }
            };
            rows.push((p.to_string(), state, staged, unstaged))
        }
        Ok(rows)
    }
}
