//! Fetch the upstream branch and integrate it by merge or rebase.
use super::answer::{Fetched, Pulled};
use crate::{MergeOptions, Repo, Result};

impl Repo {
    /// Resolve the implicit remote before fetching other remotes for pull --all.
    pub fn pull_target(
        &self,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> Result<(String, String)> {
        self.worktree()?;
        self.leads()?;
        self.not_merging()?;
        match branch {
            Some(branch) => Ok((self.remote(remote)?.0, branch.to_string())),
            None => {
                let (there, _, theirs) = self.followed(remote, "pull")?;
                Ok((there, theirs))
            }
        }
    }
    fn fetch_for_pull(
        &mut self,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> Result<(Fetched, String)> {
        self.mutation()?;
        let (remote, theirs) = self.pull_target(remote, branch)?;
        let fetched = self.fetch_from(Some(&remote), false, Some(&theirs))?;
        Ok((fetched, format!("{remote}/{theirs}")))
    }
    /// Fetch from a remote and merge its branch into the branch of `HEAD`. Without names:
    /// the branch that this one follows. It merges: a pull that rebases is a fetch and then a rebase.
    pub fn pull(
        &mut self,
        remote: Option<&str>,
        branch: Option<&str>,
        ff_only: bool,
    ) -> Result<Pulled> {
        let (fetched, from) = self.fetch_for_pull(remote, branch)?;
        let merged = self.merge(
            &self.tracking_revision(&from),
            MergeOptions::new(ff_only, false),
            None,
        )?;
        Ok(Pulled {
            fetched,
            from,
            merged,
        })
    }
    /// Fetch, and put the commits of this branch after the branch that it follows, or
    /// after `branch` of `remote`: `pull --rebase`.
    pub fn pull_rebase(
        &mut self,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> Result<(Fetched, String, crate::Sequenced)> {
        let (fetched, from) = self.fetch_for_pull(remote, branch)?;
        let done = self.rebase(Some(&self.tracking_revision(&from)), None, None)?;
        Ok((fetched, from, done))
    }
}
