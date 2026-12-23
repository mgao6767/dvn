use crate::{
    Error, Limits, Result, bad,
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
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{SystemTime, UNIX_EPOCH},
};

pub struct Repo {
    pub(crate) root: PathBuf,
    pub(crate) db: PathBuf,
    pub(crate) state: State,
    pub(crate) state_id: Id,
    pub(crate) profile: Profile,
    pub(crate) compact: bool,
    /// Whether packs may hold dense chunks, which commits make.
    pub(crate) dense: bool,
    _lock: File,
    writable: bool,
    warning: Option<String>,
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
pub struct CommitProgress<'a> {
    pub path: &'a str,
    pub file_bytes: u64,
    pub logical_bytes: u64,
    pub new_payload_bytes: u64,
}
/// Where commits compute chunk IDs. The IDs are the same everywhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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
    let fraction = ns.rem_euclid(1_000_000_000);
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
        "{year:04}-{month:02}-{dom:02}T{:02}:{:02}:{:02}.{fraction:09}Z",
        clock / 3600,
        clock / 60 % 60,
        clock % 60
    )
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
            return Err(Error::conflict("already inside a repository"));
        }
        let db = cwd.join(".rdv");
        fs::create_dir(&db)?;
        let lock = File::create_new(db.join("lock"))?;
        lock.lock()?;
        for dir in DIRS {
            fs::create_dir(db.join(dir))?
        }
        let key = put(&db.join("states"), b'S', &State::default().encode()?)?;
        publish(&db.join("HEAD"), hex(&key).as_bytes())?;
        synced_new(&db.join("FORMAT"), profile.header(compact))?;
        sync_dir(&db)?;
        sync_dir(cwd)
    }
    pub fn open(cwd: &Path, writable: bool) -> Result<Self> {
        Self::open_with(cwd, writable, Limits::default())
    }
    /// Open a repository whose operations keep to these limits.
    pub fn open_with(cwd: &Path, writable: bool, limits: Limits) -> Result<Self> {
        let limits = limits.check()?;
        let root = paths::existing_repo(cwd)?
            .ok_or_else(|| Error::invalid("outside an rdv repository"))?;
        let db = root.join(".rdv");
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
        if writable {
            lock.lock()?
        } else {
            lock.lock_shared()?
        }
        if !writable && db.join("transactions/active").try_exists()? {
            lock.unlock()?;
            lock.lock()?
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
            state,
            state_id,
            profile,
            compact,
            dense,
            _lock: lock,
            writable,
            warning: None,
            delta_depth: crate::codec::MAX_DEPTH,
            device: Device::Cpu,
            limits,
        };
        match repo.recover() {
            // Published history does not depend on the unresolved working files.
            Err(e) if !writable && e.kind() == crate::ErrorKind::Conflict => {
                repo.warning = Some(e.message)
            }
            other => other?,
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
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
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
    pub fn track(&mut self, paths: &[String], add: bool) -> Result<()> {
        self.mutation()?;
        let mut state = self.state.clone();
        for p in paths {
            crate::paths::key(p)?;
            if add {
                if crate::paths::inspect(&self.root, p)?.is_none() {
                    return Err(Error::conflict(format!("missing file: {p}")));
                }
                state.tracked.entry(p.clone()).or_insert(None);
            } else if state.tracked.remove(p).is_none() {
                return Err(Error::invalid(format!("untracked path: {p}")));
            }
        }
        crate::paths::names(state.tracked.keys())?;
        if state.tracked != self.state.tracked {
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?;
        }
        Ok(())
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
        let mut tip = self.state.tip;
        if rev == "HEAD" || rev.starts_with("HEAD~") {
            let depth = if rev == "HEAD" {
                0
            } else {
                rev[5..]
                    .parse::<u64>()
                    .map_err(|_| Error::invalid("bad HEAD distance"))?
            };
            for _ in 0..depth {
                tip = self
                    .commit_obj(tip.ok_or_else(|| Error::invalid("revision outside history"))?)?
                    .parent
            }
            return tip.ok_or_else(|| Error::invalid("revision outside history"));
        }
        if !(8..=64).contains(&rev.len()) || !rev.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::invalid("expected HEAD, HEAD~N or 8–64 hex digits"));
        }
        let prefix = rev.to_ascii_lowercase();
        let mut found = None;
        while let Some(i) = tip {
            if hex(&i).starts_with(&prefix) {
                if found.is_some() {
                    return Err(Error::invalid("ambiguous revision"));
                }
                found = Some(i)
            }
            tip = self.commit_obj(i)?.parent;
        }
        found.ok_or_else(|| Error::invalid("unknown revision"))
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
    pub fn commit(&mut self, message: &str) -> Result<String> {
        self.commit_with_limits(message, self.limits.threads, self.limits.memory_mib)
    }
    pub fn commit_with_limits(
        &mut self,
        message: &str,
        threads: usize,
        memory_mib: usize,
    ) -> Result<String> {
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
        mut progress: impl FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<String> {
        let usual = self.limits;
        self.set_limits(Limits {
            threads,
            memory_mib,
            ..usual
        })?;
        let result = self.commit_now(message, &mut progress);
        self.set_limits(usual)?;
        result
    }
    fn commit_now(
        &mut self,
        message: &str,
        progress: &mut dyn FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<String> {
        self.mutation()?;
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
        let mut tree = Tree::new();
        let mut stamps = Vec::new();
        let mut state = self.state.clone();
        let mut total = 0u64;
        let manifests = self.db.join("manifests");
        let records = Records::new(&manifests);
        let previous = self.tree(self.state.tip)?;
        let base_of = |p: &String| previous.get(p).copied().filter(|_| self.compact);
        let encode =
            |key: Id, base: Option<Id>, place: Place<'_>, bytes: &[u8], tables: Known<'_>| {
                history.encode(&key, bytes, base, place, tables, self.delta_depth)
            };
        let names: Vec<String> = state.tracked.keys().cloned().collect();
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
                        return Err(Error::unsupported("commit cancelled before publication"));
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
            Err(Error::conflict(format!(
                "input changed before publication: {p}"
            )))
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
            return Ok(format!("unchanged {} (0 new payload bytes)", hex(&tip)));
        }
        let tip = self.new_commit(tree_id, message)?;
        state.tip = Some(tip);
        let key = self.stage_state(&mut state)?;
        self.switch(key, state)?;
        Ok(format!(
            "{}  {total} logical bytes, {payload} new payload bytes, {reused} bytes reused from history, {pending} bytes reused within commit, {base_bytes} candidate base bytes, {workers} workers",
            hex(&tip)
        ))
    }
    pub fn log(&self) -> Result<String> {
        let mut out = String::new();
        let mut tip = self.state.tip;
        let mut tree = self.tree(tip)?;
        while let Some(i) = tip {
            let c = self.commit_obj(i)?;
            let parent = self.tree(c.parent)?;
            let added = tree.keys().filter(|p| !parent.contains_key(*p)).count();
            let modified = tree
                .iter()
                .filter(|(p, f)| parent.get(*p).is_some_and(|old| old != *f))
                .count();
            let removed = parent.keys().filter(|p| !tree.contains_key(*p)).count();
            out.push_str(&format!(
                "commit {}\nparent {}\n{}\n{added} added, {modified} modified, {removed} removed\n{}\n\n",
                hex(&i),
                c.parent.map(|p| hex(&p)).unwrap_or_else(|| "-".into()),
                utc(c.time),
                c.message
            ));
            tip = c.parent;
            tree = parent;
        }
        Ok(out)
    }
    pub fn status(&self, exact: bool) -> Result<String> {
        let head = self.tree(self.state.tip)?;
        let paths: Vec<_> = head
            .keys()
            .chain(self.state.tracked.keys())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let describe = |p: &&String| -> Result<Option<&'static str>> {
            let p = *p;
            let Some(hint) = self.state.tracked.get(p) else {
                return Ok(Some("scheduled removal"));
            };
            let Some(stamp) = scan::stamp(&self.root, p)? else {
                return Ok(Some("missing"));
            };
            Ok(match head.get(p) {
                None => Some("added"),
                Some(_) if exact => None,
                Some(_) if hint.is_some() && stamp.hint() == *hint => Some("apparently unchanged"),
                Some(_) => Some("needs exact scan"),
            })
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
        let mut out = String::new();
        for (p, known) in paths.iter().zip(known) {
            let state = match known {
                Some(state) => state,
                None => {
                    let (id, (_, committed)) = found.next().ok_or_else(|| bad("lost a file"))?;
                    if id? == *committed {
                        "unchanged"
                    } else {
                        "modified"
                    }
                }
            };
            out.push_str(&format!("{state}\t{p}\n"));
        }
        Ok(out)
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
        let key = tree
            .get(path)
            .ok_or_else(|| Error::invalid(format!("path absent in {rev}: {path}")))?;
        self.restore(&self.store()?, *key, self.shares().both(), None, out)
    }
    pub fn verify(&self) -> Result<String> {
        let store = self.store()?;
        Ok(self.verify_store(&store)?.0)
    }
    pub(crate) fn verify_store(&self, store: &Store) -> Result<(String, crate::pack::Marks)> {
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
            format!(
                "verified {commits} commits, {} file manifests, {} chunks",
                files.len(),
                chunks
            ),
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
}
