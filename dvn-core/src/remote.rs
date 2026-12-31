//! Other repositories: their names and addresses, and how commits get from one to another.
//!
//! A remote is a repository like this one, in a folder of this machine. Nothing of it is
//! special: a fetch reads it as any reader does, and a push writes it as its own writer.
//!
//! What travels is every record that the commits of a branch need and that the receiver
//! lacks: the chunks first, into new packs that nothing names yet, then the lists of files
//! and the commits, and last the state of the receiver, which names the packs and moves
//! the branches in one step. Whatever stops before that step leaves files that nobody
//! reads, and `gc` removes them.

mod accept;
mod answer;
mod clone;
mod config;
mod fetch;
mod location;
mod locked;
mod pull;
mod push;
mod receive;
mod repair;

use crate::{
    Error, Repo, Result,
    format::*,
    history::Ancestry,
    http::Reached,
    model::*,
    names,
    pack::Store,
    pages::Profile,
    repo::OpenOptions,
    web::Web,
    wire::{Far, Session},
};
use location::elsewhere;
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::Duration,
};

pub use answer::{Cloned, Fetched, NameChange, Pulled, PushOptions, Pushed, RemoteBranch};
pub(crate) use location::{Ssh, Where, locate, place, unescaped};

/// The remote that a clone comes from.
pub const ORIGIN: &str = "origin";

/// How long to wait for another repository while a program uses it.
pub(crate) const WAIT: Duration = Duration::from_secs(30);

/// What a repository says of itself to one that exchanges commits with it.
#[derive(Clone, Debug)]
pub(crate) struct Info {
    pub profile: Profile,
    pub compact: bool,
    pub bare: bool,
    /// Whether Git says which data is in place there.
    pub follows_git: bool,
    /// The branch that `HEAD` names.
    pub head: Option<String>,
    pub detached: Option<Id>,
    pub heads: Vec<(String, Id)>,
    pub tags: Vec<(String, Id)>,
}

/// Advertisements and push --all include only local branches with commits.
fn local_branches(state: &State) -> Vec<(String, Id)> {
    state
        .refs
        .iter()
        .filter_map(|(name, id)| Some((name.strip_prefix(HEADS)?.to_owned(), *id)))
        .collect()
}

impl Info {
    /// A static server exposes the same references as a live repository.
    pub(crate) fn from_state(
        state: &State,
        profile: Profile,
        compact: bool,
        follows_git: bool,
        tags: Vec<(String, Id)>,
    ) -> Self {
        Self {
            profile,
            compact,
            bare: state.settings.bare,
            follows_git,
            head: state.head.clone(),
            detached: state.tip.filter(|_| state.head.is_none()),
            heads: local_branches(state),
            tags,
        }
    }

    pub(crate) fn tip(&self, branch: &str) -> Option<Id> {
        self.heads
            .iter()
            .find(|(name, _)| name == branch)
            .map(|(_, id)| *id)
    }
}

impl Default for Info {
    fn default() -> Self {
        Self {
            profile: Profile::Gear,
            compact: true,
            bare: false,
            follows_git: false,
            head: None,
            detached: None,
            heads: Vec::new(),
            tags: Vec::new(),
        }
    }
}

/// Begin with the tips we can advertise. A fast-forward normally meets
/// one of them without a walk of the local history. A loose commit below
/// a tip may also be the remains of a stopped transfer: check reachability
/// before treating its files as held.
pub(crate) struct Have<'a> {
    repo: &'a Repo,
    pub tips: Vec<Id>,
    known: BTreeSet<Id>,
    complete: bool,
}

impl<'a> Have<'a> {
    fn new(repo: &'a Repo) -> Self {
        let tips = repo.starts();
        Self {
            repo,
            known: tips.iter().copied().collect(),
            complete: tips.is_empty(),
            tips,
        }
    }
    pub fn contains(&mut self, id: &Id) -> Result<bool> {
        if self.known.contains(id) {
            return Ok(true);
        }
        if self.complete || !self.repo.db.join("commits").join(hex(id)).try_exists()? {
            return Ok(false);
        }
        self.known.extend(self.repo.before(&self.tips)?);
        self.complete = true;
        Ok(self.known.contains(id))
    }
}

