//! Prepare and verify the trees before recording the stash. Publish the
//! entry together with the checkout that puts the working files back.
use super::{Saved, StashEnd, Stashed};
use crate::{
    AddOptions, CommitProgress, Error, Repo, Result,
    checkout::Goal,
    format::{Id, hex, stop},
    index::Prepared,
    model::{Commit, State, Tree, changed_paths, copy_paths, save_tree},
    pages::Level,
    reflog::subject,
};
use std::path::Path;

impl Saved {
    /// Keep the committed version outside the pathspec. Both trees use
    /// the same path selection that add made before reading any files.
    fn selected(
        repo: &Repo,
        head: &Tree,
        before: Tree,
        after: Tree,
        paths: Option<&[String]>,
    ) -> Result<Self> {
        let side = |tree: Tree| {
            let Some(paths) = paths else { return tree };
            let mut selected = head.clone();
            copy_paths(&mut selected, paths, &tree);
            selected
        };
        let index = side(before);
        let mut work = side(after);
        let mut loose = Tree::new();
        for (path, &id) in &work {
            repo.can_stash(path, id)?;
            if !repo.state.tracked.contains_key(path) && !head.contains_key(path) {
                loose.insert(path.clone(), id);
            }
        }
        for p in loose.keys() {
            work.remove(p);
        }
        Ok(Self { index, work, loose })
    }

    /// Both versions must be readable, even when only the index differs.
    fn verify(&self, repo: &Repo, staged: &State, head: &Tree) -> Result<()> {
        let saved = self
            .index
            .iter()
            .chain(&self.work)
            .chain(&self.loose)
            .filter_map(|(p, id)| (head.get(p) != Some(id)).then_some((p.as_str(), *id)));
        repo.check_saved(&repo.store_for(staged)?, saved)
    }
}

impl Repo {
    /// The index and any untracked files become parents of the working commit.
    fn record_stash(&mut self, tip: Id, saved: &Saved, message: Option<&str>) -> Result<Id> {
        let on = match &self.state.head {
            Some(branch) => branch.clone(),
            None => "(no branch)".into(),
        };
        let last = self.commit_obj(tip)?;
        let at = format!("{} {}", &hex(&tip)[..12], subject(&last.message));
        let notes = self.notes_now();
        if !notes.is_empty() {
            self.raise(Level::Notes)?
        }
        self.raise(Level::Merges)?;
        let time = crate::repo::now()?;
        let record = |parent: Option<Id>, merged: Vec<Id>, tree: &Tree, message: String| {
            Commit {
                parent,
                merged,
                tree: save_tree(&self.db.join("manifests"), tree)?,
                time,
                message,
                notes: notes.clone(),
            }
            .save(&self.db.join("commits"))
        };
        let mut merged = vec![record(
            Some(tip),
            Vec::new(),
            &saved.index,
            format!("index on {on}: {at}"),
        )?];
        if !saved.loose.is_empty() {
            let message = format!("untracked files on {on}: {at}");
            merged.push(record(None, Vec::new(), &saved.loose, message)?)
        }
        let message = match message {
            Some(message) => format!("On {on}: {}", subject(message)),
            None => format!("WIP on {on}: {at}"),
        };
        record(Some(tip), merged, &saved.work, message)
    }

    /// Put aside what differs from the last commit, in the index and in the working
    /// files, and make both what the commit has. With `untracked`, also the files that
    /// are not tracked and not ignored.
    ///
    /// As in Git, what is put aside is a commit of the working files, whose parents are
    /// the last commit, a commit of the index and, if there are any, a commit of the
    /// untracked files. No name leads to them but the stash.
    ///
    /// With `only`, paths, folders and patterns as they are typed in `cwd`, nothing but
    /// these is put aside, and all else stays as it is, staged or not.
    pub fn stash_push(
        &mut self,
        message: Option<&str>,
        untracked: bool,
        cwd: &Path,
        only: &[String],
        progress: impl FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Stashed> {
        self.worktree()?;
        self.mutation()?;
        self.leads()?;
        self.not_merging()?;
        let tip = self.state.tip.ok_or_else(|| {
            Error::invalid("there is no commit yet, and a stash is what differs from one")
                .named("unknown-revision")
        })?;
        let options = AddOptions::new(only.is_empty() && untracked, !untracked, false);
        let (
            _,
            Prepared {
                state: staged,
                head,
                before,
                after,
                selected,
            },
        ) = self.prepare_add(cwd, only, options, true, progress)?;
        stop("stash-staged");
        let saved = Saved::selected(self, &head, before, after, selected.as_deref())?;
        if saved.index == head && saved.work == head && saved.loose.is_empty() {
            return Ok(Stashed::nothing());
        }
        saved.verify(self, &staged, &head)?;
        let stash = self.record_stash(tip, &saved, message)?;
        let keep = |state: &mut State| state.stash.insert(0, stash);
        let paths = selected.map(|_| {
            let mut paths: Vec<_> = changed_paths(&head, &saved.work).cloned().collect();
            paths.extend(saved.loose.into_keys());
            paths
        });
        let files = if paths.as_ref().is_some_and(Vec::is_empty) {
            let mut state = staged;
            keep(&mut state);
            self.publish_stash(state)?;
            Vec::new()
        } else {
            let target = self.committed(hex(&tip), head);
            self.install(
                &target,
                paths.as_deref().unwrap_or_default(),
                true,
                Goal::With(&Goal::Stash(&staged), &keep),
            )?
        };
        Ok(Stashed {
            end: StashEnd::Saved,
            stash: Some(self.stash_entry(0)?),
            files,
            dropped: 0,
        })
    }
}
