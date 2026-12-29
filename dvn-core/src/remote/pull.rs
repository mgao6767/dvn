use super::{
    ORIGIN, Other,
    answer::{Cloned, Fetched, Pulled},
    fetch::Refs,
    location::{Where, elsewhere, kept, locate, place, tidy, unescaped},
};
use crate::{Error, MergeOptions, Repo, Result, format::*, model::*, repo::OpenOptions};
use std::{
    fs,
    path::{Path, PathBuf},
};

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
        let merged = self.merge(&from, MergeOptions::new(ff_only, false), None)?;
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
        let done = self.rebase(Some(&from), None, None)?;
        Ok((fetched, from, done))
    }
    /// Make a new repository from the one that `source` names: in the folder `dir`, or
    /// in one below `cwd` that is named like the source. It gets the profile and the
    /// storage of the source, knows it as `origin`, and its branch follows the branch
    /// that the source is on, whose files are put in place. A bare clone has the
    /// branches of the source as its own, and no working files.
    pub fn clone_from(
        source: &str,
        cwd: &Path,
        dir: Option<&Path>,
        bare: bool,
        branch: Option<&str>,
        limits: crate::Limits,
    ) -> Result<(Repo, Cloned)> {
        if let Some(branch) = branch {
            crate::names::branch(branch)?
        }
        let address = kept(source, cwd)?;
        let last = match place(&address)? {
            Where::Folder(path) => locate(path.to_str().ok_or_else(|| elsewhere(source))?)?.0,
            Where::Ssh(ssh) => PathBuf::from(ssh.path.trim_end_matches('/')),
            Where::Web(address) => {
                let path = crate::web::address(&address)?.1.trim_end_matches('/');
                let path = path.strip_suffix("/.dvn").unwrap_or(path);
                PathBuf::from(unescaped(path).unwrap_or_else(|_| path.to_string()))
            }
        };
        let named = || {
            let name = last.file_name()?.to_str()?;
            let name = name
                .strip_suffix(".dvn")
                .filter(|rest| !rest.is_empty())
                .unwrap_or(name);
            Some(match bare {
                true => format!("{name}.dvn"),
                false => name.to_string(),
            })
        };
        let target = match dir {
            Some(dir) => cwd.join(dir),
            None => cwd.join(named().ok_or_else(|| {
                Error::invalid("name the folder for the clone: dvn clone PATH FOLDER")
            })?),
        };
        let target = tidy(&std::path::absolute(target)?);
        let exists = || {
            let path = target.display().to_string();
            Error::conflict(format!("{path} exists already and is not empty"))
                .named("destination-exists")
                .about(path)
        };
        let made = match fs::symlink_metadata(&target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(e) => return Err(e.into()),
            Ok(m) if m.is_dir() && fs::read_dir(&target)?.next().is_none() => false,
            Ok(_) => return Err(exists()),
        };
        let mut other = Other::reach(&address, false, limits)?;
        let info = other.info();
        let mut work = || -> Result<(Repo, Cloned)> {
            let options = OpenOptions {
                writable: true,
                limits,
                ..OpenOptions::default()
            };
            let mut repo = match bare {
                true => {
                    Repo::init_bare(&target, info.profile, info.compact)?;
                    Repo::open_at(target.clone(), target.clone(), false, true, &options)?
                }
                false => {
                    fs::create_dir_all(&target)?;
                    Repo::init_with_storage(&target, info.profile, info.compact)?;
                    Repo::open_by(&target, &options)?
                }
            };
            // The branch that was asked for, or the one that the source is on.
            let head = match branch {
                Some(branch) => branch.to_string(),
                None => info.head.clone().unwrap_or_else(|| MAIN.to_string()),
            };
            // First what makes a clone that was stopped one that `dvn pull` completes.
            repo.set(|state| {
                state
                    .settings
                    .remotes
                    .insert(ORIGIN.to_string(), address.clone());
                state.set_head(Some(head.clone()), None);
                if !bare {
                    let follows = (ORIGIN.to_string(), head.clone());
                    state.settings.upstreams.insert(head.clone(), follows);
                }
            })?;
            stop("clone-named");
            let refs = if bare {
                Refs::Mirror
            } else {
                Refs::Tracking { prune: false }
            };
            let fetched = repo.take(ORIGIN, &address, &info, &mut other, refs)?;
            stop("clone-fetched");
            let from = format!("{ORIGIN}/{head}");
            let there = match bare {
                true => format!("{HEADS}{head}"),
                false => format!("{REMOTES}{from}"),
            };
            if branch.is_some() && !repo.state.refs.contains_key(&there) {
                return Err(Error::invalid(format!(
                    "the repository at {address} has no branch {head}"
                ))
                .named("unknown-revision"));
            }
            let files = match !bare && repo.state.refs.contains_key(&format!("{REMOTES}{from}")) {
                true => {
                    repo.merge(&from, MergeOptions::new(false, false), None)?
                        .files
                }
                false => Vec::new(),
            };
            let cloned = Cloned {
                path: target.display().to_string(),
                bare,
                fetched,
                head: repo.head(),
                files,
            };
            Ok((repo, cloned))
        };
        let done = work().inspect_err(|_| {
            // Nothing was here before, so all of it is what the clone left.
            match made {
                true => _ = fs::remove_dir_all(&target),
                false => {
                    for entry in fs::read_dir(&target).into_iter().flatten().flatten() {
                        let path = entry.path();
                        let _ = match path.is_dir() {
                            true => fs::remove_dir_all(path),
                            false => fs::remove_file(path),
                        };
                    }
                }
            }
        });
        if done.is_ok() {
            other.end()
        }
        done
    }
}