/// A repository that commits are read from, wherever it is. What the receiving side
/// asks for is then available by ID in memory or on disk.
pub(crate) trait Source {
    /// The folder of the commits.
    fn commits(&self) -> &Path;
    /// The folder of the trees, the files and their pages.
    fn manifests(&self) -> &Path;
    /// Have the commits that lead to the requested tips, back to our own.
    fn history(&mut self, tips: &[Id], have: &mut Have<'_>) -> Result<()>;
    fn trees(&mut self, ids: &[Id]) -> Result<()>;
    /// Have the record of each file there, and with true its pages as well.
    fn files(&mut self, ids: &[(Id, bool)]) -> Result<crate::pages::Loaded>;
    /// Whether the content of a file that was asked for is forgotten at the source.
    fn forgotten(&self, id: &Id) -> bool;
    /// Bring these chunks, none of which is in `store`, into new packs of it.
    fn chunks(
        &mut self,
        store: &mut Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)>;
}

/// A repository in a folder of this machine: all of it is there already.
pub(crate) struct Local<'a> {
    repo: &'a Repo,
    commits: PathBuf,
    manifests: PathBuf,
    store: Store,
}

impl<'a> Local<'a> {
    pub(crate) fn new(repo: &'a Repo) -> Result<Self> {
        Ok(Self {
            repo,
            commits: repo.db.join("commits"),
            manifests: repo.db.join("manifests"),
            store: repo.store()?,
        })
    }
}

impl Source for Local<'_> {
    fn commits(&self) -> &Path {
        &self.commits
    }
    fn manifests(&self) -> &Path {
        &self.manifests
    }
    fn history(&mut self, _: &[Id], _: &mut Have<'_>) -> Result<()> {
        Ok(())
    }
    fn trees(&mut self, _: &[Id]) -> Result<()> {
        Ok(())
    }
    fn files(&mut self, _: &[(Id, bool)]) -> Result<crate::pages::Loaded> {
        Ok(Default::default())
    }
    fn forgotten(&self, id: &Id) -> bool {
        self.repo.forgotten.contains(id)
    }
    fn chunks(
        &mut self,
        store: &mut Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        store.adopt(&self.store, wanted, dir, tmp)
    }
}

/// Repair uses the storage format and chunks, independently of references.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    Fetch,
    Push,
    Repair,
}

/// The other repository of a fetch or a push.
enum Other {
    Near(Box<Repo>),
    Far(Box<Session>),
    Web(Box<Web>),
}

impl Other {
    fn reach(address: &str, access: Access, limits: crate::Limits) -> Result<(Self, Info)> {
        let connect = || {
            let other = Self::open(address, access, limits)?;
            let info = match &other {
                Self::Near(repo) => repo.info(access == Access::Repair)?,
                Self::Far(session) => session.info.clone(),
                Self::Web(web) => web.info.clone(),
            };
            Ok((other, info))
        };
        connect().map_err(|mut e: Error| {
            if e.name == "damaged-data" {
                // Recovery commands from a peer would act on the local repository.
                e.next.clear();
                e.message = format!("at {address}: {}", e.message);
            }
            e
        })
    }
    fn open(address: &str, access: Access, limits: crate::Limits) -> Result<Self> {
        let path = match place(address)? {
            Where::Ssh(ssh) => return Ok(Self::Far(Box::new(Session::open(&ssh, access)?))),
            // A dvn that the server starts for each request, or the files alone.
            Where::Web(address) => {
                return Ok(match crate::http::reach(&address, access)? {
                    Reached::Dvn(session) => Self::Far(session),
                    Reached::Files(client) => Self::Web(Box::new(Web::open(
                        client,
                        &address,
                        limits,
                        access == Access::Repair,
                    )?)),
                });
            }
            Where::Folder(path) => path,
        };
        let path = path.to_str().ok_or_else(|| elsewhere(address))?;
        let (root, db, alone) = locate(path)?;
        let options = OpenOptions {
            writable: access == Access::Push,
            limits,
            wait: Some(WAIT),
            ..OpenOptions::default()
        };
        let repo = Repo::open_at(root, db, false, alone, &options).map_err(|e| {
            match e.name == "repository-busy" {
                true => {
                    Error::conflict(format!("another program uses the repository at {address}"))
                        .named("repository-busy")
                }
                false => e,
            }
        })?;
        Ok(Self::Near(Box::new(repo)))
    }
    fn source(&mut self, destination: &Repo) -> Result<Box<dyn Source + '_>> {
        let tmp = destination.db.join("tmp");
        Ok(match self {
            Self::Near(repo) => Box::new(Local::new(repo)?),
            Self::Far(session) => Box::new(Far::new(&mut session.pipe, &tmp)?),
            Self::Web(web) => Box::new(web.source(&tmp)?),
        })
    }
    fn send(&mut self, repo: &Repo, ask: &PushAsk) -> Result<Accepted> {
        match self {
            Self::Near(other) => other.accept_push(&mut Local::new(repo)?, ask, None),
            Self::Far(session) => session.push(repo, ask),
            Self::Web(_) => {
                Err(Error::unsupported("a web server takes no push").named("read-only"))
            }
        }
    }
    /// Let go of it in good order.
    fn end(self) {
        if let Self::Far(session) = self {
            session.end()
        }
    }
}

