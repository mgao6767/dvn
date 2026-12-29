//! `dvn.lock`, the small text file that ties the data to a commit of Git. It names the
//! content of every file. A comment can also say which commit holds those files.
//!
//! Where it is there, it says what the working files should be: they are compared with it
//! and not with the last commit. It comes from outside, so it may name content that is not
//! in this repository.

mod check;
mod history;
mod parse;

use crate::{
    Error, Profile, Repo, Result,
    format::*,
    model::{Hint, Tree, tree_id},
    paths,
    seen::Seen,
};
use parse::wrong;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{ErrorKind, Read},
    path::Path,
};

pub use check::{LockState, LockedFile, check_lock};
pub(crate) use history::History;

/// The content of one file.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Locked {
    /// Equal contents have equal IDs, on every computer.
    pub id: String,
    pub bytes: u64,
    /// The ID of its table, if the lock keeps those and the file holds one that dvn reads.
    /// A file with other bytes and this ID holds the same columns and values.
    pub table: Option<String>,
}

/// The files of a lock by their paths.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lock {
    pub files: BTreeMap<String, Locked>,
    /// Whether the lock keeps the IDs of tables. It says so itself, so that everybody who
    /// has the lock keeps them, and a dvn that does not know them refuses the lock.
    pub tables: bool,
    /// The commit that made this lock. Older locks name only the files.
    pub commit: Option<String>,
}

/// Whether this path is that of the lock, on any system.
pub(crate) fn is_lock(path: &str) -> bool {
    path.eq_ignore_ascii_case(Lock::NAME)
}

/// The error for the lock as a data file.
pub(crate) fn itself(path: &str) -> Error {
    Error::invalid(format!(
        "{path} says which data belongs to the project. It is not data itself"
    ))
    .named("unsupported-path")
    .about(path)
}

/// The files of a version, wherever their list comes from.
pub(crate) struct Version {
    /// What to call it: the ID of a commit, or the name of a lock.
    pub from: String,
    pub tree: Tree,
    /// Contents that no commit here holds. They must not be read, even if parts are there.
    pub missing: BTreeSet<Id>,
    /// The lock that the list comes from.
    lock: Option<Lock>,
    /// Whether it was named with `name_version`.
    pub named: bool,
}

impl Version {
    /// The files of a commit.
    pub fn committed(from: String, tree: Tree) -> Self {
        Self {
            from,
            tree,
            missing: BTreeSet::new(),
            lock: None,
            named: false,
        }
    }
    pub fn lacks(&self, id: Option<Id>) -> bool {
        id.is_some_and(|id| self.missing.contains(&id))
    }
    /// The size of a file, whose content need not be here.
    pub fn bytes(&self, repo: &Repo, path: &str, id: Id) -> Result<u64> {
        match self.lock.as_ref().and_then(|lock| lock.files.get(path)) {
            Some(file) => Ok(file.bytes),
            None => repo.file_size(id),
        }
    }
}

/// The lock as it was read or written last.
#[derive(Default)]
pub(crate) struct Current {
    raw: Option<Vec<u8>>,
    /// None as well if it cannot be used.
    lock: Option<Lock>,
}

impl Current {
    pub fn read(root: &Path) -> Result<Self> {
        let raw = raw(root)?;
        let lock = raw.as_ref().and_then(|raw| Lock::decode(raw).ok());
        Ok(Self { raw, lock })
    }
}

/// The bytes of a lock. One of this length would name more files than a commit can hold.
fn limited(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut raw = Vec::new();
    let most = 4 * LIMIT as u64;
    fs::File::open(path)?.take(most + 1).read_to_end(&mut raw)?;
    match raw.len() as u64 > most {
        true => Err(std::io::Error::other("the file is too large for a lock")),
        false => Ok(raw),
    }
}
fn raw(root: &Path) -> Result<Option<Vec<u8>>> {
    let path = root.join(Lock::NAME);
    let meta = fs::symlink_metadata(&path);
    // It may be anywhere, such as a device without an end.
    if meta.as_ref().is_ok_and(paths::link) {
        return Ok(Some(Vec::new()));
    }
    match meta.and_then(|_| limited(&path)) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == ErrorKind::NotFound || path.is_dir() => Ok(None),
        Err(e) => Err(Error::from(e)
            .told(|message| format!("{}: {message}", Lock::NAME))
            .about(Lock::NAME)),
    }
}

/// What is known about the content of working files without reading them.
pub(crate) struct Known<'a> {
    repo: &'a Repo,
    pub head: Tree,
    pub seen: Seen,
}

