use crate::{
    Committed, Damage, Damaged, Error, FileState, Limits, Log, Logged, Recovery, Result, Status,
    Tracked, Verified, bad,
    buffer::Buffer,
    format::*,
    limits::Shares,
    model::*,
    pack::{Encoded, Known, Store, Tables, Writer},
    pages::{self, Builder, Profile},
    paths,
    reuse::{Pace, Place},
    scan,
    table::layout::Layout,
};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, TryLockError},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub struct Repo {
    pub(crate) root: PathBuf,
    pub(crate) db: PathBuf,
    /// Whether the repository is outside the working folder.
    pub(crate) apart: bool,
    pub(crate) state: State,
    pub(crate) state_id: Id,
    pub(crate) profile: Profile,
    pub(crate) compact: bool,
    /// Whether packs may hold dense chunks, which commits make.
    pub(crate) dense: bool,
    _lock: File,
    writable: bool,
    warning: Option<Error>,
    recovery: Recovery,
    delta_depth: u8,
    device: Device,
    pub(crate) limits: Limits,
}
// Walks the previous manifest beside a new scan to find the old chunk at the same offset.
// One of another length helps where content was inserted or removed after its start.
struct Bases<'a> {
    cursor: Option<pages::Cursor<'a>>,
    old_offset: u64,
    offset: u64,
}
impl<'a> Bases<'a> {
    fn new(dir: &'a Path, profile: Profile, previous: Option<Id>) -> Result<Self> {
        Ok(Self {
            cursor: previous
                .map(|id| pages::Cursor::open(dir, profile, id))
                .transpose()?,
            old_offset: 0,
            offset: 0,
        })
    }
    fn next(&mut self, len: usize) -> Result<Option<Id>> {
        let mut base = None;
        while self.old_offset <= self.offset
            && let Some(cursor) = &mut self.cursor
        {
            let Some((id, old_len)) = cursor.next(|_| {})? else {
                self.cursor = None;
                break;
            };
            if self.old_offset == self.offset {
                base = Some(id)
            }
            self.old_offset += u64::from(old_len);
        }
        self.offset = self
            .offset
            .checked_add(len as u64)
            .ok_or_else(|| bad("file length overflow"))?;
        Ok(base)
    }
}
// Stop reading bases for a while once several in a row produce no useful delta.
#[derive(Default)]
struct BaseBudget {
    misses: Cell<u8>,
    skip: Cell<u8>,
}
impl BaseBudget {
    fn filter(&self, base: Option<Id>) -> Option<Id> {
        if base.is_some() && self.skip.get() > 0 {
            self.skip.set(self.skip.get() - 1);
            return None;
        }
        base
    }
    fn record(&self, delta: Option<bool>) {
        match delta {
            Some(true) => self.misses.set(0),
            Some(false) if self.misses.get() == 3 => {
                self.misses.set(0);
                self.skip.set(31)
            }
            Some(false) => self.misses.set(self.misses.get() + 1),
            None => {}
        }
    }
}
/// How willing a commit is to try the old chunks where content of a new one probably was.
/// Every try reads them, so each further miss in a row lets go of twice as many of the
/// next ones, up to 31, and one hit brings all of them back.
///
/// Both counts belong to the thread that takes the chunks of a file in their order, so
/// the same file is stored the same way however fast the workers are.
#[derive(Default)]
struct Guesses {
    misses: Cell<u8>,
    skip: Cell<u8>,
}
impl Guesses {
    fn filter(&self, base: Option<Id>) -> Option<Id> {
        if base.is_some() && self.skip.get() > 0 {
            self.skip.set(self.skip.get() - 1);
            return None;
        }
        base
    }
    fn record(&self, guess: Option<bool>) {
        match guess {
            Some(true) => {
                self.misses.set(0);
                self.skip.set(0)
            }
            Some(false) => {
                // Two misses cost nothing, so that mixed content keeps most of its tries.
                let misses = (self.misses.get() + 1).min(7);
                self.misses.set(misses);
                if misses > 2 {
                    self.skip.set((1 << (misses - 2)) - 1)
                }
            }
            None => {}
        }
    }
}
/// What the starts of both versions of a large file say about it. All of this only helps
/// to store the new one well.
struct Versions {
    new: Option<Layout>,
    old: Option<Layout>,
    pace: Pace,
}
impl Default for Versions {
    fn default() -> Self {
        Self {
            new: None,
            old: None,
            pace: Pace::EVEN,
        }
    }
}
impl Versions {
    fn new(path: &Path, history: &Store, manifests: &Path, old: Option<Id>) -> Result<Self> {
        let mut file = File::open(path)?;
        let size = file.metadata()?.len();
        let mut found = Self::default();
        if size < scan::SMALL {
            return Ok(found);
        }
        found.new = Layout::read(size, |bytes, at| {
            file.seek(SeekFrom::Start(at))?;
            Ok(file.read_exact(bytes)?)
        });
        let Some(old) = old else {
            return Ok(found);
        };
        let mut old = Stored::open(history, manifests, old)?;
        let old_size = old.size;
        if let Some(new) = &found.new {
            found.old = Layout::read(old_size, |bytes, at| old.read(bytes, at));
            if let Some(old) = &found.old {
                found.pace = new.pace(old)
            }
            return Ok(found);
        }
        // Lines have no fixed length, but their average hardly varies along a file. Both
        // are taken from equally many bytes, so that equal files have equal averages.
        let len = scan::SMALL.min(old_size) as usize;
        let (mut a, mut b) = (vec![0; len], vec![0; len]);
        file.seek(SeekFrom::Start(0))?;
        file.read_exact(&mut b)?;
        if crate::table::text::detect(&b).is_none() {
            return Ok(found);
        }
        old.read(&mut a, 0)?;
        if crate::table::text::detect(&a).is_some() {
            let lines = |bytes: &[u8]| bytes.iter().filter(|b| **b == b'\n').count().max(1) as u64;
            found.pace.ratio = (lines(&b), lines(&a));
        }
        Ok(found)
    }
}
/// A committed file, for a few reads that mostly go forward.
struct Stored<'a> {
    history: &'a Store,
    manifests: &'a Path,
    file: Id,
    size: u64,
    /// What follows the chunk held here.
    rest: pages::Cursor<'a>,
    /// A chunk and where it starts.
    held: (u64, Buffer),
}
impl<'a> Stored<'a> {
    fn open(history: &'a Store, manifests: &'a Path, file: Id) -> Result<Self> {
        let rest = pages::Cursor::open(manifests, history.profile(), file)?;
        Ok(Self {
            history,
            manifests,
            file,
            size: rest.size,
            rest,
            held: (0, Buffer::default()),
        })
    }
    fn read(&mut self, mut bytes: &mut [u8], mut at: u64) -> Result<()> {
        while !bytes.is_empty() {
            if at < self.held.0 {
                self.rest = pages::Cursor::open(self.manifests, self.history.profile(), self.file)?;
                self.held = (0, Buffer::default())
            }
            let end = self.held.0 + self.held.1.len() as u64;
            if at >= end {
                let mut skip = at - end;
                let found = self.rest.after(&mut skip)?;
                let (id, len) = found.ok_or_else(|| bad("read outside a file"))?;
                self.held = (at - skip, self.history.read(id, len)?)
            }
            let from = &self.held.1[(at - self.held.0) as usize..];
            let take = from.len().min(bytes.len());
            bytes[..take].copy_from_slice(&from[..take]);
            bytes = &mut bytes[take..];
            at += take as u64
        }
        Ok(())
    }
}
struct SmallFile {
    chunks: Vec<(Id, Buffer, Encoded)>,
    /// The file's ID if its last committed version is the same.
    unchanged: Option<Id>,
    size: u64,
    stamp: scan::Stamp,
}
#[non_exhaustive]
pub struct CommitProgress<'a> {
    pub path: &'a str,
    pub file_bytes: u64,
    pub logical_bytes: u64,
    pub new_payload_bytes: u64,
}
/// Where commits compute chunk IDs. The IDs are the same everywhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Device {
    #[default]
    Cpu,
    /// Hash batches on the first CUDA device. If it is not `required`, any device failure
    /// falls back to the CPU. Needs a build with the `cuda` feature.
    Cuda { required: bool, batch_mib: usize },
}
/// Workers used when the caller states no preference. Measured commit throughput levels
/// off by eight, so larger machines keep their remaining cores.
pub fn default_workers() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(64))
}
fn now() -> Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|t| t.as_nanos().try_into().ok())
        .ok_or_else(|| Error::unsupported("clock outside supported range"))
}
fn utc(ns: i64) -> String {
    let seconds = ns.div_euclid(1_000_000_000);
    let day = seconds.div_euclid(86400) + 719468;
    let clock = seconds.rem_euclid(86400);
    // Number days from March 1 so the leap day falls at the end of its year.
    let era = day.div_euclid(146097);
    let ordinal = day.rem_euclid(146097);
    let y = (ordinal - ordinal / 1460 + ordinal / 36524 - ordinal / 146096) / 365;
    let doy = ordinal - (365 * y + y / 4 - y / 100);
    let m = (5 * doy + 2) / 153;
    let dom = doy - (153 * m + 2) / 5 + 1;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = era * 400 + y + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{dom:02}T{:02}:{:02}:{:02}Z",
        clock / 3600,
        clock / 60 % 60,
        clock % 60
    )
}
/// Files added, modified and removed between two versions.
fn count(old: &Tree, new: &Tree) -> (u64, u64, u64) {
    let added = new.keys().filter(|p| !old.contains_key(*p)).count();
    let removed = old.keys().filter(|p| !new.contains_key(*p)).count();
    let modified = new
        .iter()
        .filter(|(p, f)| old.get(*p).is_some_and(|old| old != *f))
        .count();
    (added as u64, modified as u64, removed as u64)
}
/// How to open a repository.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct OpenOptions {
    /// Where the history is, if not in `.rdv` in the folder or in one above it.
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
const DIRS: [&str; 6] = [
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
        if paths::existing_repo(cwd)?.is_some() {
            return Err(Error::conflict("this folder is in a repository already")
                .named("destination-exists"));
        }
        Self::create(&cwd.join(".rdv"), profile, compact)?;
        sync_dir(cwd)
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
        Self::create(&parent.join(name), profile, compact)?;
        sync_dir(parent)
    }
    fn create(db: &Path, profile: Profile, compact: bool) -> Result<()> {
        fs::create_dir(db).map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => {
                let db = db.display().to_string();
                Error::conflict(format!("{db} exists already"))
                    .named("destination-exists")
                    .about(db)
            }
            _ => e.into(),
        })?;
        let lock = File::create_new(db.join("lock"))?;
        lock.lock()?;
        for dir in DIRS {
            fs::create_dir(db.join(dir))?
        }
        let key = put(&db.join("states"), b'S', &State::default().encode()?)?;
        publish(&db.join("HEAD"), hex(&key).as_bytes())?;
        // Data in a folder that Git tracks is not to end up in Git through the back door.
        synced_new(&db.join(".gitignore"), b"*\n")?;
        synced_new(&db.join("FORMAT"), profile.header(compact))?;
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
        let (limits, writable) = (options.limits.check()?, options.writable);
        let none = |what: &str| Error::invalid(what).named("not-a-repository");
        let (root, db) = match &options.store {
            None => {
                let root = paths::existing_repo(cwd)?.ok_or_else(|| {
                    none("this folder is in no repository of rdv")
                        .next("start one here", "rdv init")
                })?;
                let db = root.join(".rdv");
                (root, db)
            }
            Some(store) => {
                if !store.join("FORMAT").is_file() {
                    return Err(none(
                        "the folder for the history holds no repository of rdv",
                    ));
                }
                separate(&cwd.canonicalize()?, &store.canonicalize()?)?;
                (std::path::absolute(cwd)?, std::path::absolute(store)?)
            }
        };
        for name in DIRS.into_iter().chain(["lock", "FORMAT", "HEAD"]) {
            let m = fs::symlink_metadata(db.join(name)).map_err(|e| bad(format!("{name}: {e}")))?;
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
        if !writable && db.join("transactions/active").try_exists()? {
            lock.unlock()?;
            acquire(&lock, true, options.wait)?
        }
        let (profile, compact) = Profile::from_header(&read_small(&db.join("FORMAT"))?)?;
        // Compact packs may hold dense chunks from the first commit.
        let dense = compact;
        limits.apply(dense);
        let state_id = parse(
            std::str::from_utf8(&read_small(&db.join("HEAD"))?).map_err(|_| bad("invalid HEAD"))?,
        )?;
        let state = State::decode(&get(&db.join("states"), b'S', state_id)?)?;
        let mut repo = Self {
            root,
            db,
            apart: options.store.is_some(),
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
        };
        match repo.recover() {
            // Published history does not depend on the unresolved working files.
            Err(e) if !writable && e.kind() == crate::ErrorKind::Conflict => repo.warning = Some(e),
            other => repo.recovery = other?,
        }
        Ok(repo)
    }
    pub fn set_device(&mut self, device: Device) {
        self.device = device;
    }
    /// Change the limits for the operations that follow.
    pub fn set_limits(&mut self, limits: Limits) -> Result<()> {
        self.limits = limits.check()?;
        self.limits.apply(self.dense);
        Ok(())
    }
    pub(crate) fn shares(&self) -> Shares {
        self.limits.reading()
    }
    /// Limit the delta chains that later commits create. Only storage experiments need
    /// this: every reader accepts chains up to the format's own limit of two.
    #[doc(hidden)]
    pub fn set_delta_depth(&mut self, depth: u8) {
        self.delta_depth = depth.min(crate::codec::MAX_DEPTH)
    }
    /// Describes an interrupted checkout that a reader had to leave unresolved.
    pub fn warning(&self) -> Option<&Error> {
        self.warning.as_ref()
    }
    /// How a checkout that was interrupted ended when the repository was opened.
    pub fn recovery(&self) -> Recovery {
        self.recovery
    }
    pub(crate) fn mutation(&self) -> Result<()> {
        if self.db.join("transactions/active").try_exists()? {
            Err(Error::conflict(
                "reopen the repository to recover the pending checkout",
            ))
        } else if self.writable {
            Ok(())
        } else {
            Err(Error::invalid("operation needs a writer lock"))
        }
    }
    pub fn path(&self, cwd: &Path, input: &str) -> Result<String> {
        paths::relative(&self.root, cwd, input)
    }
    pub(crate) fn stage_state(&self, state: &mut State) -> Result<Id> {
        self.mutation()?;
        state.generation = self
            .state
            .generation
            .checked_add(1)
            .ok_or_else(|| bad("generation overflow"))?;
        put(&self.db.join("states"), b'S', &state.encode()?)
    }
    pub(crate) fn switch(&mut self, key: Id, state: State) -> Result<()> {
        stop("before-head");
        let head = self.db.join("HEAD");
        let next = hex(&key);
        if let Err(error) = publish(&head, next.as_bytes()) {
            if read_small(&head).is_ok_and(|bytes| bytes == next.as_bytes()) {
                self.state = state;
                self.state_id = key;
                return Err(Error::unsupported(format!(
                    "state {next} was published but sync failed: {error}. Durability is uncertain."
                )));
            }
            return Err(error);
        }
        let previous = std::mem::replace(&mut self.state_id, key);
        self.state = state;
        stop("after-head");
        self.prune_states(previous);
        Ok(())
    }
    // HEAD is durable here. Keep one superseded generation and drop older ones. The
    // publication already succeeded, so leave any failure for gc to collect.
    fn prune_states(&self, previous: Id) {
        let keep = [hex(&self.state_id), hex(&previous)];
        let Ok(entries) = std::fs::read_dir(self.db.join("states")) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if parse(&name).is_ok()
                && !keep.iter().any(|k| *k == name)
                && entry.file_type().is_ok_and(|t| t.is_file())
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    /// The files that are meant by these names, in which a folder stands for all files in
    /// it, and how many links and repositories in folders were left out.
    pub fn find(&self, cwd: &Path, inputs: &[String]) -> Result<(Vec<String>, u64)> {
        let mut found = BTreeSet::new();
        let mut skipped = 0;
        for input in inputs {
            let full = cwd.join(input);
            let folder = fs::symlink_metadata(&full).is_ok_and(|m| m.is_dir() && !paths::link(&m));
            if !folder {
                found.insert(self.path(cwd, input)?);
                continue;
            }
            // The same rules as for a file, whose name does not matter here.
            let start = self.path(cwd, &format!("{input}/x"))?;
            let mut folders = vec![start[..start.len() - 1].to_string()];
            while let Some(folder) = folders.pop() {
                for item in fs::read_dir(self.root.join(&folder))? {
                    let item = item?;
                    let name = item.file_name();
                    let own = name.eq_ignore_ascii_case(".rdv");
                    if own || name.eq_ignore_ascii_case(".git") {
                        continue;
                    }
                    let meta = item.metadata()?;
                    let name = name.to_str().ok_or_else(|| {
                        Error::invalid(format!("a name in {folder} is not UTF-8"))
                            .named("unsupported-path")
                    })?;
                    let path = format!("{folder}{name}");
                    let other = meta.is_dir() && item.path().join(".rdv").try_exists()?;
                    if paths::link(&meta) || other || !(meta.is_dir() || meta.is_file()) {
                        skipped += 1
                    } else if meta.is_dir() {
                        folders.push(path + "/")
                    } else {
                        paths::key(&path).map_err(|e| e.about(path.clone()))?;
                        found.insert(path);
                    }
                }
            }
        }
        Ok((found.into_iter().collect(), skipped))
    }
    pub fn track(&mut self, paths: &[String], add: bool) -> Result<Tracked> {
        self.mutation()?;
        let mut state = self.state.clone();
        let mut done = Tracked::default();
        for p in paths {
            crate::paths::key(p)?;
            if !add {
                if state.tracked.remove(p).is_none() {
                    return Err(Error::invalid(format!("{p} is not tracked"))
                        .named("unknown-path")
                        .about(p.clone())
                        .next("list the files", "rdv status --json"));
                }
                done.changed.push(p.clone());
                continue;
            }
            if crate::paths::inspect(&self.root, p)?.is_none() {
                return Err(scan::missing(p));
            }
            if state.tracked.contains_key(p) {
                done.already += 1;
                continue;
            }
            state.tracked.insert(p.clone(), None);
            done.changed.push(p.clone())
        }
        crate::paths::names(state.tracked.keys())?;
        if state.tracked != self.state.tracked {
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?;
        }
        Ok(done)
    }
    pub(crate) fn commit_obj(&self, key: Id) -> Result<Commit> {
        Commit::load(&self.db.join("commits"), key)
    }
    pub(crate) fn tree(&self, key: Option<Id>) -> Result<Tree> {
        match key {
            None => Ok(Tree::new()),
            Some(i) => load_tree(&self.db.join("manifests"), self.commit_obj(i)?.tree),
        }
    }
    pub(crate) fn manifest(&self, key: Id) -> Result<Manifest> {
        let mut chunks = Vec::new();
        let size = pages::visit(
            &self.db.join("manifests"),
            self.profile,
            key,
            None,
            |_| {},
            |i, n| {
                chunks.push((i, n));
                Ok(())
            },
        )?;
        Ok(Manifest { size, chunks })
    }
    pub(crate) fn store(&self) -> Result<Store> {
        Ok(Store::load(
            &self.db.join("packs"),
            &self.state.packs,
            self.profile,
            self.compact,
        )?
        .with_dense(self.dense)
        .limited(self.limits))
    }
    pub(crate) fn resolve(&self, rev: &str) -> Result<Id> {
        let first = |n: u64| {
            if n == 0 {
                "HEAD".into()
            } else {
                format!("HEAD~{n}")
            }
        };
        let wrong = |why: String| {
            Error::invalid(why)
                .named("unknown-revision")
                .next("list the commits", "rdv log")
        };
        let Some(mut tip) = self.state.tip else {
            return Err(Error::invalid("there are no commits yet").named("unknown-revision"));
        };
        if rev == "HEAD" || rev.starts_with("HEAD~") {
            let depth = match rev.strip_prefix("HEAD~") {
                None => 0,
                Some(depth) => depth
                    .parse::<u64>()
                    .map_err(|_| wrong(format!("{rev}: expected a number after HEAD~")))?,
            };
            for n in 0..depth {
                tip = self.commit_obj(tip)?.parent.ok_or_else(|| {
                    wrong(format!(
                        "{rev} does not exist. The first commit is {}",
                        first(n)
                    ))
                })?
            }
            return Ok(tip);
        }
        if !(8..=64).contains(&rev.len()) || !rev.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(wrong(format!(
                "{rev} is no revision. Expected HEAD, HEAD~N or at least 8 digits of a commit ID"
            )));
        }
        let prefix = rev.to_ascii_lowercase();
        let mut found = None;
        let mut next = Some(tip);
        while let Some(i) = next {
            if hex(&i).starts_with(&prefix) {
                if found.is_some() {
                    return Err(wrong(format!("more than one commit starts with {rev}")));
                }
                found = Some(i)
            }
            next = self.commit_obj(i)?.parent;
        }
        found.ok_or_else(|| wrong(format!("no commit starts with {rev}")))
    }
    pub(crate) fn new_commit(&self, tree: Id, message: &str) -> Result<Id> {
        Commit {
            parent: self.state.tip,
            tree,
            time: now()?,
            message: message.to_string(),
        }
        .save(&self.db.join("commits"))
    }
    pub fn commit(&mut self, message: &str) -> Result<Committed> {
        self.commit_with_limits(message, self.limits.threads, self.limits.memory_mib)
    }
    pub fn commit_with_limits(
        &mut self,
        message: &str,
        threads: usize,
        memory_mib: usize,
    ) -> Result<Committed> {
        self.commit_with_progress(message, threads, memory_mib, |_| {
            std::ops::ControlFlow::Continue(())
        })
    }
    /// Return Break from the callback to cancel before publication. Any sealed,
    /// unpublished records remain eligible for garbage collection.
    pub fn commit_with_progress(
        &mut self,
        message: &str,
        threads: usize,
        memory_mib: usize,
        progress: impl FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Committed> {
        let usual = self.limits;
        self.set_limits(Limits {
            threads,
            memory_mib,
            ..usual
        })?;
        let result = self.commit_files(message, &[], progress);
        self.set_limits(usual)?;
        result
    }
    /// Commit only these files, or all tracked files if none is named. The others stay as
    /// they were in the last commit and are not read.
    pub fn commit_files(
        &mut self,
        message: &str,
        files: &[String],
        mut progress: impl FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Committed> {
        self.commit_now(message, files, &mut progress)
            .map_err(|e| match e.path.clone() {
                Some(p) if e.name == "file-not-found" => {
                    let word = crate::word(&p);
                    let known = self.tree(self.state.tip).is_ok_and(|t| t.contains_key(&p));
                    let e = e.next("leave it out", format!("rdv rm --cached -- {word}"));
                    match known {
                        true => e.next(
                            "put it back",
                            format!("rdv checkout --force HEAD -- {word}"),
                        ),
                        false => e,
                    }
                }
                _ => e,
            })
    }
    fn commit_now(
        &mut self,
        message: &str,
        files: &[String],
        progress: &mut dyn FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Committed> {
        self.mutation()?;
        let previous = self.tree(self.state.tip)?;
        let mut names: Vec<String> = self.state.tracked.keys().cloned().collect();
        let mut tree = Tree::new();
        if !files.is_empty() {
            let chosen: BTreeSet<&String> = files.iter().collect();
            let known = |p| previous.contains_key(p) || self.state.tracked.contains_key(p);
            if let Some(p) = chosen.iter().find(|p| !known(**p)) {
                let e = Error::invalid(format!("{p} is not tracked"))
                    .named("unknown-path")
                    .about(p.to_string());
                return Err(match paths::inspect(&self.root, p)? {
                    Some(_) => e.next("track it", format!("rdv add -- {}", crate::word(p))),
                    None => e.next("list the files", "rdv status --json"),
                });
            }
            names.retain(|p| chosen.contains(p));
            tree = previous.clone();
            tree.retain(|p, _| !chosen.contains(p));
            // A file may be where another one was that is not part of this commit.
            paths::names(tree.keys().chain(&names))?
        }
        let gpu = crate::device::Gpu::open(self.device)?;
        let history = self.store()?;
        let mut view = history.share();
        let packs = self.db.join("packs");
        let tmp = self.db.join("tmp");
        // Work on dense chunks waits for one of a few places, so the buffers of all other
        // workers can stay as many as without such chunks.
        self.limits.apply(false);
        let shares = self.limits.writing(&packs).aside(history.bench_cost());
        let workers = shares.workers;
        let mut writer = Writer::new(&packs, &tmp, &mut view, shares.both(), shares.into());
        let mut stamps = Vec::new();
        let mut state = self.state.clone();
        let mut total = 0u64;
        let manifests = self.db.join("manifests");
        let records = Records::new(&manifests);
        let base_of = |p: &String| previous.get(p).copied().filter(|_| self.compact);
        let encode =
            |key: Id, base: Option<Id>, place: Place<'_>, bytes: &[u8], tables: Known<'_>| {
                history.encode(&key, bytes, base, place, tables, self.delta_depth)
            };
        let mut rest = &names[..];
        while !rest.is_empty() {
            // Group neighbouring small files so that workers can share them. A large file
            // forms its own group and spreads its chunks over the workers instead.
            let mut held = 0;
            let mut small = |p: &&String| {
                let len = fs::symlink_metadata(self.root.join(p)).map_or(u64::MAX, |m| m.len());
                held += crate::buffer::footprint(len.min(scan::SMALL) as usize);
                // Each file waits with its chunks and their compressed forms.
                len < scan::SMALL && held <= shares.room / 3
            };
            let count = if workers == 1 {
                1
            } else {
                rest.iter().take(512).take_while(&mut small).count().max(1)
            };
            let (group, tail) = rest.split_at(count);
            rest = tail;
            let mut ready = if count > 1 {
                crate::parallel::map(workers, group, |p| -> Result<SmallFile> {
                    let mut parts = Vec::new();
                    let (size, stamp) = scan::scan_with(
                        &self.root,
                        p,
                        self.profile,
                        (1, 0),
                        None,
                        None,
                        |_| Ok(None),
                        |base, _| base,
                        |_, _, _, _| Ok(()),
                        |key, (), bytes| {
                            parts.push((key, bytes));
                            Ok(None)
                        },
                    )?;
                    // The ID alone shows that nothing changed. This spares reading the
                    // old records, which costs more than hashing a small file.
                    let mut unchanged = previous.get(p).copied();
                    if unchanged.is_some() {
                        let mut builder = Builder::new(self.profile, None);
                        for (key, bytes) in &parts {
                            builder.push(*key, bytes.len() as u32)?;
                        }
                        let id = builder.finish()?;
                        unchanged = unchanged.filter(|old| *old == id);
                    }
                    let mut bases = match unchanged {
                        Some(_) => None,
                        None => Some(Bases::new(&manifests, self.profile, base_of(p))?),
                    };
                    let mut offset = 0;
                    let chunks = parts
                        .into_iter()
                        .map(|(key, bytes)| {
                            let encoded = match &mut bases {
                                Some(bases) => {
                                    let place = Place {
                                        offset,
                                        old: None,
                                        near: None,
                                    };
                                    let base = bases.next(bytes.len())?;
                                    encode(key, base, place, &bytes, &Tables::default)?
                                }
                                None => Encoded::known(),
                            };
                            offset += bytes.len() as u64;
                            Ok((key, bytes, encoded))
                        })
                        .collect::<Result<_>>()?;
                    Ok(SmallFile {
                        chunks,
                        unchanged,
                        size,
                        stamp,
                    })
                })
            } else {
                Vec::new()
            }
            .into_iter();
            for p in group {
                let small = ready.next().transpose()?;
                let unchanged = small.as_ref().and_then(|file| file.unchanged);
                let mut builder = Builder::new(self.profile, Some(&records));
                let mut offset = 0u64;
                let (budget, guesses) = (BaseBudget::default(), Guesses::default());
                let mut accept = |key: Id, encoded: Encoded, bytes: Buffer| {
                    budget.record(encoded.delta);
                    guesses.record(encoded.guess);
                    let place = encoded.place;
                    let len = bytes.len();
                    writer.add(key, bytes, encoded)?;
                    if unchanged.is_none() {
                        builder.push(key, len as u32)?;
                    }
                    offset = offset
                        .checked_add(len as u64)
                        .ok_or_else(|| bad("file length overflow"))?;
                    let logical_bytes = total
                        .checked_add(offset)
                        .ok_or_else(|| bad("tracked byte count overflow"))?;
                    if progress(CommitProgress {
                        path: p,
                        file_bytes: offset,
                        logical_bytes,
                        new_payload_bytes: writer.payload,
                    })
                    .is_break()
                    {
                        return Err(crate::watch::cancelled());
                    }
                    Ok(place)
                };
                let (size, stamp) = if let Some(file) = small {
                    for (key, bytes, encoded) in file.chunks {
                        accept(key, encoded, bytes)?;
                    }
                    (file.size, file.stamp)
                } else {
                    let mut bases = Bases::new(&manifests, self.profile, base_of(p))?;
                    let old = base_of(p).filter(|_| self.dense);
                    // Most commits find most files as they were, and then nobody asks.
                    let versions = OnceLock::new();
                    let versions = || {
                        versions.get_or_init(|| {
                            Versions::new(&self.root.join(p), &history, &manifests, old)
                                .unwrap_or_default()
                        })
                    };
                    let pace = || versions().pace;
                    let tables = || Tables {
                        new: versions().new.as_ref(),
                        old: versions().old.as_ref(),
                    };
                    scan::scan_with(
                        &self.root,
                        p,
                        self.profile,
                        shares.both(),
                        gpu.as_ref(),
                        previous.get(p).map(|&file| scan::Earlier {
                            manifests: &manifests,
                            file,
                            pace: Some(&pace),
                        }),
                        |len| bases.next(len),
                        |base, near| {
                            let base = base.filter(|_| self.compact);
                            if near {
                                guesses.filter(base)
                            } else {
                                budget.filter(base)
                            }
                        },
                        |key, base, place, bytes| encode(key, base, place, bytes, &tables),
                        accept,
                    )?
                };
                total = total
                    .checked_add(size)
                    .ok_or_else(|| Error::unsupported("tracked byte count overflow"))?;
                let id = match unchanged {
                    Some(id) => id,
                    None => builder.finish()?,
                };
                tree.insert(p.clone(), id);
                state.tracked.insert(p.clone(), stamp.hint());
                stamps.push((p, stamp));
            }
        }
        // The file lists and the packs do not refer to each other's files, so both can
        // reach the disk together. Only the final HEAD replacement publishes them.
        let lists = || records.flush().and_then(|()| save_tree(&manifests, &tree));
        let (tree_id, sealed) = if writer.seals_alongside() {
            std::thread::scope(|scope| {
                let sealing = scope.spawn(|| writer.seal());
                let tree_id = lists();
                let sealed = sealing.join();
                (
                    tree_id,
                    sealed.unwrap_or_else(|e| std::panic::resume_unwind(e)),
                )
            })
        } else {
            (Ok(lists()?), writer.seal())
        };
        sealed?;
        let tree_id = tree_id?;
        let payload = writer.payload;
        let base_bytes = writer.base_bytes;
        let (reused, pending) = (writer.reused_history, writer.reused_pending);
        state.packs.extend_from_slice(&writer.packs);
        drop(writer);
        crate::parallel::map(workers, &stamps, |(p, stamp)| {
            if scan::stamp(&self.root, p)?.as_ref() == Some(stamp) {
                return Ok(());
            }
            Err(scan::changed(p))
        })
        .into_iter()
        .collect::<Result<()>>()?;
        if let Some(tip) = state.tip
            && self.commit_obj(tip)?.tree == tree_id
        {
            // A checkout leaves no status hints. This scan just verified fresh ones.
            if state.tracked != self.state.tracked {
                let key = self.stage_state(&mut state)?;
                self.switch(key, state)?;
            }
            return Ok(Committed {
                id: hex(&tip),
                new: false,
                added: 0,
                modified: 0,
                removed: 0,
                tracked_bytes: total,
                stored_bytes: 0,
                reused_bytes: total,
                repeated_bytes: 0,
                base_bytes,
            });
        }
        let tip = self.new_commit(tree_id, message)?;
        state.tip = Some(tip);
        let key = self.stage_state(&mut state)?;
        self.switch(key, state)?;
        let (added, modified, removed) = count(&previous, &tree);
        Ok(Committed {
            id: hex(&tip),
            new: true,
            added,
            modified,
            removed,
            tracked_bytes: total,
            stored_bytes: payload,
            reused_bytes: reused,
            repeated_bytes: pending,
            base_bytes,
        })
    }
    /// The newest commits, at most `limit` of them. If there are paths, only commits that
    /// changed one of them count.
    pub fn log(&self, limit: Option<u64>, paths: &[String]) -> Result<Log> {
        let limit = limit.unwrap_or(u64::MAX);
        let mut log = Log {
            commits: Vec::new(),
            all: 0,
            paths: paths.to_vec(),
        };
        let mut unseen: BTreeSet<&String> = paths.iter().collect();
        let mut tip = self.state.tip;
        let mut tree = None;
        while let Some(i) = tip {
            let c = self.commit_obj(i)?;
            tip = c.parent;
            // Without paths, the rest is only counted.
            if paths.is_empty() && log.all >= limit {
                log.all += 1;
                continue;
            }
            let new = match tree.take() {
                Some(tree) => tree,
                None => self.tree(Some(i))?,
            };
            let old = self.tree(c.parent)?;
            unseen.retain(|p| !new.contains_key(*p));
            if paths.is_empty() || paths.iter().any(|p| old.get(p) != new.get(p)) {
                log.all += 1;
                if log.all <= limit {
                    let (added, modified, removed) = count(&old, &new);
                    log.commits.push(Logged {
                        id: hex(&i),
                        parent: c.parent.map(|p| hex(&p)),
                        time: utc(c.time),
                        added,
                        modified,
                        removed,
                        message: c.message,
                    })
                }
            }
            tree = Some(old)
        }
        match unseen.first() {
            Some(p) => Err(Error::invalid(format!("no commit has a file {p}"))
                .named("unknown-path")
                .about(p.to_string())),
            None => Ok(log),
        }
    }
    /// The state of every file that is tracked or was committed last. A file with the size
    /// and the time that it had then counts as unchanged. With `exact`, it is read as well.
    pub fn status(&self, exact: bool) -> Result<Status> {
        let head = self.tree(self.state.tip)?;
        let paths: Vec<_> = head
            .keys()
            .chain(self.state.tracked.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let describe = |p: &&String| -> Result<Option<FileState>> {
            let p = *p;
            let Some(hint) = self.state.tracked.get(p) else {
                return Ok(Some(FileState::Removed));
            };
            let Some(stamp) = scan::stamp(&self.root, p)? else {
                return Ok(Some(FileState::Missing));
            };
            let Some(committed) = head.get(p) else {
                return Ok(Some(FileState::Added));
            };
            let now = stamp.hint();
            if !exact && hint.is_some() && now == *hint {
                return Ok(Some(FileState::Unchanged));
            }
            // Another size is another content, and nothing has to be read to know it.
            let size = self.file_size(*committed)?;
            Ok(now
                .is_some_and(|now| now.0 != size)
                .then_some(FileState::Modified))
        };
        // Asking for a file's times takes little work, and more threads only compete.
        let known = crate::parallel::map(self.limits.threads.min(4), &paths, describe);
        let known = known.into_iter().collect::<Result<Vec<_>>>()?;
        let scans: Vec<_> = paths
            .iter()
            .zip(&known)
            .filter(|(_, known)| known.is_none())
            .map(|(p, _)| (p.as_str(), head.get(*p).copied()))
            .collect();
        let mut found = self.working_ids(&scans).into_iter().zip(&scans);
        let mut files = Vec::with_capacity(paths.len());
        for (p, known) in paths.iter().zip(known) {
            let state = match known {
                Some(state) => state,
                None => {
                    let (id, (_, committed)) = found.next().ok_or_else(|| bad("lost a file"))?;
                    match id? {
                        None => FileState::Missing,
                        id if id == *committed => FileState::Unchanged,
                        _ => FileState::Modified,
                    }
                }
            };
            files.push((p.to_string(), state))
        }
        Ok(Status { files })
    }
    /// Hash a working file. Its committed version only speeds up finding the same chunks.
    pub(crate) fn working_id(&self, p: &str, earlier: Option<Id>) -> Result<Option<Id>> {
        self.working_id_with(self.shares().both(), p, earlier)
    }
    fn working_id_with(
        &self,
        threads: (usize, usize),
        p: &str,
        earlier: Option<Id>,
    ) -> Result<Option<Id>> {
        if paths::inspect(&self.root, p)?.is_none() {
            return Ok(None);
        }
        let mut builder = Builder::new(self.profile, None);
        let manifests = self.db.join("manifests");
        let earlier = earlier.map(|file| scan::Earlier {
            manifests: &manifests,
            file,
            pace: None,
        });
        scan::scan(&self.root, p, self.profile, threads, earlier, |i, b| {
            builder.push(i, b.len() as u32)
        })?;
        Ok(Some(builder.finish()?))
    }
    /// Hash the small ones of several working files, one file per thread. The others are
    /// left out, because each of them can use all threads.
    pub(crate) fn small_ids(
        &self,
        files: &[(&str, Option<Id>)],
    ) -> Vec<Option<Result<Option<Id>>>> {
        crate::parallel::map(self.shares().workers, files, |&(p, earlier)| {
            let small =
                fs::symlink_metadata(self.root.join(p)).is_ok_and(|m| m.len() < scan::SMALL);
            small.then(|| self.working_id_with((1, 0), p, earlier))
        })
    }
    /// Hash working files, small ones together and large ones each on all threads.
    pub(crate) fn working_ids(&self, files: &[(&str, Option<Id>)]) -> Vec<Result<Option<Id>>> {
        self.small_ids(files)
            .into_iter()
            .zip(files)
            .map(|(found, &(p, earlier))| found.unwrap_or_else(|| self.working_id(p, earlier)))
            .collect()
    }
    pub(crate) fn restore(
        &self,
        store: &Store,
        key: Id,
        limits: (usize, usize),
        loaded: Option<&pages::Loaded>,
        mut out: impl Write,
    ) -> Result<()> {
        crate::parallel::ordered(
            limits,
            |&(_, n)| store.cost(n as usize),
            |(i, n)| store.read(i, n),
            |bytes| {
                out.write_all(&bytes)?;
                io_fault("restore-write")
            },
            |push| {
                let manifests = self.db.join("manifests");
                let chunk = |i, n| push((i, n));
                pages::visit(&manifests, self.profile, key, loaded, |_| {}, chunk).map(drop)
            },
        )
    }
    /// Stream validated chunks of a historical file to the caller's writer.
    /// A failing writer may already have received a prefix of the file.
    pub fn write_revision_file(&self, rev: &str, path: &str, out: impl Write) -> Result<()> {
        paths::key(path)?;
        let tree = self.tree(Some(self.resolve(rev)?))?;
        let key = tree.get(path).ok_or_else(|| self.no_file(rev, path))?;
        self.restore(&self.store()?, *key, self.shares().both(), None, out)
    }
    /// Read and check every stored byte.
    pub fn verify(&self) -> Result<Verified> {
        let store = self.store()?;
        Ok(self.verify_store(&store)?.0)
    }
    /// Find every version of a file that cannot be restored, after `verify` failed.
    pub fn damage(&self) -> Result<Damage> {
        let store = self.store()?;
        let manifests = self.db.join("manifests");
        let mut damage = Damage::default();
        let mut files: BTreeMap<Id, bool> = BTreeMap::new();
        let mut chunks: BTreeMap<Id, bool> = BTreeMap::new();
        let mut known = BTreeSet::new();
        let mut tip = self.state.tip;
        while let Some(id) = tip {
            let Ok(commit) = self.commit_obj(id) else {
                damage.history = Some(hex(&id));
                break;
            };
            tip = commit.parent;
            let Ok(tree) = load_tree(&manifests, commit.tree) else {
                damage.commits.push(hex(&id));
                continue;
            };
            for (path, file) in tree {
                let sound = match files.get(&file) {
                    Some(sound) => *sound,
                    None => {
                        let sound = self.sound(&store, file, &mut chunks)?;
                        files.insert(file, sound);
                        sound
                    }
                };
                if !sound && known.insert((path.clone(), file)) {
                    damage.files.push(Damaged {
                        path,
                        commit: hex(&id),
                    })
                }
            }
        }
        Ok(damage)
    }
    /// Whether all chunks of a file can be read. `known` are those that were tried.
    fn sound(&self, store: &Store, file: Id, known: &mut BTreeMap<Id, bool>) -> Result<bool> {
        let Ok(manifest) = self.manifest(file) else {
            return Ok(false);
        };
        let new: BTreeMap<Id, u32> = manifest
            .chunks
            .iter()
            .filter(|(id, _)| !known.contains_key(id))
            .copied()
            .collect();
        crate::parallel::ordered(
            self.shares().both(),
            |&(_, n)| store.cost(n as usize),
            |(id, n)| match store.verify_chunk(id, n) {
                Err(e) if e.kind() == crate::ErrorKind::Cancelled => Err(e),
                read => Ok((id, read.is_ok())),
            },
            |(id, sound)| {
                known.insert(id, sound);
                Ok(())
            },
            |push| new.into_iter().try_for_each(push),
        )?;
        Ok(manifest.chunks.iter().all(|(id, _)| known[id]))
    }
    pub(crate) fn verify_store(&self, store: &Store) -> Result<(Verified, crate::pack::Marks)> {
        store.verify_physical()?;
        let mut tip = self.state.tip;
        let mut commits = 0;
        let mut files = BTreeSet::new();
        let shares = self.shares();
        let marks = std::cell::RefCell::new(store.verification_map());
        while let Some(i) = tip {
            let c = self.commit_obj(i)?;
            let manifests = self.db.join("manifests");
            let new: Vec<_> = load_tree(&manifests, c.tree)?
                .into_values()
                .filter(|f| files.insert(*f))
                .collect();
            for group in new.chunks(pages::AHEAD) {
                let loaded = pages::ahead(&manifests, self.profile, group, self.limits.ahead());
                crate::parallel::ordered(
                    shares.both(),
                    |&(_, n)| store.cost(n as usize),
                    |(b, n)| store.verify_chunk(b, n),
                    |seen| {
                        for (segment, position) in seen {
                            marks.borrow_mut()[segment][(position / 64) as usize] |=
                                1u64 << (position % 64);
                        }
                        Ok(())
                    },
                    |push| {
                        let mut check = |b, n| {
                            if store.unverified(b, n, &marks.borrow())? {
                                push((b, n))?;
                            }
                            Ok(())
                        };
                        for &f in group {
                            let loaded = Some(&loaded);
                            pages::visit(&manifests, self.profile, f, loaded, |_| {}, &mut check)?;
                        }
                        Ok(())
                    },
                )?;
            }
            commits += 1;
            tip = c.parent;
        }
        let marks = marks.into_inner();
        let chunks: u64 = marks
            .iter()
            .flatten()
            .map(|w| u64::from(w.count_ones()))
            .sum();
        Ok((
            Verified {
                commits,
                files: files.len() as u64,
                chunks,
            },
            marks,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guesses_back_off_and_come_back() {
        let guesses = Guesses::default();
        let base = Some([7; 32]);
        let mut tried = 0;
        for _ in 0..1000 {
            if guesses.filter(base).is_some() {
                tried += 1;
                guesses.record(Some(false))
            }
        }
        // Seven tries among the first 64 chunks, and then one in 32.
        assert!((34..40).contains(&tried), "{tried}");
        guesses.record(Some(true));
        for _ in 0..3 {
            assert!(guesses.filter(base).is_some());
            guesses.record(Some(false))
        }
        assert!(guesses.filter(base).is_none());
        assert!(guesses.filter(base).is_some());
        // A chunk without a guess takes no turn.
        guesses.record(Some(false));
        assert!(guesses.filter(None).is_none() && guesses.filter(base).is_none());
    }
    #[test]
    fn chunks_read_near_others_are_the_same() {
        let root = std::env::temp_dir().join(format!("rdv-near-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Repo::init(&root).unwrap();
        let mut repo = Repo::open(&root, true).unwrap();
        // A column is added, and later rows go, so chunks build on several older ones.
        let row = |n: u64, wide: bool| {
            let x = n.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let more = if wide {
                format!(",{}", x >> 50)
            } else {
                String::new()
            };
            format!("{n},{:016x},{}{more}\n", x ^ x >> 29, x >> 40)
        };
        let all = 0..60_000u64;
        let versions: [String; 3] = [
            all.clone().map(|n| row(n, false)).collect(),
            all.clone().map(|n| row(n, true)).collect(),
            all.filter(|n| n % 5000 > 9).map(|n| row(n, true)).collect(),
        ];
        let mut files = Vec::new();
        for text in &versions {
            fs::write(root.join("t.csv"), text).unwrap();
            repo.track(&["t.csv".into()], true).unwrap();
            repo.commit("next").unwrap();
            let tree = repo.tree(repo.state.tip).unwrap();
            files.push(repo.manifest(tree["t.csv"]).unwrap());
        }
        let store = repo.store().unwrap();
        let (mut recent, mut none) = (store.recent(), crate::pack::Recent::default());
        for pair in files.windows(2) {
            let longest = pair[0].chunks.len().max(pair[1].chunks.len());
            for n in 0..longest {
                for &(key, len) in pair.iter().filter_map(|file| file.chunks.get(n)) {
                    let bytes = store.read(key, len).unwrap();
                    assert!(id(b'B', &bytes) == key);
                    for recent in [&mut recent, &mut none] {
                        assert!(store.read_near(key, len, recent).unwrap()[..] == bytes[..]);
                        assert!(recent.fits());
                        // A wrong length is found out, however recent the chunk is.
                        assert!(store.read_near(key, len + 1, recent).is_err());
                    }
                }
            }
        }
        assert!(recent.count() > 1 && none.count() == 0);
        drop(repo);
        fs::remove_dir_all(root).unwrap();
    }
}
