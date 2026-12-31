//! Locate and lock a repository, read its state, and recover interrupted publication.
use super::init::{DIRS, separate};
use super::{Device, Repo, Transaction};
use crate::{
    Error, Limits, Recovery, Result, bad,
    checkout::Change,
    format::*,
    lock::{Current, Lock},
    model::*,
    pages::Profile,
    paths, scan,
    seen::Seen,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, TryLockError},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// How to open a repository.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct OpenOptions {
    /// Where the history is, if not in `.dvn` in the folder or in one above it.
    pub store: Option<PathBuf>,
    /// Whether it will be changed. There can be one writer or any number of readers.
    pub writable: bool,
    pub limits: Limits,
    /// How long to wait while another program uses it. None waits until it is free, and
    /// zero does not wait. When the time is over, the error has the kind `Busy`.
    pub wait: Option<Duration>,
}
fn acquire(lock: &File, writable: bool, wait: Option<Duration>) -> Result<()> {
    if wait.is_none() && crate::watch::current().is_none() {
        let locked = match writable {
            true => lock.lock(),
            false => lock.lock_shared(),
        };
        return Ok(locked?);
    }
    let start = Instant::now();
    loop {
        let tried = if writable {
            lock.try_lock()
        } else {
            lock.try_lock_shared()
        };
        match tried {
            Ok(()) => return Ok(()),
            Err(TryLockError::Error(e)) => return Err(e.into()),
            Err(TryLockError::WouldBlock) => {}
        }
        crate::watch::check()?;
        let left = wait.map(|wait| wait.saturating_sub(start.elapsed()));
        if left.is_some_and(|left| left.is_zero()) {
            return Err(
                Error::conflict("another program uses the repository").named("repository-busy")
            );
        }
        let pause = Duration::from_millis(20);
        std::thread::sleep(left.map_or(pause, |left| left.min(pause)))
    }
}

fn read_head(db: &Path) -> Result<Id> {
    let bytes = read_small(&db.join("HEAD"))?;
    parse(std::str::from_utf8(&bytes).map_err(|_| bad("invalid HEAD"))?)
}

/// A lock only protects the file that was opened. After a rename,
/// another writer can hold a different lock at the same path.
fn check_lock(db: &Path, held: &File) -> Result<()> {
    if !scan::same_file(held, &open_record(&db.join("lock"))?)? {
        return Err(
            Error::conflict("the repository lock changed. Reopen the repository")
                .named("repository-busy"),
        );
    }
    Ok(())
}

/// Git and archive tools may omit empty directories. Repair them only
/// under the lock, so an opener cannot undo another writer's cleanup.
fn ensure_directories(db: &Path) -> Result<()> {
    for name in DIRS {
        let path = db.join(name);
        let found = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match fs::create_dir(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(e),
                _ => fs::symlink_metadata(&path),
            },
            found => found,
        };
        let m = found.map_err(|e| bad(format!("{name}: {e}")))?;
        if !m.is_dir() || paths::link(&m) {
            return Err(bad(format!("unexpected repository entry {name}")));
        }
    }
    Ok(())
}

impl Repo {
    /// Require both the writer's lock and the generation it is working
    /// from before replacing files, publishing, or collecting old states.
    pub(crate) fn check_ownership(&self) -> Result<()> {
        check_lock(&self.db, &self.lock_file)?;
        if read_head(&self.db)? != self.state_id {
            return Err(
                Error::conflict("HEAD changed. Reopen the repository").named("repository-busy")
            );
        }
        Ok(())
    }

    pub fn open(cwd: &Path, writable: bool) -> Result<Self> {
        Self::open_with(cwd, writable, Limits::default())
    }
    /// Open a repository whose operations keep to these limits.
    pub fn open_with(cwd: &Path, writable: bool, limits: Limits) -> Result<Self> {
        let options = OpenOptions {
            writable,
            limits,
            ..OpenOptions::default()
        };
        Self::open_by(cwd, &options)
    }
    /// Open the repository of a folder in the way that the options say.
    pub fn open_by(cwd: &Path, options: &OpenOptions) -> Result<Self> {
        let none = |what: &str| Error::invalid(what).named("not-a-repository");
        let (root, db) = match &options.store {
            None => {
                let found = paths::existing_repo(cwd)?;
                // A folder that is itself a repository, and nearer than any `.dvn`.
                if let Some(bare) = paths::bare_repo(cwd)
                    && found.as_ref().is_none_or(|root| bare.starts_with(root))
                {
                    return Self::open_at(bare.clone(), bare, false, true, options);
                }
                if let Some(root) = &found
                    && root.join(Lock::NAME).is_file()
                    && paths::elsewhere(cwd, root)
                {
                    return Err(Error::invalid(format!(
                        "this folder is in another working tree of Git than the repository in {}",
                        root.display()
                    ))
                    .named("not-a-repository")
                    .next("start one here", "dvn init"));
                }
                let root = found.ok_or_else(|| {
                    paths::earlier(cwd).unwrap_or_else(|| {
                        none("this folder is in no repository of dvn")
                            .next("start one here", "dvn init")
                    })
                })?;
                let db = root.join(".dvn");
                (root, db)
            }
            Some(store) => {
                if !store.join("FORMAT").is_file() {
                    return Err(none(
                        "the folder for the history holds no repository of dvn",
                    ));
                }
                separate(&cwd.canonicalize()?, &store.canonicalize()?)?;
                (std::path::absolute(cwd)?, std::path::absolute(store)?)
            }
        };
        Self::open_at(root, db, options.store.is_some(), false, options)
    }
    /// Open the repository in the folder `db`, whose working files are in `root`. `alone`
    /// says that `db` was found as a repository by itself, which a bare one is.
    pub(crate) fn open_at(
        root: PathBuf,
        db: PathBuf,
        apart: bool,
        alone: bool,
        options: &OpenOptions,
    ) -> Result<Self> {
        options.limits.check()?;
        let lock = open_record(&db.join("lock"))?;
        acquire(&lock, options.writable, options.wait)?;
        Self::open_locked(root, db, apart, alone, options, lock)
    }

