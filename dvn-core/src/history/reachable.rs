//! Which history is protected by names, work in progress and reflogs.
//! A commit file alone can have outlived the packs that held its data.
use crate::{
    Repo, Result,
    format::Id,
    model::{Commit, State},
};
use std::collections::{BTreeMap, HashSet};

impl Repo {
    /// These commits and every one before them, each once: a commit, then its first
    /// parent and all before it, then what only its other parents lead to.
    pub(crate) fn before(&self, starts: &[Id]) -> Result<Vec<Id>> {
        let mut all = Vec::new();
        self.walk_history(
            starts,
            &mut HashSet::new(),
            |id| self.commit_obj(id),
            |id, _| all.push(id),
        )?;
        Ok(all)
    }
    pub(crate) fn walk_history(
        &self,
        starts: &[Id],
        seen: &mut HashSet<Id>,
        mut read: impl FnMut(Id) -> Result<Commit>,
        mut visit: impl FnMut(Id, &Commit),
    ) -> Result<()> {
        let mut open: Vec<Id> = starts.iter().rev().copied().collect();
        while let Some(id) = open.pop() {
            if !seen.insert(id) {
                continue;
            }
            if seen.len().is_multiple_of(512) {
                crate::watch::check()?;
            }
            let commit = read(id)?;
            visit(id, &commit);
            open.extend(commit.merged.iter().rev().copied());
            open.extend(commit.parent);
        }
        Ok(())
    }

    /// Where the commits start that the state names: by a branch, a tag or `HEAD`, as
    /// stashed, or as part of a sequence that is under way.
    pub(crate) fn protected_starts(&self, state: &State) -> Result<Vec<Id>> {
        let mut starts = state.branch_tips(state.tip, None);
        // A damaged tag can be the only name keeping a history alive.
        starts.extend(self.tags_by_commit()?.into_keys());
        Ok(Self::with_pending(state, starts))
    }
    fn with_pending(state: &State, mut starts: Vec<Id>) -> Vec<Id> {
        // An open merge protects its other side even if it lost its name.
        starts.extend(state.merge.as_ref().map(|merge| merge.theirs));
        starts.extend(&state.stash);
        if let Some(sequence) = &state.sequence {
            starts.push(sequence.from);
            starts.extend(&sequence.todo);
            starts.extend(sequence.rebase.as_ref().map(|(_, onto)| *onto))
        }
        starts
    }

    /// Walk all named history first. A second walk from the reflogs
    /// shares the marks and counts only what the reflogs alone keep.
    pub(crate) fn walk_kept(
        &self,
        strict: bool,
        mut read: impl FnMut(Id) -> Result<Commit>,
        mut visit: impl FnMut(Id, &Commit),
    ) -> Result<(HashSet<Id>, u64)> {
        let mut seen = HashSet::new();
        let starts = if strict {
            self.protected_starts(&self.state)?
        } else {
            Self::with_pending(&self.state, self.starts())
        };
        self.walk_history(&starts, &mut seen, &mut read, &mut visit)?;
        let named = seen.len();
        self.walk_history(&self.logged_starts(&seen, strict)?, &mut seen, read, visit)?;
        let logged = (seen.len() - named) as u64;
        Ok((seen, logged))
    }
    /// Roots for damage reporting, which continues past an unreadable commit.
    pub(crate) fn kept_starts(&self) -> Result<Vec<Id>> {
        let mut starts = self.protected_starts(&self.state)?;
        starts.extend(self.logged_starts(&starts.iter().copied().collect(), true)?);
        Ok(starts)
    }

    pub(crate) fn kept_commits(&self) -> Result<HashSet<Id>> {
        let (commits, _) = self.walk_kept(false, |id| self.commit_obj(id), |_, _| {})?;
        Ok(commits)
    }

    /// Distinct trees in history order, without reading the commits twice.
    pub(crate) fn kept_trees(&self, strict: bool) -> Result<Vec<Id>> {
        let mut trees = Vec::new();
        let mut seen = HashSet::new();
        self.walk_kept(
            strict,
            |id| self.commit_obj(id),
            |_, commit| {
                if seen.insert(commit.tree) {
                    trees.push(commit.tree);
                }
            },
        )?;
        Ok(trees)
    }

    /// A full or abbreviated ID or ORIG_HEAD can rescue a commit after
    /// its last reflog expires. Verify only the history it would add.
    /// An interrupted transfer or gc may have left the trees but no chunks.
    pub(crate) fn check_recovered_history(&self, tip: Id) -> Result<()> {
        // Check the in-memory names first. The history walk below reads
        // loose tags, so looking them up here would read every tag twice.
        if self.git.merges.contains_key(&tip)
            || self.state.tip == Some(tip)
            || self.state.refs.values().any(|&id| id == tip)
        {
            return Ok(());
        }
        let mut seen = self.kept_commits()?;
        let mut trees = HashSet::new();
        let mut files = BTreeMap::new();
        self.walk_history(
            &[tip],
            &mut seen,
            |id| {
                let commit = self.commit_obj(id)?;
                if trees.insert(commit.tree) {
                    for (path, file) in self.tree_of(id, commit.tree)? {
                        if !self.forgotten.contains(&file) {
                            files.entry(file).or_insert(path);
                        }
                    }
                }
                Ok(commit)
            },
            |_, _| {},
        )?;
        if !files.is_empty() {
            self.check_saved(
                &self.store()?,
                files.iter().map(|(&file, path)| (path.as_str(), file)),
            )?;
        }
        Ok(())
    }
}
