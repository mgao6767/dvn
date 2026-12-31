//! Clone in three phases. Validate the advertised names, fetch into
//! a new locked repository, then populate its working tree.
use super::{
    Access, Cloned, Fetched, Info, ORIGIN, Other,
    fetch::Refs,
    location::{Where, elsewhere, kept, locate, place, tidy, unescaped},
};
use crate::{
    Error, FileState, Limits, MergeOptions, Repo, Result,
    format::{Id, open_directory, stop},
    model::{MAIN, REMOTES},
    paths, scan,
};
use std::{
    fs::{self, File},
    io::ErrorKind,
    path::{Path, PathBuf},
};

fn default_name(address: &str, bare: bool) -> Result<String> {
    let last = match place(address)? {
        Where::Folder(path) => locate(path.to_str().ok_or_else(|| elsewhere(address))?)?.0,
        Where::Ssh(ssh) => PathBuf::from(ssh.path.trim_end_matches('/')),
        Where::Web(address) => {
            let path = crate::web::address(&address)?.1.trim_end_matches('/');
            let path = path.strip_suffix("/.dvn").unwrap_or(path);
            PathBuf::from(unescaped(path).unwrap_or_else(|_| path.to_string()))
        }
    };
    let name = last
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| Error::invalid("name the folder for the clone: dvn clone PATH FOLDER"))?;
    let name = name
        .strip_suffix(".dvn")
        .filter(|s| !s.is_empty())
        .unwrap_or(name);
    Ok(if bare {
        format!("{name}.dvn")
    } else {
        name.to_string()
    })
}

fn occupied(target: &Path) -> Error {
    let path = target.display().to_string();
    Error::conflict(format!("{path} exists already and is not empty"))
        .named("destination-exists")
        .about(path)
}

/// A pre-existing empty directory belongs to the user, even on failure.
fn destination(target: &Path) -> Result<Option<File>> {
    match fs::symlink_metadata(target) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
        Ok(m) if m.is_dir() && !paths::link(&m) => {
            let directory = open_directory(target)?;
            if fs::read_dir(target)?.next().is_some() {
                return Err(occupied(target));
            }
            Ok(Some(directory))
        }
        Ok(_) => Err(occupied(target)),
    }
}

