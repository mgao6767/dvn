//! With Git the lock chooses the data commit, and Git names the branch.
//! Everything else travels as on a branch of a standalone repository.
use super::*;

pub(super) fn branches() -> Error {
    Error::invalid("Git owns the branches. Push the current Git branch with dvn push")
        .named("follows-git")
}

impl Repo {
    /// The sizes are in the lock but are not part of the data ID. Check
    /// them before publishing a new name, on either end of the transfer.
    pub(super) fn check_locked(&self, id: Id) -> Result<()> {
        let lock = self.needed()?;
        if self.commit_obj(id)?.tree != tree_id(&lock.tree()?)? {
            return Err(Error::invalid("the commit in dvn.lock has other files").named("bad-lock"));
        }
        for (path, file) in &lock.files {
            if self.file_size(parse(&file.id)?)? != file.bytes {
                return Err(
                    Error::invalid(format!("dvn.lock gives the wrong size for {path}"))
                        .named("bad-lock")
                        .about(path),
                );
            }
        }
        self.lock_stands()
    }

    /// Copying another branch's lock into the working tree is not a
    /// request to publish its history. Accept a new data commit made
    /// here, or the lock committed on this Git branch.
    pub fn check_push_branch(&self, committed: Option<&crate::Lock>) -> Result<()> {
        let Some(branch) = self.git.branch.as_deref() else {
            return Ok(());
        };
        let lock = self.needed()?;
        if committed == Some(lock) {
            return Ok(());
        }
        if let Some(id) = &lock.commit
            && self.state.branch(branch) == Some(parse(id)?)
        {
            return Ok(());
        }
        Err(
            Error::conflict(format!("dvn.lock is not the lock of {branch}"))
                .named("pending-changes")
                .about("dvn.lock")
                .next(
                    "check the lock before committing it in Git",
                    "git diff HEAD -- dvn.lock",
                ),
        )
    }

    pub(super) fn push_lock(
        &self,
        branch: Option<&str>,
        options: PushOptions,
    ) -> Result<(String, Id)> {
        let Some(name) = self.git.branch.as_deref() else {
            return Err(Error::invalid("there is no current Git branch to push")
                .named("follows-git")
                .next("switch to a branch in Git", "git switch BRANCH"));
        };
        if branch.is_some_and(|b| b != name && b != "HEAD")
            || options.delete
            || options.upstream
            || options.tags
        {
            return Err(branches());
        }
        names::branch(name)?;
        let lock = self.needed()?;
        let tip = self
            .git
            .merged
            .or(lock.commit.as_deref().map(parse).transpose()?);
        let Some(tip) = tip else {
            return Err(Error::invalid("dvn.lock names files without their history")
                .named("unknown-revision")
                .next("record the data", "dvn commit -m MESSAGE"));
        };
        // A stray object left by an interrupted fetch is not a history.
        let held: BTreeSet<_> = self.kept(false)?.into_iter().collect();
        if self.git.missing
            || self.before(&[tip]).map_or(true, |ids| {
                ids.iter()
                    .any(|id| !held.contains(id) && !self.git.merges.contains_key(id))
            })
        {
            return Err(Error::invalid("the history of dvn.lock is not here")
                .named("not-held")
                .next("bring the history", "dvn fetch"));
        }
        for (path, file) in &lock.files {
            let id = parse(&file.id)?;
            if self.forgotten.contains(&id) {
                return Err(self.lacking(Some(id), path, "dvn.lock"));
            }
        }
        self.check_locked(tip)?;
        self.store_merges()?;
        stop("push-lock");
        Ok((name.to_string(), tip))
    }

    /// Fetch still works before a git pull, or with a lock from another
    /// branch. Only say the lock has arrived if its commit is among them.
    pub(super) fn fetched_lock(&self, tips: &[Id]) -> Result<Option<String>> {
        let Some(lock) = self.locked()? else {
            return Ok(None);
        };
        let Some(id) = lock.commit.as_deref().map(parse).transpose()? else {
            return Ok(None);
        };
        if !tips.contains(&id)
            && !Ancestry::default()
                .unreachable(self, tips, [id])?
                .is_empty()
        {
            return Ok(None);
        }
        self.check_locked(id)?;
        Ok(Some(lock.data_id()?))
    }
}
