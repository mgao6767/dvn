use super::{Lock, parse::wrong};
use crate::{
    Error, Repo, Result,
    format::*,
    model::{Commit, State, Tree, save_tree, tree_id},
};
use std::collections::BTreeMap;

/// Git owns the names. Its merge commits can combine two locks without
/// running dvn at all. Recreate those commits from Git on a read, and
/// store them only when a new commit or a push needs them.
#[derive(Default)]
pub(crate) struct History {
    pub branch: Option<String>,
    pub names: BTreeMap<String, Option<Id>>,
    pub merged: Option<Id>,
    pub merges: BTreeMap<Id, (Commit, Tree)>,
    pub missing: bool,
    /// A commit made with Git starts a new line for an older lock.
    pub writing: bool,
}

impl Repo {
    /// Name the branch of Git for the next commit or push.
    pub fn git_branch(&mut self, branch: Option<String>) {
        self.git.branch = branch;
        self.git.writing = true;
    }

    /// A Git branch or an explicit Git revision can name a fetched
    /// commit even if this clone has never made a data commit.
    pub fn git_name(&mut self, name: &str, lock: &Lock) -> Result<()> {
        let tip = self.pinned(lock)?;
        self.git.names.insert(name.to_string(), tip);
        Ok(())
    }

    /// A merge may have the exact lock of a parent. For those data IDs,
    /// the Git commit says which data commit a branch or tag names.
    pub fn git_merge_ids(&self) -> Result<BTreeMap<String, BTreeMap<String, String>>> {
        let mut merges = BTreeMap::<String, BTreeMap<String, String>>::new();
        let mut remember = |id, commit: &Commit| {
            if !commit.merged.is_empty()
                && let Some(code) = commit.notes.get("code")
            {
                merges
                    .entry(hex(&commit.tree))
                    .or_default()
                    .insert(code.clone(), hex(&id));
            }
        };
        if *self.level.lock().unwrap() >= crate::pages::Level::Merges {
            // Reading the labels of a log can use the same local index.
            // A writer (in particular forget) checks the originals.
            let mut cache = (!self.writable).then(crate::history::Cache::default);
            self.walk_history(
                &self.starts(),
                &mut Default::default(),
                |id| match &mut cache {
                    Some(cache) => cache.read(self, id),
                    None => self.commit_obj(id),
                },
                &mut remember,
            )?;
            if let Some(cache) = cache {
                cache.save(self);
            }
        }
        for (&id, (commit, _)) in &self.git.merges {
            remember(id, commit);
        }
        Ok(merges)
    }

    /// A merge of Git has data on a side that is not here yet.
    pub fn missing_parent(&mut self) {
        self.git.missing = true;
    }