/// Contacting a peer can take time. Claim a new directory exclusively
/// or require the very same empty directory as before.
fn claim(target: &Path, existing: Option<&File>) -> Result<File> {
    if let Some(before) = existing {
        if let Some(now) = destination(target)?
            && scan::same_file(before, &now)?
        {
            return Ok(now);
        }
        return Err(occupied(target));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::create_dir(target) {
        Ok(()) => open_directory(target),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(occupied(target)),
        Err(e) => Err(e.into()),
    }
}

/// A branch can be unborn. A detached clone must already know its commit.
#[derive(Clone, Copy)]
enum Start<'a> {
    Branch(&'a str),
    Detached(Id),
}

impl<'a> Start<'a> {
    fn select(address: &str, info: &'a Info, branch: Option<&'a str>, bare: bool) -> Result<Self> {
        if let Some(head) = branch
            && info.tip(head).is_none()
        {
            return Err(Error::invalid(format!(
                "the repository at {address} has no branch {head}"
            ))
            .named("unknown-revision"));
        }
        let selected = branch.or(info.head.as_deref());
        let start = match (selected, info.detached) {
            (Some(head), _) => Self::Branch(head),
            (None, Some(id)) => Self::Detached(id),
            (None, None) => {
                return Err(Error::unsupported(
                    "the source did not advertise its detached HEAD. Name a branch with --branch or upgrade the server",
                ));
            }
        };
        // Clone promises every tag. A bare clone also creates every local branch.
        let local = info
            .heads
            .iter()
            .filter(|_| bare)
            .map(|(name, _)| name.as_str());
        crate::tags::check_names(
            local.chain(selected),
            info.tags.iter().map(|(name, _)| name.as_str()),
        )?;
        Ok(start)
    }

    /// Configure origin first so an interrupted branch clone can finish
    /// with pull. Only a failed transfer can discard this empty repository.
    fn fetch(
        self,
        mut repo: Repo,
        address: &str,
        info: &Info,
        other: &mut Other,
    ) -> Result<(Repo, Fetched)> {
        let bare = repo.bare();
        let initial = repo.state_id;
        let (head, detached) = match self {
            Self::Branch(head) => (head, None),
            Self::Detached(id) => (MAIN, Some(id)),
        };
        repo.set(|state| {
            state
                .settings
                .remotes
                .insert(ORIGIN.to_string(), address.to_string());
            state.set_head(Some(head.to_string()), None);
            if !bare && detached.is_none() {
                state
                    .settings
                    .upstreams
                    .insert(head.to_string(), (ORIGIN.to_string(), head.to_string()));
            }
        })?;
        let named = repo.state_id;
        stop("clone-named");
        let refs = Refs::Clone { bare, detached };
        match repo.take(ORIGIN, address, info, other, refs) {
            Ok(fetched) => Ok((repo, fetched)),
            Err(error) => {
                let _ = repo.discard_empty_clone(initial, named);
                Err(error)
            }
        }
    }

    fn checkout(self, repo: &mut Repo) -> Result<Vec<(String, FileState)>> {
        if repo.bare() {
            return Ok(Vec::new());
        }
        match self {
            // Fetch has already published the detached tip. Populate its empty index.
            Self::Detached(_) => Ok(repo.checkout("HEAD", &[], true)?.files),
            Self::Branch(head) => {
                let from = format!("{ORIGIN}/{head}");
                if !repo.state.refs.contains_key(&format!("{REMOTES}{from}")) {
                    return Ok(Vec::new());
                }
                Ok(repo
                    .merge(
                        &repo.tracking_revision(&from),
                        MergeOptions::new(false, false),
                        None,
                    )?
                    .files)
            }
        }
    }
}

impl Repo {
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
        limits: Limits,
    ) -> Result<(Repo, Cloned)> {
        if let Some(branch) = branch {
            crate::names::branch(branch)?;
        }
        let address = kept(source, cwd)?;
        let target = match dir {
            Some(dir) => cwd.join(dir),
            None => cwd.join(default_name(&address, bare)?),
        };
        let target = tidy(&std::path::absolute(target)?);
        let existing = destination(&target)?;
        let (mut other, info) = Other::reach(&address, Access::Fetch, limits)?;
        let start = match Start::select(&address, &info, branch, bare) {
            Ok(start) => start,
            Err(e) => {
                other.end();
                return Err(e);
            }
        };
        let directory = claim(&target, existing.as_ref())?;
        let result = Self::create_clone(&target, info.profile, info.compact, bare, limits)
            .and_then(|repo| start.fetch(repo, &address, &info, &mut other));
        let (mut repo, fetched) = result.inspect_err(|_| {
            stop("clone-remove");
            if existing.is_none()
                && open_directory(&target)
                    .and_then(|now| scan::same_file(&directory, &now))
                    .unwrap_or(false)
            {
                let _ = fs::remove_dir(&target);
            }
        })?;
        other.end();
        // From here on a checkout error must leave the fetched history in place.
        stop("clone-fetched");
        // Bare clones and unborn branches have no checkout to check the lock.
        repo.check_ownership()?;
        let files = start.checkout(&mut repo)?;
        let cloned = Cloned {
            path: target.display().to_string(),
            bare,
            fetched,
            head: repo.head(),
            files,
        };
        Ok((repo, cloned))
    }
}

#[test]
fn clone_rechecks_the_original_empty_directory_after_contacting_the_source() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("target");
    fs::create_dir(&target).unwrap();
    let existing = destination(&target).unwrap();
    fs::rename(&target, tmp.path().join("original")).unwrap();
    fs::create_dir(&target).unwrap();

    let error = claim(&target, existing.as_ref()).unwrap_err();
    assert_eq!(error.name, "destination-exists");
    assert!(fs::read_dir(&target).unwrap().next().is_none());
}
