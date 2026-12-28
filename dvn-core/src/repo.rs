use crate::{
    Committed, Damage, Damaged, Error, FileState, Limits, Log, Logged, Recovery, Result, Status,
    Tracked, Verified, bad,
    buffer::Buffer,
    checkout::Plan,
    format::*,
    history::{History, Trees},
    identity::DataIds,
    limits::Shares,
    lock::{self, Current, Lock, Version},
    map::{self, Chunks, Look, Map, Near, Old},
    model::*,
    pack::{Check, Encoded, Store, Tables, Writer},
    pages::{self, Builder, Level, Profile},
    paths, scan,
    seen::Seen,
    table::{Samples, Shape, layout::Layout},
};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, TryLockError},
    io::Write,
    path::{Path, PathBuf},
    rc::Rc,
    sync::OnceLock,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Gives the notes of a commit when it is made.
pub type Notes = Box<dyn FnOnce() -> BTreeMap<String, String> + Send>;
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
    pub(crate) writable: bool,
    warning: Option<Error>,
    recovery: Recovery,
    delta_depth: u8,
    device: Device,
    pub(crate) limits: Limits,
    /// `dvn.lock` in the root.
    pub(crate) current: Current,
    pub(crate) git: lock::History,
    /// Versions that got a name for as long as this is open.
    pub(crate) versions: BTreeMap<String, Lock>,
    /// What the commits made from now on say beside their message, by name, and who is
    /// still finding that out.
    pub(crate) notes: BTreeMap<String, String>,
    pub(crate) noting: std::sync::Mutex<Option<Notes>>,
    /// What FORMAT says that the repository may hold, and whether it says more since now.
    pub(crate) level: std::sync::Mutex<Level>,
    pub(crate) upgraded: std::sync::atomic::AtomicBool,
    pub(crate) branched: std::sync::atomic::AtomicBool,
    /// Contents that were taken out of the history on purpose.
    pub(crate) forgotten: BTreeSet<Id>,
    /// What moves `HEAD` next, as the reflog is to say it.
    pub(crate) doing: std::sync::Mutex<Option<String>>,
    /// The commit that the next commit replaces: it gets the parents of this one.
    pub(crate) amend: Option<Id>,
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
/// What both versions of a large file say about each other. All of this only helps to store
/// the new one well, so where that cannot be read while looking for places, it is as if it were not there. An old
/// chunk that is then built on has to be sound, as everywhere.
struct Versions<'a> {
    history: &'a Store,
    manifests: &'a Path,
    path: PathBuf,
    /// The old version, if chunks may build on it.
    file: Option<Id>,
    /// Whether a chunk may build on others of another length.
    dense: bool,
    threads: usize,
    // Most commits find most files as they were, and then nobody asks for any of these.
    chunks: OnceLock<Chunks>,
    layouts: OnceLock<(Option<Layout>, Option<Layout>)>,
    map: OnceLock<Option<Map>>,
}
impl<'a> Versions<'a> {
    fn new(
        (history, manifests): (&'a Store, &'a Path),
        path: PathBuf,
        file: Option<Id>,
        dense: bool,
        threads: usize,
    ) -> Self {
        Self {
            history,
            manifests,
            path,
            file,
            dense,
            threads,
            chunks: OnceLock::new(),
            layouts: OnceLock::new(),
            map: OnceLock::new(),
        }
    }
    fn tables(&self) -> Tables<'_> {
        let (new, old) = self.layouts.get_or_init(|| self.read().unwrap_or_default());
        Tables {
            new: new.as_ref(),
            old: old.as_ref(),
        }
    }
    /// The same for looking for places. Samples of columns are only in columns, so where one
    /// version is no table, as after a download that broke off, both are taken as bytes.
    fn both(&self) -> Tables<'_> {
        let tables = self.tables();
        match tables.new.is_some() && tables.old.is_some() {
            true => tables,
            false => Tables::default(),
        }
    }
    fn read(&self) -> Result<(Option<Layout>, Option<Layout>)> {
        let file = File::open(&self.path)?;
        let size = file.metadata()?.len();
        if size < scan::SMALL {
            return Ok((None, None));
        }
        let new = Layout::read(size, |bytes, at| read_at(&file, bytes, at));
        let old = match self.file.filter(|_| new.is_some()) {
            Some(old) => {
                let mut old = Stored::open(self.history, self.manifests, old)?;
                Layout::read(old.size, |bytes, at| old.read(bytes, at))
            }
            None => None,
        };
        Ok((new, old))
    }
    fn chunks(&self) -> &Chunks {
        self.chunks.get_or_init(|| {
            let mut start = 0;
            let profile = self.history.profile();
            // There can be millions, and a list that grows takes up to three times as much.
            let count = self.file.and_then(|file| {
                let old = pages::Cursor::open(self.manifests, profile, file);
                usize::try_from(old.ok()?.count()).ok()
            });
            let mut all = Vec::with_capacity(count.unwrap_or(0).min(1 << 24));
            if let Some(file) = self.file {
                let read = pages::visit(
                    self.manifests,
                    profile,
                    file,
                    None,
                    |_| {},
                    |id, len| {
                        all.push(Old { start, id, len });
                        start += u64::from(len);
                        Ok(())
                    },
                );
                if read.is_err() {
                    all.clear()
                }
            }
            Chunks(all)
        })
    }
    fn map(&self) -> Option<&Map> {
        let make = || {
            let file = File::open(&self.path).ok()?;
            let size = file.metadata().ok()?.len();
            let old = self.chunks();
            let tables = self.tables();
            let (start, ratio) = match (tables.new, tables.old) {
                (Some(new), Some(old)) => new.beside(old),
                _ => ((0, 0), self.lines(&file).unwrap_or((1, 1))),
            };
            Map::new(&Look {
                threads: self.threads,
                old,
                size,
                start,
                ratio,
                samples: &|starts, count| {
                    let mut samples = Samples::new();
                    for &at in starts {
                        let bytes = map::stretch(&file, at)?;
                        self.sample(&mut samples, count, at, &bytes)
                    }
                    Ok(samples.ready())
                },
                find: &|samples, old| self.history.find_in(old, samples, self.both().old),
            })
        };
        self.map.get_or_init(make).as_ref()
    }
    fn sample(&self, samples: &mut Samples, count: usize, at: u64, bytes: &[u8]) {
        let shape = Tables::shape(self.both().new, at, bytes).unwrap_or(Shape::Plain);
        samples.take(count, at, bytes, &shape, &shape.split(bytes))
    }
    /// How many old bytes hold a line for how many new ones. Lines have no fixed length,
    /// but their average hardly varies along a file. Both are taken from equally many
    /// bytes, so that equal files have equal averages.
    fn lines(&self, file: &File) -> Option<map::Ratio> {
        let mut old = Stored::open(self.history, self.manifests, self.file?).ok()?;
        let len = scan::SMALL.min(old.size) as usize;
        let (mut a, mut b) = (vec![0; len], vec![0; len]);
        read_at(file, &mut b, 0).ok()?;
        old.read(&mut a, 0).ok()?;
        crate::table::text::detect(&a).and(crate::table::text::detect(&b))?;
        let lines = |bytes: &[u8]| bytes.iter().filter(|b| **b == b'\n').count().max(1) as u64;
        Some((lines(&b), lines(&a)))
    }
    /// The old chunks that most likely hold the content of a new one. This depends on
    /// nothing but the two versions, or equal commits could store different bytes. Only a
    /// failure to read one of them while looking changes it.
    fn near(&self, offset: u64, bytes: &[u8]) -> Result<Option<Near>> {
        const SAMPLES: usize = 256;
        let len = bytes.len();
        let whole = |old: Old| Near::one(old.id, old.start);
        let same = self.chunks().starting(offset);
        if let Some(old) = same.filter(|old| old.len as usize == len) {
            return Ok(Some(whole(old)));
        }
        // This also learns the layouts, which must not happen at a bench.
        let map = if self.dense { self.map() } else { None };
        let span = map.and_then(|map| map.span(offset, len));
        let around = span.and_then(|(start, end)| {
            let middle = start + (end - start) / 2;
            self.chunks().holding(u64::try_from(middle).ok()?)
        });
        let (Some(span), Some(around)) = (span, around) else {
            return Ok(same.map(whole));
        };
        if let Some(gap) = map.and_then(|map| map.gap(offset, len)) {
            return Ok(self.chunks().around_gap(gap, len));
        }
        // The place is known to a part of a chunk. The one that is there tells the rest.
        let samples = self.history.at_bench(|| {
            let mut samples = Samples::new();
            self.sample(&mut samples, SAMPLES, offset, bytes);
            samples.ready()
        });
        let find = self.history.find_in(around, &samples, self.both().old);
        let span = Map::exact((offset, len), span, find?);
        Ok(self.chunks().between(span))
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
/// The ID of a working file and what it was like while it was read, if it is there.
pub(crate) type Found = Result<Option<(Id, scan::Stamp)>>;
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
pub(crate) fn now() -> Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|t| t.as_nanos().try_into().ok())
        .ok_or_else(|| Error::unsupported("clock outside supported range"))
}
pub(crate) fn utc(ns: i64) -> String {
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
/// What a run of the files is for.
#[derive(Clone, Copy)]
pub(crate) enum Take<'a> {
    /// A commit with this message.
    Commit(&'a str),
    /// Prepare the index in memory. The caller publishes it with the rest of the state.
    Stage(&'a [String]),
    /// As for an add, but the stash checks both versions of the files together.
    Stash(&'a [String]),
}
pub(crate) fn count(old: &Tree, new: &Tree) -> (u64, u64, u64) {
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
            doing: std::sync::Mutex::new(None),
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
    /// Whether this is a repository without working files.
    pub fn bare(&self) -> bool {
        self.state.settings.bare
    }
    /// What needs working files or an index is not done in a bare repository.
    pub(crate) fn worktree(&self) -> Result<()> {
        match self.bare() {
            false => Ok(()),
            true => Err(Error::invalid(
                "this repository is bare: it has no working files and no index",
            )
            .named("bare-repository")
            .next("work in a clone of it", "dvn clone PATH")),
        }
    }
    pub(crate) fn mutation(&self) -> Result<()> {
        if self.db.join("transactions/active").try_exists()? {
            Err(Error::conflict(
                "reopen the repository to recover the pending checkout",
            ))
        } else if self.db.join("transactions/refs").try_exists()? {
            Err(Error::conflict(
                "reopen the repository to recover the pending references",
            ))
        } else if self.writable {
            self.check_incoming_lock()
        } else {
            Err(Error::invalid("operation needs a writer lock"))
        }
    }
    pub fn path(&self, cwd: &Path, input: &str) -> Result<String> {
        paths::relative(&self.root, cwd, input)
    }
    pub(crate) fn stage_state(&self, state: &mut State) -> Result<Id> {
        self.check_tips(state)?;
        self.stage_stored(state)
    }
    /// Only add, a commit of working files and an incoming push can supply the
    /// missing bytes of a forgotten version. All other writers use stage_state.
    pub(crate) fn stage_stored(&self, state: &mut State) -> Result<Id> {
        self.mutation()?;
        self.check_refs(state)?;
        state.generation = self
            .state
            .generation
            .checked_add(1)
            .ok_or_else(|| bad("generation overflow"))?;
        // A merge is over once `HEAD` is at another commit.
        if state.tip != self.state.tip {
            state.merge = None
        }
        // A cherry-pick whose last commit is made or let go is over with it. A rebase has
        // its branch to move yet.
        let last = |sequence: &crate::model::Sequence| {
            sequence.rebase.is_none() && sequence.todo.is_empty()
        };
        if self.state.merge.is_some()
            && state.merge.is_none()
            && state.sequence.as_ref().is_some_and(last)
        {
            state.sequence = None
        }
        // What a rebase was told about the open commit goes with that commit.
        if state.merge.is_none()
            && let Some(sequence) = &mut state.sequence
        {
            sequence.now = crate::model::PICK
        }
        let tracked = &state.tracked;
        state.staged.retain(|p, _| tracked.contains_key(p));
        if !state.plain() {
            self.raise(Level::Names)?;
            if !state.unnamed() && self.state.unnamed() {
                let order = std::sync::atomic::Ordering::Relaxed;
                self.branched.store(true, order)
            }
        }
        put(&self.db.join("states"), b'S', &state.encode()?)
    }
    pub(crate) fn switch(&mut self, key: Id, state: State) -> Result<()> {
        self.switch_refs(key, state, None)
    }
    pub(crate) fn switch_refs(
        &mut self,
        key: Id,
        state: State,
        rename: Option<(&str, &str)>,
    ) -> Result<()> {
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
        let was = (self.state.tip, self.state.head.clone());
        let names = std::mem::replace(&mut self.state, state).refs;
        self.amend = None;
        stop("after-head");
        self.moved(was, &names, rename);
        self.lower();
        self.prune_states(previous);
        // The state is published, so a list of tags that could not be written waits for
        // the next one.
        let _ = self.note_tags();
        self.reconcile()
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
        self.find_with(cwd, inputs, false)
    }
    /// The same, and in a folder without the files that `.dvnignore` leaves out, unless
    /// they are tracked.
    pub(crate) fn find_with(
        &self,
        cwd: &Path,
        inputs: &[String],
        ignoring: bool,
    ) -> Result<(Vec<String>, u64)> {
        let mut ignores = crate::index::Ignores::new(&self.root);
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
                    let own = name.eq_ignore_ascii_case(".dvn");
                    if own || name.eq_ignore_ascii_case(".git") {
                        continue;
                    }
                    if folder.is_empty() && name.to_str().is_some_and(lock::is_lock) {
                        continue;
                    }
                    let meta = item.metadata()?;
                    let name = name.to_str().ok_or_else(|| {
                        Error::invalid(format!("a name in {folder} is not UTF-8"))
                            .named("unsupported-path")
                    })?;
                    let path = format!("{folder}{name}");
                    let top = |name| item.path().join(name).try_exists();
                    let other = meta.is_dir() && (top(".dvn")? || top(".git")?);
                    let left_out = ignoring
                        && !self.state.tracked.contains_key(&path)
                        && ignores.ignored(&path, meta.is_dir());
                    if paths::link(&meta) || other || !(meta.is_dir() || meta.is_file()) {
                        skipped += 1
                    } else if left_out {
                        continue;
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
        self.worktree()?;
        self.mutation()?;
        let mut state = self.state.clone();
        let mut done = Tracked::default();
        for p in paths {
            crate::paths::key(p)?;
            if !add {
                state.staged.remove(p);
                if state.tracked.remove(p).is_none() {
                    return Err(Error::invalid(format!("{p} is not tracked"))
                        .named("unknown-path")
                        .about(p.clone())
                        .next("list the files", "dvn status --json"));
                }
                done.changed.push(p.clone());
                continue;
            }
            if lock::is_lock(p) {
                return Err(lock::itself(p));
            }
            paths::outside_git(p)?;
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
        if !add {
            self.check_untrack(&done.changed)?;
        }
        if state.tracked != self.state.tracked {
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?;
        }
        Ok(done)
    }
    pub(crate) fn commit_obj(&self, key: Id) -> Result<Commit> {
        if let Some((commit, _)) = self.git.merges.get(&key) {
            return Ok(commit.clone());
        }
        Commit::load(&self.db.join("commits"), key)
    }
    pub(crate) fn tree(&self, key: Option<Id>) -> Result<Tree> {
        match key {
            None => Ok(Tree::new()),
            Some(i) => self.tree_of(i, self.commit_obj(i)?.tree),
        }
    }
    pub(crate) fn tree_of(&self, commit: Id, tree: Id) -> Result<Tree> {
        match self.git.merges.get(&commit) {
            Some((_, files)) => Ok(files.clone()),
            None => load_tree(&self.db.join("manifests"), tree),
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
        self.store_for(&self.state)
    }
    pub(crate) fn store_for(&self, state: &State) -> Result<Store> {
        Ok(Store::open(
            &self.db.join("packs"),
            &state.packs,
            self.profile,
            self.compact,
            self.limits,
        )?
        .with_dense(self.dense))
    }
    /// The commit that a branch names, of here or of a remote, by its short or full name.
    pub(crate) fn named(&self, name: &str) -> Option<Id> {
        let refs = &self.state.refs;
        let full = name.starts_with("refs/").then(|| refs.get(name)).flatten();
        let found = full
            .or_else(|| refs.get(&format!("{HEADS}{name}")))
            .or_else(|| refs.get(&format!("{REMOTES}{name}")));
        found.copied()
    }
    /// The commit that a revision names: `HEAD`, a branch, a tag, a branch of a remote,
    /// `data:` with a data ID, or the start of a commit ID. `~N` after it goes N commits
    /// back, and `^` one.
    pub(crate) fn resolve(&self, rev: &str) -> Result<Id> {
        self.resolve_with(rev, |id| self.commit_obj(id))
    }
    pub(crate) fn resolve_with(
        &self,
        rev: &str,
        mut read: impl FnMut(Id) -> Result<Commit>,
    ) -> Result<Id> {
        let wrong = |why: String| {
            Error::invalid(why)
                .named("unknown-revision")
                .next("list the commits", "dvn log")
        };
        // Git has already taken any ^ and ~ steps in git:REV. Only an
        // exact commit can supply its history, even if the files match.
        if rev.starts_with("git:")
            && let Some(id) = self.git.names.get(rev)
        {
            return id.ok_or_else(|| {
                Error::invalid(format!("the data history of {rev} is not here"))
                    .named("not-held")
                    .next("bring the history", "dvn fetch")
            });
        }
        if rev.starts_with("git:") || self.versions.contains_key(rev) {
            return Err(wrong(format!("{rev} names files and no commit of dvn")));
        }
        if self.state.tip.is_none() && self.state.refs.is_empty() {
            return Err(Error::invalid("there are no commits yet").named("unknown-revision"));
        }
        let crate::revision::Revision { name, steps } = crate::revision::Revision::parse(rev)?;
        let first = |n: u64| match n {
            0 => name.to_string(),
            n => format!("{name}~{n}"),
        };
        let counted = self.special_revision(name)?;
        let start = match (name, name.strip_prefix("data:")) {
            _ if counted.is_some() => counted,
            ("HEAD" | "@", _) => Some(self.history_tip()?.ok_or_else(|| {
                Error::invalid("there are no commits yet").named("unknown-revision")
            })?),
            (_, Some(data)) => Some(self.with_data(data)?),
            // As in Git, a tag comes before a branch of the same name.
            _ => match self.tagged(name)? {
                Some(id) => Some(id),
                None => match self.git.names.get(name) {
                    Some(id) => Some(id.ok_or_else(|| {
                        Error::invalid(format!("the history of Git branch {name} is not here"))
                            .named("not-held")
                            .next("bring the history", "dvn fetch")
                    })?),
                    None => self.named(name),
                },
            },
        };
        // A short commit ID takes the same steps as a branch or tag.
        let mut tip = match start {
            Some(id) => id,
            None if (8..=64).contains(&name.len())
                && name.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                self.by_prefix(name)?
            }
            None => {
                let e = wrong(format!(
                    "{rev} is no revision. Expected HEAD, HEAD~N, a branch, a tag or at least 8 digits of a commit ID"
                ));
                return Err(match self.tags_by_commit()?.is_empty() {
                    true => e,
                    false => e.next("list the tags", "dvn tag"),
                });
            }
        };
        let (mut back, mut straight) = (0u64, true);
        for (times, which) in steps {
            for step in 0..times {
                if step.is_multiple_of(512) {
                    crate::watch::check()?;
                }
                let commit = read(tip)?;
                let parent = match which {
                    1 => commit.parent,
                    n => usize::try_from(n - 2)
                        .ok()
                        .and_then(|at| commit.merged.get(at))
                        .copied(),
                };
                tip = parent.ok_or_else(|| match (which, straight) {
                    (1, true) => wrong(format!(
                        "{rev} does not exist. The first commit is {}",
                        first(back)
                    )),
                    (1, false) => wrong(format!("{rev} does not exist")),
                    _ => wrong(format!("{rev}: a commit has no parent with that number")),
                })?;
                back += 1;
            }
            straight &= which == 1;
        }
        Ok(tip)
    }
    fn by_prefix(&self, rev: &str) -> Result<Id> {
        let wrong = |why: String| {
            Error::invalid(why)
                .named("unknown-revision")
                .next("list the commits", "dvn log")
        };
        let prefix = rev.to_ascii_lowercase();
        // A full name needs one lookup. For an abbreviation, inspect the
        // names first. Only a collision needs a reachability walk.
        if let Ok(id) = parse(&prefix)
            && self.commit_obj(id).is_ok()
        {
            return Ok(id);
        }
        let mut matches = BTreeSet::new();
        for id in self.git.merges.keys() {
            if hex(id).starts_with(&prefix) {
                matches.insert(*id);
            }
        }
        if prefix.len() < 64 {
            for entry in fs::read_dir(self.db.join("commits"))? {
                let name = entry?.file_name();
                if let Some(name) = name.to_str().filter(|name| name.starts_with(&prefix))
                    && let Ok(id) = parse(name)
                    && self.commit_obj(id).is_ok()
                {
                    matches.insert(id);
                }
            }
        }
        // Prefer a kept commit to one that lost its last name and
        // has not yet been pruned.
        if matches.len() > 1 {
            let kept: BTreeSet<_> = self.kept(false)?.into_iter().collect();
            matches.retain(|id| kept.contains(id) || self.git.merges.contains_key(id));
            if matches.len() != 1 {
                return Err(wrong(format!("more than one commit starts with {rev}")));
            }
        }
        let found = matches.pop_first();
        found.ok_or_else(|| wrong(format!("no commit starts with {rev}")))
    }
    /// The newest commit whose files have this data ID, or one that starts with it.
    fn with_data(&self, data: &str) -> Result<Id> {
        let wrong = |why: String| {
            Error::invalid(why)
                .named("unknown-revision")
                .next("list the commits with their data", "dvn log")
        };
        if !(8..=64).contains(&data.len()) || !data.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(wrong(format!(
                "data:{data} is no revision. Expected at least 8 digits of a data ID"
            )));
        }
        let prefix = data.to_ascii_lowercase();
        let mut found: Option<(Id, Id)> = None;
        let mut ids = DataIds::default();
        for i in self.kept(false)? {
            let commit = self.commit_obj(i)?;
            // A fixed repository also accepts citations made before the two profiles
            // shared data IDs. Two names for the same tree are never ambiguous.
            let mut matches = hex(&commit.tree).starts_with(&prefix);
            if !matches && self.profile == Profile::Fixed {
                let tree = load_tree(&self.db.join("manifests"), commit.tree)?;
                let (public, _) = ids.data(self, commit.tree, tree)?;
                matches = hex(&public).starts_with(&prefix);
            }
            if matches {
                if prefix.len() == 64 {
                    return Ok(i);
                }
                match found {
                    None => found = Some((i, commit.tree)),
                    Some((_, tree)) if tree != commit.tree => {
                        return Err(wrong(format!("more than one data ID starts with {data}")));
                    }
                    Some(_) => {}
                }
            }
        }
        let found = found.map(|(commit, _)| commit);
        found.ok_or_else(|| wrong(format!("no commit has the data {data}")))
    }
    /// Let FORMAT say that the repository may hold what this level has, before the first
    /// record is written that a reader from before it would take for damage. Such a
    /// reader then refuses the repository by its header.
    pub(crate) fn raise(&self, to: Level) -> Result<()> {
        let mut level = self.level.lock().unwrap();
        if *level < to {
            publish(
                &self.db.join("FORMAT"),
                &self.profile.header(self.compact, to),
            )?;
            let order = std::sync::atomic::Ordering::Relaxed;
            if to == Level::Notes {
                self.upgraded.store(true, order)
            }
            let _ = order;
            *level = to;
        }
        Ok(())
    }
    /// Let FORMAT stop asking for names and an index once the state has neither, so that
    /// a reader from before them opens the repository again. The state is published by
    /// then. If this fails, the header asks for more than is needed, which harms nothing,
    /// and the next state without them tries again.
    fn lower(&self) {
        let mut level = self.level.lock().unwrap();
        if *level == Level::Names && self.state.plain() {
            let header = self.profile.header(self.compact, Level::Notes);
            if publish(&self.db.join("FORMAT"), &header).is_ok() {
                *level = Level::Notes
            }
        }
    }
    /// A commit after `HEAD`. While a merge is open, it is the commit of the merge.
    pub(crate) fn new_commit(&self, tree: Id, message: &str) -> Result<Id> {
        let merged: Vec<Id> = self.state.merge.iter().map(|merge| merge.theirs).collect();
        // The open commit of a cherry-pick or a rebase is no merge: it has one parent.
        if let (Some(sequence), [from]) = (&self.state.sequence, &merged[..]) {
            return self.picked(tree, message, *from, sequence.now);
        }
        self.commit_with(tree, message, &merged)
    }
    /// A commit after `HEAD` that does what the commit `from` did: it has one parent, and
    /// says who made `from`, as in Git.
    ///
    /// With `how` as `SQUASH` or `FIXUP` it takes the place of the commit of `HEAD`
    /// instead, which a rebase made just before: one commit that does what both did, by
    /// who made the first, with both messages or with the first.
    pub(crate) fn picked(&self, tree: Id, message: &str, from: Id, how: u8) -> Result<Id> {
        use crate::model::{FIXUP, SQUASH};
        let before = match (how, self.state.tip) {
            (SQUASH | FIXUP, Some(tip)) => Some(self.commit_obj(tip)?),
            _ => None,
        };
        // A rebase that comes to a commit which is what it would make leaves it as it is.
        let same = self.commit_obj(from)?;
        let rebasing = self
            .state
            .sequence
            .as_ref()
            .is_some_and(|s| s.rebase.is_some());
        if rebasing
            && before.is_none()
            && same.parent == self.state.tip
            && same.merged.is_empty()
            && same.tree == tree
            && same.message == message
        {
            return Ok(from);
        }
        let (parent, notes, message) = match before {
            Some(before) if before.merged.is_empty() => {
                let message = match how {
                    SQUASH => format!("{}\n\n{}", before.message.trim_end(), message),
                    _ => before.message,
                };
                (before.parent, before.notes, message)
            }
            _ => (self.state.tip, same.notes, message.to_string()),
        };
        if !notes.is_empty() {
            self.raise(Level::Notes)?
        }
        self.doing(|| format!("cherry-pick: {}", crate::reflog::subject(&message)));
        Commit {
            parent,
            merged: Vec::new(),
            tree,
            time: now()?,
            message,
            notes,
        }
        .save(&self.db.join("commits"))
    }
    /// What a commit that is made now says beside its message.
    pub(crate) fn notes_now(&self) -> BTreeMap<String, String> {
        let mut notes = BTreeMap::new();
        let waited = self.noting.lock().ok().and_then(|mut noting| noting.take());
        let waited = waited.map(|find| find()).unwrap_or_default();
        for (name, text) in self.notes.iter().chain(&waited) {
            // One line of at most 200 characters each, whatever was given.
            let text: String = text.chars().filter(|c| !c.is_control()).collect();
            let text: String = text.trim().chars().take(200).collect();
            if !text.is_empty() {
                notes.insert(name.clone(), text);
            }
        }
        notes
    }
    /// A commit after `HEAD`, which a merge brought these other commits into.
    pub(crate) fn commit_with(&self, tree: Id, message: &str, merged: &[Id]) -> Result<Id> {
        if !merged.is_empty() {
            self.raise(Level::Merges)?
        }
        let mut notes = self.notes_now();
        let (parent, merged) = match self.amend {
            Some(old) => {
                // As in Git, the commit keeps who made it.
                let old = self.commit_obj(old)?;
                for name in ["author", "email"] {
                    match old.notes.get(name) {
                        Some(text) => notes.insert(name.to_string(), text.clone()),
                        None => notes.remove(name),
                    };
                }
                (old.parent, old.merged)
            }
            None => (self.commit_parent()?, merged.to_vec()),
        };
        if !notes.is_empty() {
            self.raise(Level::Notes)?
        }
        self.doing(|| {
            let kind = match (self.amend, parent, merged.is_empty()) {
                (Some(_), ..) => " (amend)",
                (None, None, _) => " (initial)",
                (None, _, false) => " (merge)",
                _ => "",
            };
            format!("commit{kind}: {}", crate::reflog::subject(message))
        });
        Commit {
            parent,
            merged,
            tree,
            time: now()?,
            message: message.to_string(),
            notes,
        }
        .save(&self.db.join("commits"))
    }
    /// Let the next commit replace the commit of `HEAD`: it gets the parents of that one,
    /// and with them its place in the history. Returns the ID and the message of the
    /// commit that is replaced.
    pub fn amend(&mut self) -> Result<(String, String)> {
        self.worktree()?;
        self.mutation()?;
        if self.locked()?.is_some() {
            return Err(Error::invalid(
                "with dvn.lock a commit of the data belongs to a commit of Git, and is not replaced",
            )
            .named("follows-git")
            .next("commit the data as it is now", "dvn commit -m \"...\"")
            .next("then replace the commit of Git", "git commit --amend"));
        }
        // A rebase that waits after a commit lets that commit be replaced.
        if self.state.merge.is_some()
            || self
                .state
                .sequence
                .as_ref()
                .is_some_and(|s| s.rebase.is_none())
        {
            self.not_merging()?
        }
        let tip = self.state.tip.ok_or_else(|| {
            Error::invalid("there is no commit yet that could be replaced")
                .named("unknown-revision")
        })?;
        let old = self.commit_obj(tip)?;
        self.amend = Some(tip);
        Ok((hex(&tip), old.message))
    }
    /// What the commits made from now on say beside their message: `author` and `email`
    /// for who made them, and `code` for the commit of the code that they were made with.
    /// Without this they say nothing.
    pub fn set_notes(&mut self, notes: BTreeMap<String, String>) {
        self.notes = notes
    }
    /// The same, asked for only when a commit is made, so that finding it out can go on
    /// beside the work of the commit.
    pub fn set_notes_later(&mut self, find: Notes) {
        self.noting = std::sync::Mutex::new(Some(find))
    }
    /// Whether this repository says since now that its commits may have notes. A reader
    /// from before them does not open it any more.
    pub fn upgraded(&self) -> bool {
        self.upgraded.load(std::sync::atomic::Ordering::Relaxed)
    }
    /// Whether this repository says since now that it may have branches. A reader from
    /// before them does not open it any more.
    pub fn branched(&self) -> bool {
        self.branched.load(std::sync::atomic::Ordering::Relaxed)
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
    /// they were in the last commit and are not read. If there is a lock, the files are
    /// compared with it instead, the others stay as it names them, and it is written after
    /// the commit.
    pub fn commit_files(
        &mut self,
        message: &str,
        files: &[String],
        mut progress: impl FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Committed> {
        self.commit_now(Take::Commit(message), files, &mut progress)
            .map_err(|e| match e.path.clone() {
                Some(p) if e.name == "file-not-found" => {
                    let word = crate::word(&p);
                    let known = self.base_tree().is_ok_and(|t| t.contains_key(&p));
                    let from = match self.lock() {
                        Some(_) => "--lock",
                        None => "--force HEAD",
                    };
                    let e = e.next("leave it out", format!("dvn rm --cached -- {word}"));
                    match known {
                        true => e.next("put it back", format!("dvn checkout {from} -- {word}")),
                        false => e,
                    }
                }
                _ => e,
            })
    }
    pub(crate) fn commit_now(
        &mut self,
        take: Take<'_>,
        files: &[String],
        progress: &mut dyn FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Committed> {
        self.worktree()?;
        self.mutation()?;
        let locked = self.locked()?.is_some();
        if !locked && let Take::Commit(_) = take {
            // No markers are in an unmerged file, so it is settled by name and not in passing.
            self.settled()?;
            if self.state.merge.is_some() && !files.is_empty() {
                let (what, command, name) = self.under_way().unwrap_or_default();
                return Err(Error::conflict(format!(
                    "a {what} is under way, and its commit takes every file"
                ))
                .named(name)
                .next(
                    match what {
                        "merge" => "end the merge",
                        _ => "end it",
                    },
                    format!("{command} --continue"),
                )
                .next("or go back to before it", format!("{command} --abort")));
            }
        }
        let base = self.base()?;
        let previous = &base.tree;
        // What the last commit holds, which with a lock can be something else.
        let head = match locked {
            true => self.tree(self.state.tip)?,
            false => previous.clone(),
        };
        if locked {
            self.check_lock_before()?
        }
        let followed = match locked {
            true => Seen::load(&self.db)
                .followed
                .unwrap_or_else(|| head.clone()),
            false => Tree::new(),
        };
        let whole = locked && files.is_empty();
        let chosen: BTreeSet<&String> = files.iter().collect();
        let mut names: BTreeSet<String> = self.state.tracked.keys().cloned().collect();
        // A file that came with the lock and was put here since. Nobody left it out, so it is
        // not one that was removed.
        for (p, id) in base.tree.iter().filter(|_| locked) {
            let came = !names.contains(p) && followed.get(p) != Some(id);
            if came && (whole || chosen.contains(p)) && paths::inspect(&self.root, p)?.is_some() {
                names.insert(p.clone());
            }
        }
        if whole {
            // What is certain without reading anything.
            self.behind(&base, &followed, &|p| {
                let named = base.tree.get(p).copied();
                names.contains(p).then(|| named.unwrap_or_default())
            })?
        }
        // Without a lock, a tracked file that is gone is removed by the commit, as in Git.
        let mut gone = Vec::new();
        if !locked {
            for p in &names {
                if (files.is_empty() || chosen.contains(p))
                    && paths::inspect(&self.root, p)?.is_none()
                {
                    gone.push(p.clone())
                }
            }
            names.retain(|p| !gone.contains(p));
        }
        let mut names: Vec<String> = names.into_iter().collect();
        let mut tree = Tree::new();
        // Files that the lock names in a version that is not held here. The commit has the
        // one that is, and the lock goes on naming the other.
        let mut elsewhere = Tree::new();
        if !files.is_empty() {
            let known = |p| previous.contains_key(p) || self.state.tracked.contains_key(p);
            if let Some(p) = chosen.iter().find(|p| !known(**p)) {
                let e = Error::invalid(format!("{p} is not tracked"))
                    .named("unknown-path")
                    .about(p.to_string());
                return Err(match paths::inspect(&self.root, p)? {
                    Some(_) => e.next("track it", format!("dvn add -- {}", crate::word(p))),
                    None => e.next("list the files", "dvn status --json"),
                });
            }
            names.retain(|p| chosen.contains(p));
            tree = previous.clone();
            tree.retain(|p, _| !chosen.contains(p));
            // A file may be where another one was that is not part of this commit.
            paths::names(tree.keys().chain(&names))?;
            for (p, id) in previous {
                if tree.contains_key(p) && base.lacks(Some(*id)) {
                    elsewhere.insert(p.clone(), *id);
                    match head.get(p) {
                        Some(held) => tree.insert(p.clone(), *held),
                        None => tree.remove(p),
                    };
                }
            }
        }
        // Only content that is held can be built on, or taken for stored.
        let mut old = previous.clone();
        old.retain(|_, id| !base.lacks(Some(*id)));
        if locked {
            for (p, id) in &head {
                old.entry(p.clone()).or_insert(*id);
            }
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
        for p in &gone {
            state.tracked.remove(p);
        }
        let mut total = 0u64;
        let manifests = self.db.join("manifests");
        let records = Records::new(&manifests);
        let base_of = |p: &String| old.get(p).copied().filter(|_| self.compact);
        // A block at a fixed place builds on the one that was there before.
        let there = |base: Option<Id>, offset| base.map(|id| Near::one(id, offset));
        let gear = self.profile == Profile::Gear;
        let versions = |p: &String, threads| {
            let path = self.root.join(p);
            Versions::new(
                (&history, &manifests),
                path,
                base_of(p),
                self.dense,
                threads,
            )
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
                        |_, _, _, _| Ok(()),
                        |key, (), bytes| {
                            parts.push((key, bytes));
                            Ok(())
                        },
                    )?;
                    // The ID alone shows that nothing changed. This spares reading the
                    // old records, which costs more than hashing a small file.
                    let mut unchanged = old.get(p).copied();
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
                    let versions = versions(p, 1);
                    let mut offset = 0;
                    let chunks = parts
                        .into_iter()
                        .map(|(key, bytes)| {
                            let encoded = match &mut bases {
                                Some(bases) => {
                                    let base = bases.next(bytes.len())?;
                                    history.encode(
                                        &key,
                                        &bytes,
                                        offset,
                                        || match gear {
                                            true => versions.near(offset, &bytes),
                                            false => Ok(there(base, offset)),
                                        },
                                        &|| versions.tables(),
                                        self.delta_depth,
                                    )?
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
                let budget = BaseBudget::default();
                let mut accept = |key: Id, encoded: Encoded, bytes: Buffer| {
                    budget.record(encoded.delta);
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
                    Ok(())
                };
                let (size, stamp) = if let Some(file) = small {
                    for (key, bytes, encoded) in file.chunks {
                        accept(key, encoded, bytes)?;
                    }
                    (file.size, file.stamp)
                } else {
                    let mut bases = Bases::new(&manifests, self.profile, base_of(p))?;
                    let versions = versions(p, self.limits.benches());
                    let place = |at| {
                        let (start, _) = versions.map.get()?.as_ref()?.span(at, 0)?;
                        u64::try_from(start).ok()
                    };
                    scan::scan_with(
                        &self.root,
                        p,
                        self.profile,
                        shares.both(),
                        gpu.as_ref(),
                        old.get(p).map(|&file| scan::Earlier {
                            manifests: &manifests,
                            file,
                            place: Some(&place),
                        }),
                        |len| match gear {
                            true => Ok(None),
                            false => Ok(budget.filter(bases.next(len)?)),
                        },
                        |key, base, offset, bytes| {
                            let near = || match gear {
                                true => versions.near(offset, bytes),
                                false => Ok(there(base, offset)),
                            };
                            let tables = || versions.tables();
                            history.encode(&key, bytes, offset, near, &tables, self.delta_depth)
                        },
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
                let watch = crate::watch::current();
                let sealing = scope.spawn(|| crate::watch::within(watch, || writer.seal()));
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
        if reused != 0 && !matches!(take, Take::Stash(_)) {
            let saved = names.iter().map(|p| (p.as_str(), tree[p]));
            self.check_saved(&view, saved)?;
        }
        crate::parallel::map(workers, &stamps, |(p, stamp)| {
            if scan::stamp(&self.root, p)?.as_ref() == Some(stamp) {
                return Ok(());
            }
            Err(scan::changed(p))
        })
        .into_iter()
        .collect::<Result<()>>()?;
        if whole {
            self.behind(&base, &followed, &|p| tree.get(p).copied())?
        }
        if locked {
            self.lock_stands()?
        }
        // Without a lock there is an index. The files that were read have in it what was
        // read, and the others what they had.
        let was = self.state.index(previous);
        let mut index = match files.is_empty() {
            true => tree.clone(),
            false => was.clone(),
        };
        for p in files {
            match tree.get(p) {
                Some(id) => index.insert(p.clone(), *id),
                None => index.remove(p),
            };
        }
        let reindex = |state: &mut State, head: &Tree, index: &Tree| {
            let hints = state.tracked.clone();
            state.set_index(&was, head, index);
            for (p, _) in &stamps {
                if let Some(hint) = hints.get(*p) {
                    state.tracked.insert((*p).clone(), *hint);
                }
            }
        };
        let message = match take {
            Take::Commit(message) => message,
            Take::Stage(gone) | Take::Stash(gone) => {
                for p in gone {
                    index.remove(p);
                }
                let staged = count(&was, &index);
                reindex(&mut state, previous, &index);
                self.state = state;
                return Ok(Committed {
                    id: String::new(),
                    head: None,
                    new: false,
                    added: staged.0,
                    modified: staged.1,
                    removed: staged.2,
                    tracked_bytes: total,
                    stored_bytes: payload,
                    reused_bytes: reused,
                    repeated_bytes: pending,
                    lock_written: false,
                    base_bytes,
                    amended: None,
                });
            }
        };
        if !locked {
            reindex(&mut state, &tree, &index)
        }
        // The files of this commit follow the lock then, and the others as much as before.
        let mut follows = if whole {
            tree.clone()
        } else {
            followed.clone()
        };
        for p in files {
            match tree.get(p) {
                Some(id) => follows.insert(p.clone(), *id),
                None => follows.remove(p),
            };
        }
        let mut named = tree.clone();
        named.extend(elsewhere.iter().map(|(p, id)| (p.clone(), *id)));
        let merging = self.state.merge.as_ref().filter(|_| !locked);
        let parent = self.commit_parent()?;
        if locked
            && self.git.writing
            && (self.git.missing
                || (self.needed()?.commit.is_some()
                    && parent.is_none()
                    && !self.state.settings.remotes.is_empty()))
        {
            return Err(Error::invalid("a parent of the data commit is not here")
                .named("not-held")
                .next("bring the history", "dvn fetch"));
        }
        let same = match parent {
            Some(_) if self.amend.is_some() => None,
            Some(tip) if merging.is_none() && self.commit_obj(tip)?.tree == tree_id => Some(tip),
            // The state may have been published just before the lock write failed.
            _ if locked
                && named != *previous
                && (!self.git.writing
                    || self.git.branch.is_some() && self.git.branch == self.state.head) =>
            {
                self.state.tip.filter(|id| {
                    self.commit_obj(*id)
                        .is_ok_and(|c| c.tree == tree_id && c.parent == parent)
                })
            }
            _ => None,
        };
        if let Some(same) = same {
            let seen = locked
                .then(|| self.settle(&mut state, (&head, &head), &tree, &stamps, followed.clone()));
            // A checkout leaves no status hints. This scan just verified fresh ones.
            if state.tracked != self.state.tracked || state.staged != self.state.staged {
                let key = self.stage_state(&mut state)?;
                self.switch(key, state)?;
            }
            let lock_written = match seen {
                Some(seen) => self.follow(&named, None, seen, follows)?,
                None => false,
            };
            return Ok(Committed {
                id: hex(&same),
                head: (!locked).then(|| self.head()),
                new: false,
                added: 0,
                modified: 0,
                removed: 0,
                tracked_bytes: total,
                stored_bytes: 0,
                reused_bytes: total,
                repeated_bytes: 0,
                lock_written,
                base_bytes,
                amended: None,
            });
        }
        if locked {
            self.store_merges()?;
            self.on_git_branch(&mut state);
        }
        let tip = self.new_commit(tree_id, message)?;
        state.set_tip(Some(tip));
        let seen = locked
            .then(|| self.settle(&mut state, (&head, &tree), &tree, &stamps, followed.clone()));
        let key = self.stage_stored(&mut state)?;
        self.switch(key, state)?;
        let lock_written = match seen {
            Some(seen) => {
                self.git.merged = None;
                self.follow(&named, Some(tip), seen, follows)?
            }
            None => false,
        };
        let (added, modified, removed) = count(previous, &named);
        Ok(Committed {
            id: hex(&tip),
            head: (!locked).then(|| self.head()),
            new: true,
            added,
            modified,
            removed,
            tracked_bytes: total,
            stored_bytes: payload,
            reused_bytes: reused,
            repeated_bytes: pending,
            lock_written,
            base_bytes,
            amended: None,
        })
    }
    fn check_lock_before(&self) -> Result<()> {
        match self.state.tracked.keys().find(|p| lock::is_lock(p)) {
            Some(p) => Err(lock::itself(p).next(
                "leave it out",
                format!("dvn rm --cached -- {}", crate::word(p)),
            )),
            None => Ok(()),
        }
    }
    /// Refuse a commit of all files that would take back what Git did to the lock. That is
    /// where the lock names something else than when the files last followed it, and `now`
    /// is not what it names. It may be the work of a colleague or of another branch.
    fn behind(
        &self,
        base: &Version,
        followed: &Tree,
        now: &dyn Fn(&String) -> Option<Id>,
    ) -> Result<()> {
        let paths: BTreeSet<&String> = base.tree.keys().chain(followed.keys()).collect();
        let paths = paths.into_iter().filter(|p| {
            let named = base.tree.get(*p);
            named != followed.get(*p) && now(p).as_ref() != named
        });
        let paths: Vec<&String> = paths.collect();
        let Some(p) = paths.first().copied() else {
            return Ok(());
        };
        let named = base.tree.get(p).copied();
        let (name, why) = match named {
            _ if base.lacks(named) => (
                "not-held",
                "names a version of {} that is not held here, and the commit would take that back. Copy that version to its place, or name the files to commit",
            ),
            Some(_) => (
                "behind-lock",
                "names another version of {} since Git changed it, and the commit would take that back",
            ),
            None => (
                "behind-lock",
                "no longer names {} since Git changed it, and the commit would bring it back",
            ),
        };
        let here = |p: &&String| paths::inspect(&self.root, p).is_ok_and(|m| m.is_some());
        let here = paths.into_iter().filter(here).take(20);
        let words: Vec<String> = here.map(|p| crate::word(p)).collect();
        let why = format!("{} {}", Lock::NAME, why.replace("{}", p));
        let e = match base.lacks(named) {
            true => Error::invalid(why),
            false => Error::conflict(why),
        };
        let mut e = e.named(name).about(p.clone());
        if name == "behind-lock" {
            e = e.next("bring the data along", "dvn checkout --lock")
        }
        e = e.next("see what differs", "dvn status --lock");
        Err(match words.is_empty() {
            true => e,
            false => e.next(
                "commit what is here instead",
                format!("dvn commit -m \"...\" -- {}", words.join(" ")),
            ),
        })
    }
    /// Make the hints true for the last commit after this one: they say that a file is as
    /// it is there. What is known about other content is returned.
    fn settle(
        &self,
        state: &mut State,
        (before, after): (&Tree, &Tree),
        tree: &Tree,
        stamps: &[(&String, scan::Stamp)],
        followed: Tree,
    ) -> Seen {
        let mut seen = Seen::load(&self.db);
        seen.followed = Some(followed);
        let read: BTreeMap<&String, &scan::Stamp> = stamps.iter().map(|(p, s)| (*p, s)).collect();
        for (p, hint) in &mut state.tracked {
            let (known, id) = match read.get(p) {
                Some(stamp) => (stamp.hint(), tree.get(p)),
                None => (*hint, before.get(p)),
            };
            let same = id == after.get(p);
            if read.contains_key(p) || !same && known.is_some() {
                seen.note(p, known, id.copied().filter(|_| !same))
            }
            *hint = known.filter(|_| same)
        }
        seen.retain(|p| state.tracked.contains_key(p));
        seen
    }
    /// The newest commits, at most `limit` of them. If there are paths, only commits that
    /// changed one of them count.
    pub fn log(&self, limit: Option<u64>, paths: &[String]) -> Result<Log> {
        self.log_beside(limit, paths, &[])
    }
    /// The commits that a revision leads to, or with `A..B` those that B leads to and A
    /// does not. A...B keeps the commits on either side, except those in
    /// common. Without a revision, those of `HEAD`.
    pub fn log_of(
        &self,
        rev: Option<&str>,
        limit: Option<u64>,
        paths: &[String],
        beside: &[(String, crate::Lock)],
    ) -> Result<Log> {
        self.log_matching(rev, limit, paths, beside, None, false)
    }
    /// Commits that changed the row with this key, such as ["loan=2"].
    /// The columns and sheet are chosen as for show.
    pub fn log_key(
        &self,
        rev: Option<&str>,
        limit: Option<u64>,
        path: &str,
        beside: &[(String, crate::Lock)],
        key: &[String],
        opts: crate::ShowOptions,
    ) -> Result<Log> {
        self.log_matching(
            rev,
            limit,
            &[path.to_string()],
            beside,
            Some((key, opts)),
            false,
        )
    }
    /// A log with an optional row filter. In a graph the commits of a
    /// branch stay together and the limit applies in that order.
    pub fn log_matching(
        &self,
        rev: Option<&str>,
        limit: Option<u64>,
        paths: &[String],
        beside: &[(String, crate::Lock)],
        row: Option<(&[String], crate::ShowOptions)>,
        graph: bool,
    ) -> Result<Log> {
        let search = match (row, paths) {
            (None, _) => None,
            (Some((key, opts)), [path]) => Some(crate::observation::Search::new(path, opts, key)?),
            _ => return Err(Error::invalid("with --key give one file after --")),
        };
        self.log_with(
            History::log(self, rev, graph)?,
            limit,
            paths,
            beside,
            search,
            graph,
        )
    }
    /// The page shown by --oneline has no total. Stop at its last
    /// entry once the graph also knows where the visible lines lead.
    #[doc(hidden)]
    pub fn log_page(
        &self,
        rev: Option<&str>,
        limit: u64,
        paths: &[String],
        beside: &[(String, crate::Lock)],
        graph: bool,
    ) -> Result<Log> {
        let mut history = History::log(self, rev, graph)?;
        history.short = limit > 0;
        self.log_with(history, Some(limit), paths, beside, None, graph)
    }
    /// The one commit that a revision names, as the log has it.
    pub fn log_one(&self, rev: &str, beside: &[(String, crate::Lock)]) -> Result<Log> {
        self.log_with(
            History::one(self, self.resolve(rev)?)?,
            Some(1),
            &[],
            beside,
            None,
            false,
        )
    }
    /// The same, and each of these locks is named at the newest commit that has exactly
    /// its files. They come with the name of what has them, such as a branch of Git.
    pub fn log_beside(
        &self,
        limit: Option<u64>,
        paths: &[String],
        beside: &[(String, crate::Lock)],
    ) -> Result<Log> {
        self.log_of(None, limit, paths, beside)
    }
    fn log_with(
        &self,
        mut history: History,
        limit: Option<u64>,
        paths: &[String],
        beside: &[(String, crate::Lock)],
        mut search: Option<crate::observation::Search>,
        graph: bool,
    ) -> Result<Log> {
        let mut named: BTreeMap<Id, Vec<String>> = BTreeMap::new();
        let mut pinned: BTreeMap<Id, Vec<String>> = BTreeMap::new();
        for (name, lock) in beside {
            if let Some(id) = &lock.commit {
                pinned.entry(parse(id)?).or_default().push(name.clone());
                continue;
            }
            // A lock that makes no sense is the files of no commit.
            if let Ok(tree) = lock.tree().and_then(|tree| tree_id(&tree)) {
                named.entry(tree).or_default().push(name.clone())
            }
        }
        let limit = limit.unwrap_or(u64::MAX);
        let mut log = Log {
            commits: Vec::new(),
            all: 0,
            paths: paths.to_vec(),
            graph: None,
        };
        let mut links = graph.then(crate::graph::Links::default);
        // An empty range, for instance after merging the other branch,
        // says nothing about whether a file exists in the history.
        if history.is_empty() {
            return Ok(log);
        }
        let specs = paths
            .iter()
            .map(|p| paths::Pathspec::new(p))
            .collect::<Result<Vec<_>>>()?;
        let mut unseen: BTreeSet<usize> = (0..specs.len()).collect();
        // A Bloom filter can disprove only a literal path or directory.
        let keys: Vec<_> = if specs.iter().any(paths::Pathspec::pattern) {
            Vec::new()
        } else {
            paths.iter().map(|p| crate::history::Key::new(p)).collect()
        };
        let mut trees = Trees::default();
        let mut tree: Option<(Id, Rc<Tree>)> = None;
        let mut data = DataIds::default();
        let mut tags = self.tags_by_commit()?;
        // With a lock, the branches of Git are named beside the commits, and they lead.
        let free = matches!(self.locked(), Ok(None));
        let mut branches = match free {
            true => self.branches_by_commit(),
            false => BTreeMap::new(),
        };
        let head = self.state.tip.filter(|_| free);
        let mut follow = std::mem::take(&mut history.tips);
        loop {
            let wanted = limit.saturating_sub(log.all);
            if history.short
                && wanted == 0
                && unseen.is_empty()
                && links.as_ref().is_none_or(|links| links.closed())
            {
                break;
            }
            let Some(i) = history.next(self, graph, wanted)? else {
                break;
            };
            if !paths.is_empty() && !follow.remove(&i) {
                // A name can be known only on a side a merge discarded.
                if !unseen.is_empty() {
                    let files = trees.get(self, &history, Some(i))?;
                    unseen.retain(|&p| !specs[p].in_tree(&files));
                }
                continue;
            }
            // Without paths, the rest is only counted.
            if paths.is_empty() && log.all >= limit {
                if let Some(links) = &mut links {
                    links.keep(i, None);
                }
                log.all += 1;
                continue;
            }
            let c = &history.commits[&i];
            // A definite miss means the merge, too, follows parent one.
            // Until the paths are known we still have to distinguish a
            // missing name from one unchanged throughout this range.
            if !keys.is_empty()
                && unseen.is_empty()
                && named.is_empty()
                && history
                    .cache
                    .as_ref()
                    .is_some_and(|cache| cache.unchanged(i, &keys))
            {
                follow.extend(c.parent);
                if let Some(links) = &mut links {
                    links.skip(i, c.parent);
                }
                continue;
            }
            let new = match tree.take() {
                Some((id, tree)) if id == i => tree,
                _ => trees.get(self, &history, Some(i))?,
            };
            let old = trees.get(self, &history, c.parent)?;
            if let Some(cache) = &mut history.cache {
                cache.note(i, &old, &new);
            }
            unseen.retain(|&p| !specs[p].in_tree(&new) && !specs[p].in_tree(&old));
            let same = |files: &Tree| specs.iter().all(|p| p.same(files, &new));
            let mut include = paths.is_empty() || !same(&old);
            let mut observation = None;
            let mut from = c.parent;
            if include && let Some(search) = &mut search {
                let before = old.get(&search.path).copied();
                let after = new.get(&search.path).copied();
                match search.change(self, i, &history, before, after)? {
                    crate::observation::Change::Changed(change) => observation = Some(change),
                    crate::observation::Change::Inherited(parent) => {
                        from = parent;
                        include = false;
                    }
                }
            } else if include && !paths.is_empty() {
                for &side in &c.merged {
                    if same(trees.get(self, &history, Some(side))?.as_ref()) {
                        from = Some(side);
                        include = false;
                        break;
                    }
                }
            }
            // Like Git, follow only the matching parent when a merge
            // inherited all selected paths (or the selected values).
            if !paths.is_empty() {
                if include {
                    follow.extend(c.parents());
                } else {
                    follow.extend(from);
                }
            }
            if let Some(links) = &mut links {
                if include {
                    links.keep(i, (log.all < limit).then_some(c));
                } else {
                    links.skip(i, from);
                }
            }
            let counts = (include && log.all < limit).then(|| count(&old, &new));
            let (key, data_profile) =
                if self.profile != Profile::Gear && (counts.is_some() || !named.is_empty()) {
                    data.data(self, c.tree, Rc::unwrap_or_clone(new))?
                } else {
                    (c.tree, self.profile)
                };
            let mut git = named.remove(&key).unwrap_or_default();
            git.extend(pinned.remove(&i).unwrap_or_default());
            git.sort();
            if include {
                log.all += 1;
                if let Some((added, modified, removed)) = counts {
                    let (message, notes) = match history.details.remove(&i) {
                        Some(details) => details,
                        None => {
                            let commit = history.lookup(self, i)?;
                            (commit.message, commit.notes)
                        }
                    };
                    log.commits.push(Logged {
                        observation,
                        id: hex(&i),
                        parent: c.parent.map(|p| hex(&p)),
                        merged: c.merged.iter().map(hex).collect(),
                        time: utc(c.time),
                        added,
                        modified,
                        removed,
                        message,
                        tags: tags.remove(&i).unwrap_or_default(),
                        branches: branches.remove(&i).unwrap_or_default(),
                        head: head == Some(i),
                        git,
                        notes,
                        data: hex(&key),
                        data_profile,
                    })
                }
            }
            tree = c.parent.map(|parent| (parent, old))
        }
        log.graph = links.map(crate::graph::Links::finish);
        // A name outside the selected range still distinguishes an
        // empty log from a misspelling. Only look further for those.
        if !unseen.is_empty() {
            for &id in history.commits.keys() {
                let files = trees.get(self, &history, Some(id))?;
                unseen.retain(|&p| !specs[p].in_tree(&files));
                if unseen.is_empty() {
                    break;
                }
            }
        }
        if !unseen.is_empty() {
            history.resume();
            while let Some(id) = history.next(self, false, 0)? {
                let files = trees.get(self, &history, Some(id))?;
                unseen.retain(|&p| !specs[p].in_tree(&files));
                if unseen.is_empty() {
                    break;
                }
            }
        }
        match unseen.first() {
            Some(&i) => Err(Error::invalid(format!("no commit has a file {}", paths[i]))
                .named("unknown-path")
                .about(paths[i].clone())),
            None => {
                if let Some(cache) = history.cache {
                    cache.save(self);
                }
                Ok(log)
            }
        }
    }
    /// The state of every file that is tracked or was committed last. If there is a lock, it
    /// counts instead of the last commit. A file with the size
    /// and the time that it had then counts as unchanged. With `exact`, it is read as well.
    pub fn status(&self, exact: bool) -> Result<Status> {
        self.worktree()?;
        self.check_incoming_lock()?;
        let lock = self.locked()?;
        if lock.is_none() {
            let rows = self.index_status(exact)?;
            let part = |staged: bool| {
                let pick = |row: &crate::index::Row| match staged {
                    true => row.2,
                    false => row.3,
                };
                let some = rows
                    .iter()
                    .filter_map(|row| Some((row.0.clone(), pick(row)?)));
                some.collect::<Vec<_>>()
            };
            // An unmerged file is listed as that, and nowhere else.
            let unmerged = self.unmerged();
            let open: BTreeSet<&String> = unmerged.iter().map(|(p, _)| p).collect();
            let part = |staged: bool| {
                let mut rows = part(staged);
                rows.retain(|(p, _)| !open.contains(p));
                rows
            };
            let (staged, unstaged) = (part(true), part(false));
            let mut untracked = self.untracked()?;
            untracked.retain(|p| !open.contains(p));
            return Ok(Status {
                staged,
                unstaged,
                untracked,
                head: Some(self.head()),
                files: rows.into_iter().map(|row| (row.0, row.1)).collect(),
                merging: match self.state.sequence {
                    None => self.state.merge.as_ref().map(|merge| hex(&merge.theirs)),
                    Some(_) => None,
                },
                sequence: self.sequencing(),
                unmerged,
                upstream: self.upstream()?,
            });
        }
        let known = self.known()?;
        let base = match lock {
            Some(lock) => lock.tree()?,
            None => known.head.clone(),
        };
        let paths: Vec<_> = base
            .keys()
            .chain(self.state.tracked.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let describe = |p: &&String| -> Result<Option<FileState>> {
            let p = *p;
            if !self.state.tracked.contains_key(p) {
                return Ok(Some(FileState::Removed));
            }
            let Some(stamp) = scan::stamp(&self.root, p)? else {
                return Ok(Some(FileState::Missing));
            };
            let Some(committed) = base.get(p) else {
                return Ok(Some(FileState::Added));
            };
            let now = stamp.hint();
            if !exact && let Some(id) = known.id(p, now) {
                return Ok(Some(match id == *committed {
                    true => FileState::Unchanged,
                    false => FileState::Modified,
                }));
            }
            // Another size is another content, and nothing has to be read to know it.
            let size = match lock {
                Some(lock) => lock.files[p].bytes,
                None => self.file_size(*committed)?,
            };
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
            .map(|(p, _)| (p.as_str(), base.get(*p).copied()))
            .collect();
        let mut found = self.working_ids(&scans).into_iter().zip(&scans);
        let mut files = Vec::with_capacity(paths.len());
        for (p, known) in paths.iter().zip(known) {
            let state = match known {
                Some(state) => state,
                None => {
                    let (id, (_, committed)) = found.next().ok_or_else(|| bad("lost a file"))?;
                    match id?.map(|(id, _)| id) {
                        None => FileState::Missing,
                        id if id == *committed => FileState::Unchanged,
                        _ => FileState::Modified,
                    }
                }
            };
            files.push((p.to_string(), state))
        }
        Ok(Status {
            files,
            staged: Vec::new(),
            unstaged: Vec::new(),
            untracked: Vec::new(),
            head: None,
            merging: None,
            sequence: None,
            unmerged: Vec::new(),
            upstream: None,
        })
    }
    /// Hash a working file. Its committed version only speeds up finding the same chunks.
    pub(crate) fn working_id(&self, p: &str, earlier: Option<Id>) -> Result<Option<Id>> {
        let found = self.working_id_with(self.shares().both(), p, earlier)?;
        Ok(found.map(|(id, _)| id))
    }
    fn working_id_with(&self, threads: (usize, usize), p: &str, earlier: Option<Id>) -> Found {
        let manifests = self.db.join("manifests");
        let earlier = earlier.map(|file| scan::Earlier {
            manifests: &manifests,
            file,
            place: None,
        });
        scan::file_id(&self.root, p, self.profile, threads, earlier)
    }
    /// Hash the small ones of several working files, one file per thread. The others are
    /// left out, because each of them can use all threads.
    pub(crate) fn small_ids(&self, files: &[(&str, Option<Id>)]) -> Vec<Option<Found>> {
        crate::parallel::map(self.shares().workers, files, |&(p, earlier)| {
            let small =
                fs::symlink_metadata(self.root.join(p)).is_ok_and(|m| m.len() < scan::SMALL);
            small.then(|| self.working_id_with((1, 0), p, earlier))
        })
    }
    /// Hash working files, small ones together and large ones each on all threads.
    pub(crate) fn working_ids(&self, files: &[(&str, Option<Id>)]) -> Vec<Found> {
        self.small_ids(files)
            .into_iter()
            .zip(files)
            .map(|(found, &(p, earlier))| {
                found.unwrap_or_else(|| self.working_id_with(self.shares().both(), p, earlier))
            })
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
        let (recent, limits) = store.shared(limits);
        crate::parallel::ordered(
            limits,
            |&(_, n)| store.cost(n as usize),
            |(i, n)| store.read_near(i, n, &recent),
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
    /// Before giving up a working or staged copy, make sure the stored one can
    /// be read. A matching file ID alone says nothing about damage to a pack.
    pub(crate) fn check_saved<'a>(
        &self,
        store: &Store,
        files: impl Iterator<Item = (&'a str, Id)>,
    ) -> Result<()> {
        // The store starts with the packs of the current state. A commit
        // or a stash may have appended packs it has already checked.
        let mut used = vec![Vec::new(); self.state.packs.len()];
        let dir = self.db.join("manifests");
        let (recent, limits) = store.shared(self.shares().both());
        let failed = |path: &str, e: Error| {
            if e.path.is_some() || e.kind() == crate::ErrorKind::Cancelled {
                return e;
            }
            e.told(|why| format!("the stored copy of {path} cannot be read: {why}"))
                .about(path)
        };
        let mut checked = BTreeSet::new();
        let mut files = files.filter(|(_, id)| checked.insert(*id)).peekable();
        while files.peek().is_some() {
            let group: Vec<_> = files.by_ref().take(pages::AHEAD).collect();
            let ids: Vec<_> = group.iter().map(|&(_, id)| id).collect();
            let loaded = pages::ahead(&dir, self.profile, &ids, self.limits.ahead());
            crate::parallel::ordered(
                limits,
                |(_, check): &(&str, Check)| check.cost(store),
                |(path, check)| check.run(store, &recent).map_err(|e| failed(path, e)),
                |()| Ok(()),
                |push| {
                    for (path, file) in group {
                        let chunk = |id, n| {
                            if let Some(check) = store.first_use(id, n, &mut used)? {
                                push((path, check))?;
                            }
                            Ok(())
                        };
                        pages::visit(&dir, self.profile, file, Some(&loaded), |_| {}, chunk)
                            .map_err(|e| failed(path, e))?;
                    }
                    Ok(())
                },
            )?;
        }
        Ok(())
    }
    /// Stream validated chunks of a historical file to the caller's writer.
    /// A failing writer may already have received a prefix of the file.
    pub fn write_revision_file(&self, rev: &str, path: &str, out: impl Write) -> Result<()> {
        paths::key(path)?;
        let key = self.file_in(rev, path)?;
        self.restore(&self.store()?, key, self.shares().both(), None, out)
    }
    /// Read and check every stored byte.
    pub fn verify(&self) -> Result<Verified> {
        Ok(self.verify_store(&self.checked_store()?)?.0)
    }
    pub(crate) fn checked_store(&self) -> Result<Store> {
        if self.profile == Profile::Fixed {
            for &file in &self.forgotten {
                crate::identity::recorded(self, file)?;
            }
        }
        self.store()
    }
    /// Restore damaged records from matching chunks in working files. Only an
    /// exact repair is installed. Neither the index nor any working file changes.
    pub fn repair(&mut self) -> Result<Verified> {
        self.worktree()?;
        self.repair_with(None)
    }
    pub(crate) fn repair_with(&mut self, address: Option<&str>) -> Result<Verified> {
        self.mutation()?;
        let store = self.checked_store()?;
        let failure = match self.verify_store(&store) {
            Ok((verified, _)) => return Ok(verified),
            Err(e) if e.kind() == crate::ErrorKind::Integrity => e,
            Err(e) => return Err(e),
        };
        let mut chunks = BTreeMap::new();
        let damage = self.damage_in(&store, &mut chunks)?;
        if damage.history.is_some() || !damage.commits.is_empty() {
            return Err(failure);
        }
        chunks.retain(|_, sound| !*sound);
        if chunks.is_empty() {
            return Err(failure);
        }
        let mut repairs = crate::pack::Repairs::default();
        if !self.bare() {
            self.working_repairs(&store, damage, &mut chunks, &mut repairs)?;
        }
        if let Some(address) = address
            && !chunks.is_empty()
        {
            self.remote_repairs(address, &store, chunks.into_keys().collect(), &mut repairs)?;
        }
        repairs.install(store, |trial| self.verify_store(trial).map(drop))?;
        self.verify()
    }
    fn working_repairs(
        &self,
        store: &Store,
        damage: Damage,
        chunks: &mut BTreeMap<(Id, u32), bool>,
        repairs: &mut crate::pack::Repairs,
    ) -> Result<()> {
        let tmp = self.db.join("tmp");
        let names: BTreeSet<_> = damage.files.into_iter().map(|f| f.path).collect();
        for path in names {
            if chunks.is_empty() {
                break;
            }
            if paths::inspect(&self.root, &path)?.is_none() {
                continue;
            }
            let mut file = open_record(&self.root.join(path))?;
            let size = file.metadata()?.len();
            let layout = if self.dense && size >= scan::SMALL {
                let layout = Layout::read(size, |bytes, at| read_at(&file, bytes, at));
                // On Windows a positional read also moves the file cursor.
                std::io::Seek::rewind(&mut file)?;
                layout
            } else {
                None
            };
            let mut offset = 0;
            scan::stream(file, self.profile, |key, bytes| {
                crate::watch::read(bytes.len())?;
                let chunk = (key, bytes.len() as u32);
                if chunks.contains_key(&chunk)
                    && repairs.supply(store, &tmp, key, bytes, || {
                        Tables::shape(layout.as_ref(), offset, bytes)
                    })?
                {
                    chunks.remove(&chunk);
                }
                offset += bytes.len() as u64;
                Ok(())
            })?;
        }
        Ok(())
    }
    /// Find every version of a file that cannot be restored, after `verify` failed.
    pub fn damage(&self) -> Result<Damage> {
        self.damage_in(&self.store()?, &mut BTreeMap::new())
    }
    fn damage_in(&self, store: &Store, chunks: &mut BTreeMap<(Id, u32), bool>) -> Result<Damage> {
        let manifests = self.db.join("manifests");
        let mut damage = Damage::default();
        let mut files: BTreeMap<Id, bool> = BTreeMap::new();
        let mut known = BTreeSet::new();
        let mut inspect = |path: String, file: Id, commit: Option<Id>| -> Result<()> {
            if self.forgotten.contains(&file) {
                return Ok(());
            }
            let sound = match files.get(&file) {
                Some(sound) => *sound,
                None => {
                    let sound = self.sound(store, file, chunks)?;
                    files.insert(file, sound);
                    sound
                }
            };
            if !sound && known.insert((path.clone(), file)) {
                damage.files.push(Damaged {
                    path,
                    commit: commit.map_or_else(|| crate::index::INDEX.into(), |id| hex(&id)),
                });
            }
            Ok(())
        };
        let (mut open, mut met) = (self.kept_starts()?, BTreeSet::new());
        open.reverse();
        while let Some(id) = open.pop() {
            if !met.insert(id) {
                continue;
            }
            let Ok(commit) = self.commit_obj(id) else {
                damage.history.get_or_insert(hex(&id));
                continue;
            };
            open.extend(commit.parents());
            let Ok(tree) = load_tree(&manifests, commit.tree) else {
                damage.commits.push(hex(&id));
                continue;
            };
            for (path, file) in tree {
                inspect(path, file, Some(id))?;
            }
        }
        // Prefer a commit when the same version is also staged.
        for (path, &file) in &self.state.staged {
            inspect(path.clone(), file, None)?;
        }
        Ok(damage)
    }
    /// Whether all chunks of a file can be read. `known` are those that were tried.
    fn sound(
        &self,
        store: &Store,
        file: Id,
        known: &mut BTreeMap<(Id, u32), bool>,
    ) -> Result<bool> {
        let Ok(manifest) = self.manifest(file) else {
            return Ok(false);
        };
        let new: BTreeSet<_> = manifest
            .chunks
            .iter()
            .filter(|chunk| !known.contains_key(*chunk))
            .copied()
            .collect();
        crate::parallel::ordered(
            self.shares().both(),
            |&(_, n)| store.cost(n as usize),
            |(id, n)| match store.read_near(id, n, &Default::default()) {
                Err(e) if e.kind() == crate::ErrorKind::Cancelled => Err(e),
                read => Ok(((id, n), read.is_ok())),
            },
            |(chunk, sound)| {
                known.insert(chunk, sound);
                Ok(())
            },
            |push| new.into_iter().try_for_each(push),
        )?;
        Ok(manifest.chunks.iter().all(|chunk| known[chunk]))
    }
    pub(crate) fn verify_store(&self, store: &Store) -> Result<(Verified, crate::pack::Live)> {
        self.verify_files(store, &mut self.reachable(None)?)
    }
    pub(crate) fn verify_files(
        &self,
        store: &Store,
        objects: &mut crate::maintenance::Reachable,
    ) -> Result<(Verified, crate::pack::Live)> {
        store.verify_physical()?;
        let (recent, limits) = store.shared(self.shares().both());
        let marks = std::cell::RefCell::new(store.verification_map());
        // The chunks that files are made of. The others that are read are what they build on.
        let mut direct = store.verification_map();
        let manifests = self.db.join("manifests");
        for group in objects.files.chunks(pages::AHEAD) {
            let loaded = pages::ahead(&manifests, self.profile, group, self.limits.ahead());
            crate::parallel::ordered(
                limits,
                |check: &Check| check.cost(store),
                |check| check.verify(store, &recent),
                |seen| {
                    for (segment, position) in seen {
                        marks.borrow_mut()[segment][(position / 64) as usize] |=
                            1u64 << (position % 64);
                    }
                    Ok(())
                },
                |push| {
                    let mut check = |b, n| {
                        let pending = store.unverified(b, n, &marks.borrow(), &mut direct)?;
                        if let Some(check) = pending {
                            push(check)?;
                        }
                        Ok(())
                    };
                    for &f in group {
                        let loaded = Some(&loaded);
                        pages::visit(
                            &manifests,
                            self.profile,
                            f,
                            loaded,
                            |page| {
                                objects.manifests.insert(page);
                            },
                            &mut check,
                        )?;
                    }
                    Ok(())
                },
            )?;
        }
        let marks = marks.into_inner();
        let chunks: u64 = marks
            .iter()
            .flatten()
            .map(|w| u64::from(w.count_ones()))
            .sum();
        Ok((
            Verified {
                commits: objects.commits.len() as u64,
                files: objects.files.len() as u64,
                chunks,
                forgotten: objects.forgotten,
            },
            crate::pack::Live {
                orphans: marks != direct,
                direct,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn folders_that_were_empty_may_be_missing() {
        let root = std::env::temp_dir().join(format!("dvn-folders-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Repo::init(&root).unwrap();
        let empty = |db: &Path| {
            let gone = DIRS
                .iter()
                .filter(|dir| fs::remove_dir(db.join(dir)).is_ok());
            gone.count()
        };
        // Nothing was committed, and only the first state is there.
        assert_eq!(empty(&root.join(".dvn")), 5);
        let mut repo = Repo::open(&root, true).unwrap();
        fs::write(root.join("t.csv"), "a,b\n1,2\n").unwrap();
        repo.track(&["t.csv".into()], true).unwrap();
        repo.commit("first").unwrap();
        drop(repo);
        assert_eq!(empty(&root.join(".dvn")), 2);
        let repo = Repo::open(&root, false).unwrap();
        repo.verify().unwrap();
        drop(repo);
        // A folder that held something is not made up.
        fs::remove_dir_all(root.join(".dvn/states")).unwrap();
        let e = Repo::open(&root, false).err().unwrap();
        assert_eq!(e.name, "damaged-data", "{e:?}");
        // Something else in the place of a folder is still refused.
        fs::remove_dir(root.join(".dvn/tmp")).unwrap();
        fs::write(root.join(".dvn/tmp"), "").unwrap();
        assert!(Repo::open(&root, false).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn chunks_read_near_others_are_the_same() {
        let root = std::env::temp_dir().join(format!("dvn-near-{}", std::process::id()));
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
        let (shared, _) = store.shared((4, 64 << 20));
        let (recent, _) = store.versions((4, 64 << 20));
        let none = crate::recent::Recent::default();
        for pair in files.windows(2) {
            let longest = pair[0].chunks.len().max(pair[1].chunks.len());
            for n in 0..longest {
                for &(key, len) in pair.iter().filter_map(|file| file.chunks.get(n)) {
                    let bytes = store.read(key, len).unwrap();
                    assert!(id(b'B', &bytes) == key);
                    for recent in [&recent, &shared, &none] {
                        assert!(store.read_near(key, len, recent).unwrap()[..] == bytes[..]);
                        assert!(recent.holds().1);
                        // A wrong length is found out, however recent the chunk is.
                        assert!(store.read_near(key, len + 1, recent).is_err());
                    }
                }
            }
        }
        assert!(recent.holds().0 > 1 && shared.holds().0 > 1 && none.holds().0 == 0);
        drop(repo);
        fs::remove_dir_all(root).unwrap();
    }
}