impl Known<'_> {
    /// The content of a file with this size and time.
    pub fn id(&self, p: &str, now: Option<Hint>) -> Option<Id> {
        let now = now?;
        // The hint is of the file when it had what the index holds for it.
        let hint = self.repo.state.tracked.get(p).copied().flatten();
        // A state that is written under a lock has nothing staged, so there this is what
        // the last commit has.
        let indexed = self.repo.state.indexed(&self.head, p);
        let indexed = indexed.filter(|_| hint == Some(now));
        indexed.or_else(|| self.seen.id(p, now))
    }
}
impl Repo {
    /// The folder of the working files.
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// The paths of the files that are tracked.
    pub fn tracked(&self) -> Vec<String> {
        self.state.tracked.keys().cloned().collect()
    }
    /// The lock of the working folder, as it was read or written last. None if there is
    /// none, or if it cannot be used. Whatever needs it then fails and says why.
    pub fn lock(&self) -> Option<&Lock> {
        self.locked().ok().flatten()
    }
    /// The same, with the error if it cannot be used.
    pub(crate) fn locked(&self) -> Result<Option<&Lock>> {
        let Some(raw) = &self.current.raw else {
            return Ok(None);
        };
        self.lockable()?;
        match &self.current.lock {
            Some(lock) => Ok(Some(lock)),
            None if raw.is_empty() => Err(wrong("is empty, or a link to another file")),
            None => Lock::decode(raw).and(Err(wrong("cannot be read"))),
        }
    }
    fn lockable(&self) -> Result<()> {
        match self.profile {
            Profile::Gear => Ok(()),
            _ => Err(Error::unsupported(
                "dvn.lock needs the default chunk profile. This repository uses the fixed profile",
            )),
        }
    }
    pub(crate) fn needed(&self) -> Result<&Lock> {
        self.locked()?.ok_or_else(|| {
            Error::invalid("there is no dvn.lock in this folder")
                .named("no-lock")
                .next("write one, in a Git repository", "dvn git on")
        })
    }
    /// Fail if somebody replaced the lock since it was read, as Git does.
    pub(crate) fn lock_stands(&self) -> Result<()> {
        if raw(&self.root)? == self.current.raw {
            return Ok(());
        }
        Err(
            Error::conflict("dvn.lock changed meanwhile. Run the command again")
                .named("file-changed-during-read")
                .about(Lock::NAME),
        )
    }
    /// Write the lock from the last commit if there is none. True if it was written.
    pub fn start_lock(&mut self) -> Result<bool> {
        self.worktree()?;
        self.mutation()?;
        self.lockable()?;
        if self.locked()?.is_some() {
            return Ok(false);
        }
        self.nothing_staged()?;
        let tree = self.tree(self.state.tip)?;
        let written = self.write_lock(&tree, self.state.tip)?;
        let mut seen = Seen::load(&self.db);
        seen.followed = Some(tree);
        seen.save(&self.db);
        Ok(written)
    }
    /// Make the lock name these files. An equal one stays as it is written. Content that is
    /// not held here has the size that the lock gives already.
    pub(crate) fn write_lock(&mut self, tree: &Tree, tip: Option<Id>) -> Result<bool> {
        let tables = self.current.lock.as_ref().is_some_and(|lock| lock.tables);
        // Taking over a copy of the files must leave their original history in place.
        let old = self.current.lock.as_ref();
        let same = old.is_some_and(|l| l.tree().as_ref().ok() == Some(tree));
        let supplied = old.and_then(|l| l.commit.clone());
        let commit =
            if same && (!self.git.writing || supplied.is_some() || self.git.merged.is_some()) {
                supplied
            } else if let Some(id) = tip
                && self.commit_obj(id)?.tree == tree_id(tree)?
            {
                Some(hex(&id))
            } else {
                // A commit of selected paths can leave files held elsewhere.
                None
            };
        self.write_lock_with(tree, tables, commit)
    }
    /// Let the lock keep the IDs of tables from now on, or no longer. True if that changed
    /// the lock. The files that it names stay.
    pub fn lock_tables(&mut self, tables: bool) -> Result<bool> {
        self.mutation()?;
        let tree = self.needed()?.tree()?;
        self.write_lock_with(&tree, tables, self.needed()?.commit.clone())
    }
    fn write_lock_with(
        &mut self,
        tree: &Tree,
        tables: bool,
        commit: Option<String>,
    ) -> Result<bool> {
        let mut lock = Lock {
            tables,
            commit,
            ..Lock::default()
        };
        // The table of a content is worked out once: the lock itself remembers it.
        let known: BTreeMap<&String, &String> = match &self.current.lock {
            Some(now) if tables => {
                let all = now.files.values();
                all.filter_map(|file| Some((&file.id, file.table.as_ref()?)))
                    .collect()
            }
            _ => BTreeMap::new(),
        };
        let unknown: BTreeSet<Id> = match tables {
            true => {
                let all = tree.values().filter(|id| !known.contains_key(&hex(id)));
                self.held(all.copied().collect())?
            }
            false => BTreeSet::new(),
        };
        let mut found = BTreeMap::new();
        for id in unknown {
            found.insert(hex(&id), self.table_of(id)?);
        }
        let table = |id: &String| match known.get(id) {
            Some(table) => Some((*table).clone()),
            None => found.get(id).cloned().flatten(),
        };
        let files: Vec<_> = tree.iter().collect();
        let size = |(path, id): &(&String, &Id)| {
            let known = self.current.lock.as_ref().and_then(|l| l.files.get(*path));
            let known = known.filter(|file| file.id == hex(id));
            self.file_size(**id)
                .or_else(|e| known.map(|file| file.bytes).ok_or(e))
        };
        let sizes = crate::parallel::map(self.limits.threads.min(8), &files, size);
        for ((path, id), bytes) in files.into_iter().zip(sizes) {
            let (id, bytes) = (hex(id), bytes?);
            let table = table(&id);
            lock.files.insert(path.clone(), Locked { id, bytes, table });
        }
        lock.check()?;
        self.lock_stands()?;
        if self.current.raw.is_some() && self.current.lock.as_ref() == Some(&lock) {
            return Ok(false);
        }
        stop("before-lock");
        io_fault("lock-write")?;
        let raw = lock.to_string().into_bytes();
        let tmp = self.root.join(format!(".dvn-lock-{}", unique()));
        let written = synced_new(&tmp, &raw).and_then(|()| {
            let replace = self.current.raw.is_some();
            Ok(rename_entry(&tmp, &self.root.join(Lock::NAME), replace)?)
        });
        if let Err(e) = written {
            let _ = fs::remove_file(tmp);
            return Err(e
                .told(|message| format!("{}: {message}", Lock::NAME))
                .about(Lock::NAME));
        }
        self.current = Current {
            raw: Some(raw),
            lock: Some(lock),
        };
        sync_dir(&self.root)?;
        Ok(true)
    }
    /// Whether the working files were brought in line with this lock. Git may have changed it
    /// since, and then `checkout_lock` does that.
    pub fn follows_lock(&self) -> Result<bool> {
        Ok(self.known()?.seen.followed == Some(self.needed()?.tree()?))
    }
    /// The same after a commit, which stands even if this fails. Then note what is known of
    /// the files, and which lock they follow.
    pub(crate) fn follow(
        &mut self,
        tree: &Tree,
        made: Option<Id>,
        mut seen: Seen,
        follows: Tree,
    ) -> Result<bool> {
        let written = self.write_lock(tree, made.or(self.state.tip));
        if written.is_ok() {
            seen.followed = Some(follows)
        }
        seen.save(&self.db);
        written.map_err(|e| {
            let made = made.map(|id| format!("the commit {} is made, but ", &hex(&id)[..12]));
            let made = made.unwrap_or_default();
            e.told(|message| format!("{made}dvn.lock does not name its files yet: {message}"))
                .next("compare the files with it", "dvn status")
                .next("write it", "dvn commit -m \"...\"")
        })
    }
    /// Give the files of a lock a name that works wherever a revision does, such as
    /// `git:main`. It comes before any other meaning of the name. A file whose content is
    /// not held here fails only when it is used.
    pub fn name_version(&mut self, name: &str, lock: &Lock) -> Result<()> {
        self.lockable()?;
        lock.tree()?;
        lock.check()?;
        self.versions.insert(name.to_string(), lock.clone());
        Ok(())
    }
    pub(crate) fn version(&self, rev: &str) -> Result<Version> {
        if let Some(lock) = self.versions.get(rev) {
            let mut version = self.version_of(lock, rev)?;
            version.named = true;
            return Ok(version);
        }
        if rev == crate::index::INDEX {
            return Ok(self.committed("the index".into(), self.index()?));
        }
        if rev == crate::index::EMPTY {
            return Ok(self.committed("nothing".into(), self.tree(None)?));
        }
        if rev == crate::index::HEAD {
            return Ok(self.committed("HEAD".into(), self.tree(self.state.tip)?));
        }
        if let Some(side) = crate::merge::SIDES.iter().position(|side| *side == rev) {
            let from = ["the base", "ours", "theirs"][side];
            return Ok(self.committed(from.into(), self.side(side)?));
        }
        let id = self.resolve(rev)?;
        Ok(self.committed(hex(&id), self.tree(Some(id))?))
    }
    /// The files of a commit, of which some may have been forgotten since.
    pub(crate) fn committed(&self, from: String, tree: Tree) -> Version {
        let mut version = Version::committed(from, tree);
        let gone = version
            .tree
            .values()
            .filter(|id| self.forgotten.contains(*id));
        version.missing = gone.copied().collect();
        version
    }
    fn version_of(&self, lock: &Lock, from: &str) -> Result<Version> {
        let tree = lock.tree()?;
        let mut missing: BTreeSet<Id> = tree.values().copied().collect();
        let held = self.held(missing.clone())?;
        missing.retain(|id| !held.contains(id));
        Ok(Version {
            from: from.to_string(),
            tree,
            missing,
            lock: Some(lock.clone()),
            named: false,
        })
    }
    /// The files of the lock.
    pub(crate) fn lock_version(&self) -> Result<Version> {
        self.version_of(self.needed()?, Lock::NAME)
    }
    /// What the working files are compared with: the files of the lock, or without one those
    /// of the last commit.
    pub(crate) fn base(&self) -> Result<Version> {
        match self.locked()? {
            Some(_) => self.lock_version(),
            None => Ok(Version::committed(
                "HEAD".into(),
                self.tree(self.state.tip)?,
            )),
        }
    }
    /// The same if it does not matter which contents are held here.
    pub(crate) fn base_tree(&self) -> Result<Tree> {
        match self.locked()? {
            Some(lock) => lock.tree(),
            None => self.tree(self.state.tip),
        }
    }
    /// The newest commit with exactly these files.
    pub(crate) fn newest_with(&self, tree: Id) -> Result<Option<Id>> {
        let mut tip = self.state.tip;
        while let Some(id) = tip {
            let commit = self.commit_obj(id)?;
            if commit.tree == tree {
                return Ok(Some(id));
            }
            tip = commit.parent
        }
        Ok(None)
    }
    /// The data commit of the current checkout, including a merge made by Git.
    pub fn current(&self) -> Result<String> {
        let Some(lock) = self.locked()? else {
            return Ok(hex(&self.resolve("HEAD")?));
        };
        let tree = tree_id(&lock.tree()?)?;
        let found = self
            .history_tip()?
            .filter(|id| self.commit_obj(*id).is_ok_and(|c| c.tree == tree));
        found.map(|id| hex(&id)).ok_or_else(|| {
            Error::invalid("no commit has exactly the files that dvn.lock names")
                .named("unknown-revision")
                .next("make one", "dvn commit -m \"...\"")
                .next("list the commits", "dvn log")
        })
    }
    /// The content of a file in a version, which has to be held here.
    pub(crate) fn file_in(&self, rev: &str, path: &str) -> Result<Id> {
        let version = self.version(rev)?;
        let id = *version
            .tree
            .get(path)
            .ok_or_else(|| self.no_file(rev, path))?;
        match version.lacks(Some(id)) {
            true => Err(self.lacking(Some(id), path, rev)),
            false => Ok(id),
        }
    }
    /// Which of these contents a commit holds. Nothing else says that all bytes of a file
    /// are here: a commit that failed may have left its list of chunks without them.
    pub(crate) fn held(&self, mut wanted: BTreeSet<Id>) -> Result<BTreeSet<Id>> {
        let manifests = self.db.join("manifests");
        let mut held = BTreeSet::new();
        let mut trees = BTreeSet::new();
        wanted.retain(|file| !self.forgotten.contains(file));
        for id in self.kept(false)? {
            if wanted.is_empty() {
                break;
            }
            let commit = self.commit_obj(id)?;
            if !trees.insert(commit.tree) {
                continue;
            }
            for file in crate::model::load_tree(&manifests, commit.tree)?.values() {
                held.extend(wanted.take(file))
            }
            if trees.len() == 1 {
                // This spares most walks through the history for what is not here.
                wanted.retain(|file| manifests.join(hex(file)).is_file())
            }
        }
        Ok(held)
    }
    pub(crate) fn known(&self) -> Result<Known<'_>> {
        Ok(Known {
            repo: self,
            head: self.tree(self.state.tip)?,
            seen: match self.locked()? {
                Some(_) => Seen::load(&self.db),
                None => Seen::default(),
            },
        })
    }
}

/// The error for content that a lock names and no commit holds.
pub(crate) fn not_held(path: &str, from: &str) -> Error {
    let e = Error::invalid(format!(
        "{path} is not held here in the version that {from} names"
    ))
    .named("not-held")
    .about(path);
    match from {
        Lock::NAME => e.next("see what is held", "dvn status --lock"),
        _ => e,
    }
}

#[cfg(test)]
#[path = "lock_tests.rs"]
mod tests;