    pub(super) fn open_locked(
        root: PathBuf,
        db: PathBuf,
        apart: bool,
        alone: bool,
        options: &OpenOptions,
        lock: File,
    ) -> Result<Self> {
        let (writable, limits) = (options.writable, options.limits);
        check_lock(&db, &lock)?;
        ensure_directories(&db)?;
        let mut pending = Transaction::pending(&db)?;
        if !writable && pending.is_some() {
            lock.unlock()?;
            acquire(&lock, true, options.wait)?;
            check_lock(&db, &lock)?;
            pending = Transaction::pending(&db)?;
        }
        let (profile, compact, level) = Profile::from_header(&read_small(&db.join("FORMAT"))?)?;
        // Compact packs may hold dense chunks from the first commit.
        let dense = compact;
        limits.apply(dense);
        let state_id = read_head(&db)?;
        let state = State::decode(&get(&db.join("states"), b'S', state_id)?)?;
        // Its working files are somewhere that only whoever made it knows.
        if alone && !state.settings.bare {
            return Err(Error::invalid(format!(
                "{} holds the history of a repository whose working files are elsewhere",
                db.display()
            ))
            .named("not-a-repository"));
        }
        let mut repo = Self {
            root,
            db,
            apart,
            state,
            state_id,
            profile,
            compact,
            dense,
            lock_file: lock,
            writable,
            warning: None,
            recovery: Recovery::Nothing,
            delta_depth: crate::codec::MAX_DEPTH,
            device: Device::Cpu,
            limits,
            current: Current::default(),
            versions: BTreeMap::new(),
            forgotten: BTreeSet::new(),
            notes: BTreeMap::new(),
            noting: std::sync::Mutex::new(None),
            amend: None,
            git: Default::default(),
            level: std::sync::Mutex::new(level),
            upgraded: std::sync::atomic::AtomicBool::new(false),
            branched: std::sync::atomic::AtomicBool::new(false),
        };
        match pending {
            Some(Transaction::References) => repo.recover_refs()?,
            Some(Transaction::Sweep) => repo.recover_sweep()?,
            _ => {}
        }
        let (recovery, changes) = match repo.recover() {
            // Published history does not depend on the unresolved working files.
            Err(e) if !writable && e.kind() == crate::ErrorKind::Conflict => {
                repo.warning = Some(e);
                (Recovery::Nothing, Vec::new())
            }
            other => other?,
        };
        repo.recovery = recovery;
        repo.forgotten = crate::forget::load(&repo.db)?;
        repo.reconcile()?;
        // The journal alone says how to recover. Git may have changed the lock since.
        repo.current = Current::read(&repo.root)?;
        if matches!(recovery, Recovery::Finished) {
            repo.finished(&changes)?
        }
        Ok(repo)
    }
    /// After a checkout that was stopped once its files were in place: those that got what
    /// the lock names follow it, although nobody could note it then.
    fn finished(&self, changes: &[Change]) -> Result<()> {
        let Some(lock) = &self.lock() else {
            return Ok(());
        };
        let (lock, mut seen) = (lock.tree()?, Seen::load(&self.db));
        let mut follows = match seen.followed.take() {
            Some(tree) => tree,
            None => self.tree(self.state.tip)?,
        };
        for c in changes {
            match c.new {
                new if new.as_ref() != lock.get(&c.path) => {}
                Some(id) => _ = follows.insert(c.path.clone(), id),
                None => _ = follows.remove(&c.path),
            }
        }
        seen.followed = Some(follows);
        seen.save(&self.db);
        Ok(())
    }
}
