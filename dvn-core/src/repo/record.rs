//! Construct a commit, including its parents, notes and changes to HEAD.
use super::{Notes, Repo, now};
use crate::{Error, Result, format::*, model::*, pages::Level};
use std::collections::BTreeMap;

impl Repo {
    /// A commit after `HEAD`. While a merge is open, it is the commit of the merge.
    pub(crate) fn new_commit(
        &self,
        tree: Id,
        message: &str,
        amend: Option<Id>,
    ) -> Result<(Id, String)> {
        let merged: Vec<Id> = self.state.merge.iter().map(|merge| merge.theirs).collect();
        // The open commit of a cherry-pick or a rebase is no merge: it has one parent.
        if let (Some(sequence), [from]) = (&self.state.sequence, &merged[..]) {
            return self.picked(tree, message, *from, sequence.now);
        }
        self.record_commit(tree, message, &merged, amend)
    }
    /// A commit after `HEAD` that does what the commit `from` did: it has one parent, and
    /// says who made `from`, as in Git.
    ///
    /// With `how` as `SQUASH` or `FIXUP` it takes the place of the commit of `HEAD`
    /// instead, which a rebase made just before: one commit that does what both did, by
    /// who made the first, with both messages or with the first.
    pub(crate) fn picked(
        &self,
        tree: Id,
        message: &str,
        from: Id,
        how: u8,
    ) -> Result<(Id, String)> {
        use crate::model::{FIXUP, SQUASH};
        let before = match (how, self.state.tip) {
            (SQUASH | FIXUP, Some(tip)) => Some(self.commit_obj(tip)?),
            _ => None,
        };
        // A rebase that comes to a commit which is what it would make leaves it as it is.
        let same = self.commit_obj(from)?;
        let rebasing = self
            .state
            .sequence
            .as_ref()
            .is_some_and(|s| s.rebase.is_some());
        let action = if rebasing {
            format!("rebase (pick): {}", crate::reflog::subject(message))
        } else {
            format!("cherry-pick: {}", crate::reflog::subject(message))
        };
        if rebasing
            && before.is_none()
            && same.parent == self.state.tip
            && same.merged.is_empty()
            && same.tree == tree
            && same.message == message
        {
            return Ok((from, action));
        }
        let (parent, notes, message) = match before {
            Some(before) if before.merged.is_empty() => {
                let message = match how {
                    SQUASH => format!("{}\n\n{}", before.message.trim_end(), message),
                    _ => before.message,
                };
                (before.parent, before.notes, message)
            }
            _ => (self.state.tip, same.notes, message.to_string()),
        };
        if !notes.is_empty() {
            self.raise(Level::Notes)?
        }
        let id = Commit {
            parent,
            merged: Vec::new(),
            tree,
            time: now()?,
            message,
            notes,
        }
        .save(&self.db.join("commits"))?;
        Ok((id, action))
    }
    /// What a commit that is made now says beside its message.
    pub(crate) fn notes_now(&self) -> BTreeMap<String, String> {
        let mut notes = BTreeMap::new();
        let waited = self.noting.lock().ok().and_then(|mut noting| noting.take());
        let waited = waited.map(|find| find()).unwrap_or_default();
        for (name, text) in self.notes.iter().chain(&waited) {
            // One line of at most 200 characters each, whatever was given.
            let text: String = text.chars().filter(|c| !c.is_control()).collect();
            let text: String = text.trim().chars().take(200).collect();
            if !text.is_empty() {
                notes.insert(name.clone(), text);
            }
        }
        notes
    }
    /// A commit after `HEAD`, which a merge brought these other commits into.
    pub(crate) fn merge_commit(&self, tree: Id, message: &str, theirs: Id) -> Result<(Id, String)> {
        self.record_commit(tree, message, &[theirs], None)
    }

    fn record_commit(
        &self,
        tree: Id,
        message: &str,
        merged: &[Id],
        amend: Option<Id>,
    ) -> Result<(Id, String)> {
        if !merged.is_empty() {
            self.raise(Level::Merges)?
        }
        let mut notes = self.notes_now();
        let (parent, merged) = match amend {
            Some(old) => {
                // As in Git, the commit keeps who made it.
                let old = self.commit_obj(old)?;
                for name in ["author", "email"] {
                    match old.notes.get(name) {
                        Some(text) => notes.insert(name.to_string(), text.clone()),
                        None => notes.remove(name),
                    };
                }
                (old.parent, old.merged)
            }
            None => (self.commit_parent()?, merged.to_vec()),
        };
        if !notes.is_empty() {
            self.raise(Level::Notes)?
        }
        let kind = match (amend, parent, merged.is_empty()) {
            (Some(_), ..) => " (amend)",
            (None, None, _) => " (initial)",
            (None, _, false) => " (merge)",
            _ => "",
        };
        let action = format!("commit{kind}: {}", crate::reflog::subject(message));
        let id = Commit {
            parent,
            merged,
            tree,
            time: now()?,
            message: message.to_string(),
            notes,
        }
        .save(&self.db.join("commits"))?;
        Ok((id, action))
    }
    /// Let the next explicit commit attempt replace the commit of `HEAD`.
    /// Cancellation or failure consumes the request. The commit gets the parents of that one,
    /// and with them its place in the history. Returns the ID and the message of the
    /// commit that is replaced.
    pub fn amend(&mut self) -> Result<(String, String)> {
        self.worktree()?;
        self.mutation()?;
        if self.locked()?.is_some() {
            return Err(Error::invalid(
                "with dvn.lock a commit of the data belongs to a commit of Git, and is not replaced",
            )
            .named("follows-git")
            .next("commit the data as it is now", "dvn commit -m \"...\"")
            .next("then replace the commit of Git", "git commit --amend"));
        }
        // A rebase that waits after a commit lets that commit be replaced.
        if self.state.merge.is_some()
            || self
                .state
                .sequence
                .as_ref()
                .is_some_and(|s| s.rebase.is_none())
        {
            self.not_merging()?
        }
        let tip = self.state.tip.ok_or_else(|| {
            Error::invalid("there is no commit yet that could be replaced")
                .named("unknown-revision")
        })?;
        let old = self.commit_obj(tip)?;
        self.amend = Some(tip);
        Ok((hex(&tip), old.message))
    }
    /// What the commits made from now on say beside their message: `author` and `email`
    /// for who made them, and `code` for the commit of the code that they were made with.
    /// Without this they say nothing.
    pub fn set_notes(&mut self, notes: BTreeMap<String, String>) {
        self.notes = notes
    }
    /// The same, asked for only when a commit is made, so that finding it out can go on
    /// beside the work of the commit.
    pub fn set_notes_later(&mut self, find: Notes) {
        self.noting = std::sync::Mutex::new(Some(find))
    }
    /// Whether this repository says since now that its commits may have notes. A reader
    /// from before them does not open it any more.
    pub fn upgraded(&self) -> bool {
        self.upgraded.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Whether this repository says since now that it may have branches. A reader from
    /// before them does not open it any more.
    pub fn branched(&self) -> bool {
        self.branched.load(std::sync::atomic::Ordering::Relaxed)
    }
}