    /// The commit of a merge is the same on every computer. The order of
    /// the parents, date, message and author are those of Git.
    pub fn git_merge(
        &mut self,
        lock: &Lock,
        parents: &[&Lock],
        time: i64,
        message: String,
        notes: BTreeMap<String, String>,
    ) -> Result<Option<String>> {
        let mut ids = Vec::new();
        for parent in parents {
            let Some(id) = self.pinned(parent)? else {
                return Ok(None);
            };
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        if ids.len() > 64 {
            return Err(Error::unsupported("a merge can have at most 64 parents"));
        }
        let Some((&first, merged)) = ids.split_first() else {
            return Ok(None);
        };
        let files = lock.tree()?;
        let tree = tree_id(&files)?;
        let mut commit = Commit {
            parent: Some(first),
            merged: merged.to_vec(),
            tree,
            time,
            message,
            notes,
        };
        if let Some(id) = &lock.commit
            && !ids.contains(&parse(id)?)
        {
            // 0.8.0 could record just the files of a resolution. Keep a
            // published merge stable, never a stray copy from a failed push.
            let old = commit.id()?;
            if self.commit_obj(old).is_ok() && self.kept_commits()?.contains(&old) {
                return Ok(Some(hex(&old)));
            }
            // A resolution can itself have a history. Preserve corrections
            // made before Git finished the merge on the side they extend.
            let tip = self.pinned(lock)?.ok_or_else(|| {
                Error::invalid("the data history of the Git merge is not here")
                    .named("not-held")
                    .next("bring the history", "dvn fetch")
            })?;
            for parent in commit.parent.iter_mut().chain(&mut commit.merged) {
                if crate::history::History::is_ancestor(self, *parent, tip)? {
                    *parent = tip;
                    break;
                }
            }
        }
        // A merge in Git with only one line of data needs no extra commit.
        if commit.merged.is_empty()
            && let Some(parent) = commit.parent
            && self.commit_obj(parent)?.tree == tree
        {
            return Ok(Some(hex(&parent)));
        }
        let id = commit.id()?;
        self.git.merges.insert(id, (commit, files));
        Ok(Some(hex(&id)))
    }

    /// Let HEAD stand at the merge of Git while its lock is in place.
    pub fn git_merged(&mut self, id: &str) -> Result<()> {
        let id = parse(id)?;
        if self.commit_obj(id)?.tree != tree_id(&self.needed()?.tree()?)? {
            return Err(wrong("does not name the data of the merge"));
        }
        self.git.merged = Some(id);
        Ok(())
    }

    pub(crate) fn store_merges(&self) -> Result<()> {
        if !self.git.merges.is_empty() {
            // A hand-resolved lock can name files from neither parent.
            // Never publish a commit based on a stray manifest alone.
            let files = self
                .git
                .merges
                .values()
                .flat_map(|(_, tree)| tree.values().copied());
            let held = self.held(files.collect())?;
            for (_, tree) in self.git.merges.values() {
                for (path, id) in tree {
                    if !held.contains(id) && !self.forgotten.contains(id) {
                        return Err(self.lacking(Some(*id), path, Lock::NAME));
                    }
                }
            }
            self.raise(crate::pages::Level::Merges)?;
            for (commit, tree) in self.git.merges.values() {
                save_tree(&self.db.join("manifests"), tree)?;
                commit.save(&self.db.join("commits"))?;
            }
            stop("git-merge");
        }
        Ok(())
    }

    pub(crate) fn pinned(&self, lock: &Lock) -> Result<Option<Id>> {
        let Some(id) = &lock.commit else {
            return Ok(None);
        };
        let id = parse(id)?;
        let Ok(commit) = self.commit_obj(id) else {
            return Ok(None);
        };
        if !self.git.merges.contains_key(&id)
            && !self.starts().contains(&id)
            && !self.kept_commits()?.contains(&id)
        {
            return Ok(None);
        }
        if commit.tree != tree_id(&lock.tree()?)? {
            return Ok(None);
        }
        Ok(Some(id))
    }

    fn locked_tip(&self, lock: &Lock) -> Result<Option<Id>> {
        // A merge can retain the lock of an ancestor. Once the merge
        // is known, there is no need to walk back to that ancestor.
        match self.git.merged {
            Some(id) => Ok(Some(id)),
            None => self.pinned(lock),
        }
    }

    /// A lock can be from a different branch, a detached checkout, or a
    /// fresh Git clone where only the remote-tracking names are present.
    pub(crate) fn history_tip(&self) -> Result<Option<Id>> {
        let Some(lock) = self.lock() else {
            return Ok(self.state.tip);
        };
        if !self.git.missing
            && let Some(id) = self.locked_tip(lock)?
        {
            return Ok(Some(id));
        }
        if (self.git.missing || lock.commit.is_some()) && !self.state.settings.remotes.is_empty() {
            return Err(Error::invalid("the history of dvn.lock is not here")
                .named("not-held")
                .next("bring the history", "dvn fetch"));
        }
        // A local copy taken over without its history, or a pre-0.8 lock.
        // A partial copy can still be inspected by its own local ID.
        let tree = lock.tree()?;
        if let Some(id) = self.newest_with(tree_id(&tree)?)? {
            return Ok(Some(id));
        }
        if lock.commit.is_none() && self.git.merges.is_empty() {
            return Ok(self.state.tip);
        }
        if let Some(id) = self.state.tip {
            let here = self.tree(Some(id))?;
            if !here.is_empty() && here.iter().all(|(p, f)| tree.get(p) == Some(f)) {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Never infer a parent for publication from equal bytes. In particular
    /// the single line kept before 0.8 may contain other branches' work.
    pub(crate) fn commit_parent(&self) -> Result<Option<Id>> {
        let Some(lock) = self.lock() else {
            return Ok(self.state.tip);
        };
        if self.git.writing {
            return self.locked_tip(lock);
        }
        self.history_tip()
    }
    /// A published 0.8.0 merge can omit the commits named by its lock.
    /// Check the names that will survive reflog expiry in the proposed state.
    pub(crate) fn check_corrections(&self, state: &State) -> Result<()> {
        let Some(merge) = self.git.merged else {
            return Ok(());
        };
        let lock = self.needed()?;
        let Some(id) = &lock.commit else {
            return Ok(());
        };
        let saved = parse(id)?;
        if saved == merge || self.commit_obj(merge)?.parents().any(|p| p == saved) {
            return Ok(());
        }
        // A recipient may hold only the published merge. There is
        // nothing to protect unless this clone still has the correction.
        if self.pinned(lock)?.is_some() {
            let starts = self.protected_starts(state)?;
            if !starts.contains(&saved) && !self.before(&starts)?.contains(&saved) {
                return Err(Error::conflict(format!(
                    "the published Git merge omits corrections ending at {id}. Give them a tag before replacing dvn.lock"
                ))
                .named("unprotected-corrections")
                .next("keep the corrections", format!("dvn tag saved-corrections {id}")));
            }
        }
        Ok(())
    }

    pub(crate) fn on_git_branch(&self, state: &mut State) {
        if self.git.writing {
            state.head = self
                .git
                .branch
                .clone()
                .filter(|name| crate::names::branch(name).is_ok());
        }
    }
}