/// What a push asks of the repository that it goes to.
#[derive(Clone, Debug)]
pub(crate) struct PushAsk {
    pub branch: String,
    /// The commit that the branch is to name. None removes the branch.
    pub tip: Option<Id>,
    pub force: bool,
    pub tags: Vec<(String, Id)>,
}

/// Over HTTP the lock is released between requests. Check the names
/// against the original advertisement on every attempt.
#[derive(Default)]
pub(crate) struct Seen {
    pub branch: Option<Id>,
    pub tags: std::collections::BTreeMap<String, Id>,
}

/// What the repository that was pushed to did.
#[derive(Clone, Debug, Default)]
pub(crate) struct Accepted {
    pub copied: Copied,
    /// The tags that it wrote.
    pub tags: Vec<String>,
}

/// What was copied from one repository to another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Copied {
    pub commits: u64,
    pub chunks: u64,
    /// The bytes of the chunks as they are stored.
    pub bytes: u64,
    /// Files whose content the sender has forgotten, so that it is forgotten at the
    /// receiver as well.
    pub forgotten: u64,
    /// Files whose content the receiver has forgotten. It did not come back.
    pub kept_out: u64,
    packs: Vec<Id>,
}

/// The branch of a remote that the branch of `HEAD` follows, and how far the two are
/// apart.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Upstream {
    /// `REMOTE/BRANCH`.
    pub name: String,
    /// Commits here that the branch of the remote did not have when it was last seen.
    pub ahead: u64,
    /// Commits that it had then and that are not in the branch here.
    pub behind: u64,
}
impl Repo {
    /// What this repository says of itself to another one.
    pub(crate) fn info(&self, repair: bool) -> Result<Info> {
        if repair {
            return Ok(Info {
                profile: self.profile,
                compact: self.compact,
                ..Info::default()
            });
        }
        Ok(Info::from_state(
            &self.state,
            self.profile,
            self.compact,
            self.leads().is_err(),
            self.tag_refs()?,
        ))
    }
    /// Reach the repository that an address names, to exchange commits with it.
    fn reach(&self, address: &str, access: Access) -> Result<(Other, Info)> {
        // Before it is opened: this program holds the lock of its own repository.
        if let Where::Folder(path) = place(address)?
            && let Some(path) = path.to_str()
            && let Ok((_, db, _)) = locate(path)
            && db.canonicalize()? == self.db.canonicalize()?
        {
            return Err(Error::invalid(format!(
                "{address} is this repository itself"
            )));
        }
        let (other, info) = Other::reach(address, access, self.limits)?;
        if (info.profile, info.compact) != (self.profile, self.compact) {
            return Err(Error::invalid(format!(
                "the repository at {address} was made with another --profile or --storage than this one, and the two cannot exchange commits"
            ))
            .named("other-format"));
        }
        Ok((other, info))
    }
}
