//! The index: the content of each file that the next commit takes.
//!
//! Without a lock, `add` stores what a file holds and notes it in the index, and a commit
//! takes the index as it is. With a lock, Git has the index of the project: dvn tracks
//! files and a commit takes them as they are, as it did before there was an index.

mod add;
mod rules;

use crate::{
    Committed, Error, FileState, Repo, Result,
    checkout::{Goal, Selection},
    format::*,
    lock,
    model::{State, Tree, save_tree},
    paths,
    repo::count,
};
use std::collections::BTreeSet;

pub(crate) use add::Prepared;
pub use rules::Ignores;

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
    /// Commit what the index holds. Only an empty stage needs a check for unstaged edits.
    pub fn commit_staged(&mut self, message: &str) -> Result<Committed> {
        let amend = self.amend.take();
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
        if index == head && !merging && amend.is_none() {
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
        let (tip, action) = self.new_commit(tree, message, amend)?;
        let mut state = self.state.clone();
        state.set_tip(Some(tip));
        // The index stays what it is, and is now what the commit has.
        state.staged.clear();
        let key = self.stage_state(&mut state)?;
        self.switch_logged(key, state, Some(action))?;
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
        for (p, old, new) in crate::model::changes(&was, &index) {
            match (old, new) {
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
            self.install(
                &target,
                Selection::Paths(&names),
                force,
                Goal::With(&Goal::Remove, &settle),
            )?;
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
        let action = format!("reset: moving to {name}");
        let was_tip = self.state.tip;
        let mut files = Vec::new();
        if mode == Reset::Hard {
            files = self.move_head(self.state.head.clone(), Some(to), true, action)?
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
            self.switch_logged(key, state, Some(action))?;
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
}
