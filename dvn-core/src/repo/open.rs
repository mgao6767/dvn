use super::{Device, Repo};
use crate::{
    Error, Limits, Recovery, Result, bad,
    checkout::Plan,
    format::*,
    lock::{Current, Lock},
    model::*,
    pages::{Level, Profile},
    paths,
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

/// Both are full names.
fn separate(work: &Path, store: &Path) -> Result<()> {
    if store.starts_with(work) || work.starts_with(store) {
        return Err(Error::invalid(
            "the folder for the history has to be outside the working folder, and not around it",
        )
        .named("unsupported-path"));
    }
    Ok(())
}
pub(super) const DIRS: [&str; 6] = [
    "commits",
    "manifests",
    "states",
    "packs",
    "tmp",
    "transactions",
];
impl Repo {
    pub fn init(cwd: &Path) -> Result<()> {
        Self::init_with_profile(cwd, Profile::Gear)
    }
    pub fn init_with_profile(cwd: &Path, profile: Profile) -> Result<()> {
        Self::init_with_storage(cwd, profile, true)
    }
    pub fn init_with_storage(cwd: &Path, profile: Profile, compact: bool) -> Result<()> {
        if let Some(root) = paths::existing_repo(cwd)?
            && !paths::elsewhere(cwd, &root)
        {
            if root == cwd {
                let repo = Self::open(cwd, false)?;
                if !repo.bare() && repo.profile == profile && repo.compact == compact {
                    return Ok(());
                }
                return Err(Error::conflict(
                    "the existing repository uses different storage settings",
                )
                .named("destination-exists"));
            }
            return Err(Error::conflict("this folder is in a repository already")
                .named("destination-exists"));
        }
        // A new history beside the one that rdv kept would hide it.
        if let Some(earlier) = paths::earlier(cwd) {
            return Err(earlier);
        }
        Self::create(&cwd.join(".dvn"), profile, compact, false)?;
        sync_dir(cwd)
    }
    /// Make the folder `dir` a repository without working files, which others push to
    /// and clone. The folder is new or empty.
    pub fn init_bare(dir: &Path, profile: Profile, compact: bool) -> Result<()> {
        let dir = std::path::absolute(dir)?;
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?
        }
        Self::create(&dir, profile, compact, true)?;
        match dir.parent() {
            Some(parent) => sync_dir(parent),
            None => Ok(()),
        }
    }
    /// Keep the history of the folder `work` in the new folder `store`, which is neither
    /// inside `work` nor around it. Nothing is written to `work`. To open it, name both in
    /// [`OpenOptions`]. The repository does not record where `work` is, so that can be moved.
    pub fn init_apart(work: &Path, store: &Path, profile: Profile, compact: bool) -> Result<()> {
        let unnamed =
            || Error::invalid("the folder for the history needs a name").named("unsupported-path");
        let work = work.canonicalize()?;
        let store = std::path::absolute(store)?;
        let name = store.file_name().ok_or_else(unnamed)?;
        let parent = store.parent().ok_or_else(unnamed)?;
        // Look where it would be before any folder is made.
        let mut there = parent;
        while !there.try_exists()? {
            there = there.parent().ok_or_else(unnamed)?
        }
        let rest = store.strip_prefix(there).map_err(|_| unnamed())?;
        if rest.components().any(|c| c.as_os_str() == "..") {
            return Err(unnamed());
        }
        separate(&work, &there.canonicalize()?.join(rest))?;
        fs::create_dir_all(parent)?;
        Self::create(&parent.join(name), profile, compact, false)?;
        sync_dir(parent)
    }
    fn create(db: &Path, profile: Profile, compact: bool, bare: bool) -> Result<()> {
        let exists = || {
            let db = db.display().to_string();
            let what = match bare {
                true => "exists already and is not empty",
                false => "exists already",
            };
            Error::conflict(format!("{db} {what}"))
                .named("destination-exists")
                .about(db)
        };
        match fs::create_dir(db) {
            Ok(()) => {}
            // A bare repository may take a folder that is there and empty.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if !bare || !db.is_dir() || fs::read_dir(db)?.next().is_some() {
                    return Err(exists());
                }
            }
            Err(e) => return Err(e.into()),
        }
        let lock = File::create_new(db.join("lock"))?;
        lock.lock()?;
        for dir in DIRS {
            fs::create_dir(db.join(dir))?
        }
        let mut state = State::default();
        state.settings.bare = bare;
        let key = put(&db.join("states"), b'S', &state.encode()?)?;
        publish(&db.join("HEAD"), hex(&key).as_bytes())?;
        // Data in a folder that Git tracks is not to end up in Git through the back door.
        synced_new(&db.join(".gitignore"), b"*\n")?;
        // That it is bare is said in a part of the state, which the header has to allow.
        let level = match bare {
            true => Level::Names,
            false => Level::Notes,
        };
        synced_new(&db.join("FORMAT"), &profile.header(compact, level))?;
        sync_dir(db)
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
        let (limits, writable) = (options.limits.check()?, options.writable);
        for name in ["lock", "FORMAT", "HEAD"].into_iter().chain(DIRS) {
            let found = match fs::symlink_metadata(db.join(name)) {
                // An empty folder holds nothing, so one that is missing is the same. Git,
                // archives and programs that copy files leave empty folders out.
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && DIRS.contains(&name) => {
                    match fs::create_dir(db.join(name)) {
                        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => Err(e),
                        _ => fs::symlink_metadata(db.join(name)),
                    }
                }
                found => found,
            };
            let m = found.map_err(|e| bad(format!("{name}: {e}")))?;
            if paths::link(&m)
                || (if DIRS.contains(&name) {
                    !m.is_dir()
                } else {
                    !m.is_file()
                })
            {
                return Err(bad(format!("unexpected repository entry {name}")));
            }
        }
        let lock = File::open(db.join("lock"))?;
        acquire(&lock, writable, options.wait)?;
        if !writable
            && (db.join("transactions/active").try_exists()?
                || db.join("transactions/refs").try_exists()?)
        {
            lock.unlock()?;
            acquire(&lock, true, options.wait)?
        }
        let (profile, compact, level) = Profile::from_header(&read_small(&db.join("FORMAT"))?)?;
        // Compact packs may hold dense chunks from the first commit.
        let dense = compact;
        limits.apply(dense);
        let state_id = parse(
            std::str::from_utf8(&read_small(&db.join("HEAD"))?).map_err(|_| bad("invalid HEAD"))?,
        )?;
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
            _lock: lock,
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
        repo.recover_refs()?;
        let plan = match repo.db.join("transactions/active").try_exists()? {
            true => Plan::load(&repo.db).ok(),
            false => None,
        };
        match repo.recover() {
            // Published history does not depend on the unresolved working files.
            Err(e) if !writable && e.kind() == crate::ErrorKind::Conflict => repo.warning = Some(e),
            other => repo.recovery = other?,
        }
        repo.forgotten = crate::forget::load(&repo.db)?;
        repo.reconcile()?;
        // The journal alone says how to recover. Git may have changed the lock since.
        repo.current = Current::read(&repo.root)?;
        if let (Recovery::Finished, Some(plan)) = (&repo.recovery, plan) {
            repo.finished(&plan)?
        }
        Ok(repo)
    }
    /// After a checkout that was stopped once its files were in place: those that got what
    /// the lock names follow it, although nobody could note it then.
    fn finished(&self, plan: &Plan) -> Result<()> {
        let Some(lock) = &self.lock() else {
            return Ok(());
        };
        let (lock, mut seen) = (lock.tree()?, Seen::load(&self.db));
        let mut follows = match seen.followed.take() {
            Some(tree) => tree,
            None => self.tree(self.state.tip)?,
        };
        for c in &plan.changes {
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
