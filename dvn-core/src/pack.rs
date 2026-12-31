mod compact;
mod encode;
mod index;
mod multi;
mod repair;
mod transfer;
mod write;

use crate::{
    Limits, Profile, Result, bad,
    buffer::Buffer,
    codec::{self},
    format::*,
    limits::chunk_cost,
    recent::Recent,
    table::{Shape, Split, layout::Layout},
    tree,
};
use compact::marked;
pub(crate) use index::{INDEX_LIMIT, header_matches};
use multi::Multi;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
};
use write::Pending;

pub use compact::{Live, Marks};
pub(crate) use repair::Repairs;
pub use write::Lanes;

/// Shorter chunks are stored on their own even if an older one resembles them.
const MOVED_LEAST: usize = 16 << 10;

/// What the bases of one dense chunk may still take, in bytes and in buffers.
struct Room {
    bytes: usize,
    buffers: usize,
}

impl Room {
    fn take(&mut self, len: u32) -> bool {
        let len = len as usize;
        let buffer = crate::buffer::footprint(len);
        if len > self.bytes || buffer > self.buffers {
            return false;
        }
        self.bytes -= len;
        self.buffers -= buffer;
        true
    }
}

/// A place to work on a dense chunk during a commit. Such work holds bases, a window and
/// search tables, so a commit has few places and a worker waits for one. The memory of all
/// other workers then stays what it is without dense chunks.
#[derive(Default)]
struct Bench {
    /// Its tables are made when a chunk is first encoded here.
    packer: codec::Packer,
}

#[derive(Default)]
struct Benches {
    held: Mutex<(Vec<Bench>, usize)>,
    returned: Condvar,
    /// Old chunks that were unpacked last. Neighbouring new chunks build on the same ones.
    bases: Recent,
}

/// Memory that one bench may take: the bases as they are read and once more in a row, the
/// result, a copy to compare and the tables, and its share of the bases that are kept. As
/// elsewhere, this assumes chunks of the usual length, and bases that are about two of them
/// together. A table also holds its columns, their bases one by one and an index of the
/// fields.
pub(crate) const BENCH: usize = (10 + KEPT) * crate::buffer::USUAL + codec::FAR_WORK;

/// Bases of the usual length that are kept for each bench, as they are or with their
/// columns together.
const KEPT: usize = 2;

impl Benches {
    fn new(limits: Limits) -> Self {
        Self {
            bases: Recent::new(limits.benches() * KEPT * crate::buffer::USUAL),
            ..Self::default()
        }
    }
    fn with<T>(&self, most: usize, run: impl FnOnce(&mut Bench) -> T) -> T {
        let mut held = self.held.lock().unwrap();
        let bench = loop {
            if let Some(bench) = held.0.pop() {
                break bench;
            }
            if held.1 < most {
                held.1 += 1;
                break Bench::default();
            }
            held = self.returned.wait(held).unwrap()
        };
        drop(held);
        run(&mut Taken(self, bench).1)
    }
}

/// A bench in use. It goes back even if that ends in a panic, or others would wait forever.
struct Taken<'a>(&'a Benches, Bench);

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        let bench = std::mem::take(&mut self.1);
        self.0.held.lock().unwrap().0.push(bench);
        self.0.returned.notify_one()
    }
}

/// What is known about the tables in both versions of a file.
#[derive(Clone, Copy, Default)]
pub(crate) struct Tables<'a> {
    pub new: Option<&'a Layout>,
    pub old: Option<&'a Layout>,
}

/// Finds out about them when first asked, which must not happen at a bench: that
/// can wait for another worker which looks for the places in the file, and needs one.
pub(crate) type Known<'a> = &'a (dyn Fn() -> Tables<'a> + Sync);

impl Tables<'_> {
    /// The shape of a chunk: what the layout of its file says, or else what the bytes
    /// look like.
    pub fn shape(layout: Option<&Layout>, offset: u64, bytes: &[u8]) -> Option<Shape> {
        match layout {
            Some(layout) => layout.shape(offset, bytes.len()),
            None => crate::table::text::detect(bytes).map(Shape::Text),
        }
    }
}

/// A chunk of a table with its columns together.
struct Columns {
    shape: Shape,
    split: Split,
}

impl Columns {
    /// The shape for a base whose own record gives none.
    fn like(&self, old: &[u8]) -> Shape {
        match &self.shape {
            Shape::Text(shape) => {
                Shape::Text(crate::table::text::detect(old).unwrap_or_else(|| shape.clone()))
            }
            _ => Shape::Plain,
        }
    }
}

/// The record of a chunk that builds on no other.
fn alone(bytes: &[u8], table: Option<&Columns>) -> Option<Buffer> {
    match table {
        Some(table) => codec::table(bytes, &table.shape, &table.split),
        None => codec::independent(bytes),
    }
}

/// The start of a record that is read to learn its shape. A longer one is not seen.
const SHAPE: usize = 4096;

/// A chunk of a table is not tried by columns if copies of whole stretches leave at most
/// this part of what as many bytes of the old chunks take. Their length says nothing here:
/// some tables pack to a hundredth of it.
const STRETCHES: u64 = 64;
// The letters are from rdv, the name that dvn had up to 0.3.0. They are part of the format.
const MAGIC: &[u8; 8] = b"RDVP\x01RAW";
const COMPACT: &[u8; 8] = b"RDVP\x02CMP";
const END: &[u8; 8] = b"RDVEND\x01\0";
const TARGET: u64 = 512 * 1024 * 1024;
const TARGET_ENTRIES: usize = 65536;

/// Writers and readers must agree before any pack can be published.
fn valid_lengths(profile: Profile, compact: bool, stored: usize, len: u32) -> bool {
    let len = len as usize;
    stored != 0 && stored <= len && (compact || stored == len) && len <= profile.max_chunk()
}

/// Packs of this size stay as they are while everything in them is in use. Copying them
/// to save one file header is not worth it.
const SETTLED: u64 = 256 << 20;

#[derive(Copy, Clone)]
struct Entry {
    pack: Id,
    segment: usize,
    position: u32,
    offset: u64,
    stored: u32,
    len: u32,
}

/// A chunk to check, with its position already found in the index.
pub(crate) struct Check(Id, Entry);

impl Check {
    pub fn cost(&self, store: &Store) -> usize {
        store.cost(self.1.len as usize)
    }
    pub fn run(self, store: &Store, recent: &Recent) -> Result<()> {
        self.visit(store, recent, &mut |_| {})
    }
    /// Include the bases used to reconstruct this chunk in the live set.
    pub fn verify(self, store: &Store, recent: &Recent) -> Result<Vec<(usize, u32)>> {
        let mut seen = Vec::with_capacity(1);
        self.visit(store, recent, &mut |e| seen.push((e.segment, e.position)))?;
        Ok(seen)
    }
    fn visit(self, store: &Store, recent: &Recent, visit: &mut dyn FnMut(Entry)) -> Result<()> {
        let Self(id, entry) = self;
        crate::watch::read(entry.len as usize)?;
        store
            .decode(id, entry, codec::MAX_DEPTH, visit, recent)
            .map(drop)
    }
}
struct Group {
    packs: Vec<usize>,
    objects: u64,
    bytes: u64,
}

pub struct Store {
    dir: PathBuf,
    // Only a trial repair reads a pack from somewhere else.
    replacements: BTreeMap<Id, PathBuf>,
    incoming: Option<Box<Incoming>>,
    segments: Vec<Arc<Segment>>,
    multi: Option<Arc<Multi>>,
    cache: Mutex<IndexCache>,
    pack_files: Mutex<VecDeque<Handle>>,
    profile: Profile,
    compact: bool,
    /// Whether records may use the dense codec.
    dense: bool,
    limits: Limits,
    benches: Arc<Benches>,
}

/// While asking for replacement records, hide their damaged copies in the
/// original packs. The other chunks can still serve as bases for a patch.
#[derive(Clone)]
struct Incoming {
    first: usize,
    missing: BTreeSet<Id>,
    dir: PathBuf,
    packs: BTreeSet<Id>,
}
const INDEX_PAGE: usize = 256;
const OPEN_PACKS: usize = 8;

/// An open pack and the lane that reads from it.
type Handle = ((Id, usize), Arc<File>);

/// Windows serialises reads on one handle, so concurrent threads use different ones.
#[cfg(windows)]
const LANES: usize = 16;

#[cfg(not(windows))]
const LANES: usize = 1;

#[cfg(windows)]
fn lane() -> usize {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local!(static LANE: usize = NEXT.fetch_add(1, Ordering::Relaxed) % LANES);
    LANE.with(|lane| *lane)
}

#[cfg(not(windows))]
fn lane() -> usize {
    0
}
struct Segment {
    pack: Id,
    buckets: Box<[u32; 257]>,
    count: u32,
    digest: Option<Id>,
    record_bytes: u64,
}

#[derive(Default)]
struct IndexCache {
    pages: BTreeMap<(Id, u32), Arc<[u8]>>,
    fifo: VecDeque<(Id, u32)>,
}

impl Segment {
    fn page(
        &self,
        dir: &Path,
        page: u32,
        cache: &mut IndexCache,
        most: usize,
    ) -> Result<Arc<[u8]>> {
        let key = (self.pack, page);
        if let Some(bytes) = cache.pages.get(&key) {
            return Ok(bytes.clone());
        }
        let start = page as usize * INDEX_PAGE;
        let entries = INDEX_PAGE.min(self.count as usize - start);
        let mut f = open_record(&dir.join(format!("{}.idx", hex(&self.pack))))?;
        // Frame header and payload count precede the 48-byte records.
        let header = if self.digest.is_some() { 56 } else { 24 };
        f.seek(SeekFrom::Start(header + start as u64 * 48))?;
        let mut bytes = vec![0; entries * 48];
        read(&mut f, &mut bytes)?;
        if cache.fifo.len() >= most {
            cache.pages.remove(&cache.fifo.pop_front().unwrap());
        }
        let bytes: Arc<[u8]> = bytes.into();
        cache.pages.insert(key, bytes.clone());
        cache.fifo.push_back(key);
        Ok(bytes)
    }
}
fn read(f: &mut File, b: &mut [u8]) -> Result<()> {
    f.read_exact(b).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            bad("truncated pack")
        } else {
            e.into()
        }
    })
}
impl Store {
    pub fn load(dir: &Path, packs: &[Id], profile: crate::Profile, compact: bool) -> Result<Self> {
        Self::open(dir, packs, profile, compact, Limits::default())
    }
    pub fn open(
        dir: &Path,
        packs: &[Id],
        profile: Profile,
        compact: bool,
        limits: Limits,
    ) -> Result<Self> {
        let mut s = Self {
            dir: dir.to_owned(),
            replacements: BTreeMap::new(),
            incoming: None,
            segments: Vec::new(),
            multi: None,
            cache: Mutex::default(),
            pack_files: Mutex::default(),
            compact,
            dense: false,
            profile,
            limits,
            benches: Arc::new(Benches::new(limits)),
        };
        let mut index = (packs.len() >= 4 && u32::try_from(packs.len()).is_ok())
            .then(|| Multi::new(limits.index_pages(1) / 2));
        for &i in packs {
            s.add_segment(dir, i, &mut index)?;
        }
        s.multi = index.map(|multi| Arc::new(multi.finish()));
        Ok(s)
    }
    /// Keep to these limits instead of the defaults.
    pub fn limited(self, limits: Limits) -> Self {
        Self {
            limits,
            benches: Arc::new(Benches::new(limits)),
            ..self
        }
    }
    /// Accept dense chunks, which the repository's header has to announce.
    pub fn with_dense(self, dense: bool) -> Self {
        Self { dense, ..self }
    }
    /// Memory for reading a chunk of this length and passing it on.
    pub fn cost(&self, len: usize) -> usize {
        chunk_cost(len) + self.base_cost()
    }
    /// Memory that a commit sets aside for its work on dense chunks.
    pub fn bench_cost(&self) -> usize {
        // Without older chunks there is nothing to build on.
        if !self.dense || self.segments.is_empty() {
            return 0;
        }
        self.limits.benches() * BENCH
    }
    /// Memory for the bases of a dense chunk, which can be longer than the chunk itself.
    /// They are held as they are read and once more in a row.
    pub fn base_cost(&self) -> usize {
        if !self.dense {
            return 0;
        }
        // Those of a table are split as they come, and are gone once the frame is read.
        2 * self.base_room() + codec::READ
    }
    /// Memory for a job that holds two chunks of this length of each of two versions, and
    /// reads one at a time.
    pub fn pair_cost(&self, len: usize) -> usize {
        2 * (chunk_cost(len) + crate::buffer::footprint(len)) + self.base_cost()
    }
    /// Room for chunks that all workers share while they read two versions, and what is
    /// left of the memory for them. One version often builds on the other.
    pub fn versions(&self, (threads, room): (usize, usize)) -> (Recent, (usize, usize)) {
        if !self.dense {
            return (Recent::default(), (threads, room));
        }
        // At least what one worker needs to have the bases of both at hand.
        let kept = (room / 6).max(2 * self.base_room());
        (Recent::of_all(kept), (threads, room.saturating_sub(kept)))
    }
    /// The same for workers that share it while they read chunks one after another, and
    /// what is left of the memory for them.
    pub fn shared(&self, (threads, room): (usize, usize)) -> (Recent, (usize, usize)) {
        // Each works on another chunk, and those next to it build on nearly the same.
        let wanted = 2 * threads.max(4) * crate::buffer::USUAL;
        let kept = if self.dense { wanted.min(room / 4) } else { 0 };
        (Recent::new(kept), (threads, room - kept))
    }
    /// Memory that the bases of one dense chunk may take. A writer picks bases whose
    /// buffers fit in here, which is a little stricter than the limit on their length.
    fn base_room(&self) -> usize {
        codec::BASE_CHUNKS * crate::buffer::footprint(self.profile.max_chunk())
    }
    fn bases_room(&self) -> Room {
        Room {
            bytes: self.profile.max_chunk() * codec::BASE_CHUNKS,
            buffers: self.base_room(),
        }
    }
    fn directory(&self, pack: &Id) -> &Path {
        match &self.incoming {
            Some(incoming) if incoming.packs.contains(pack) => &incoming.dir,
            _ => &self.dir,
        }
    }
    pub fn profile(&self) -> Profile {
        self.profile
    }
    pub fn contains(&self, i: &Id) -> Result<bool> {
        Ok(self.find(i)?.is_some())
    }
    pub(crate) fn is_marked(&self, id: &Id, marks: &Marks) -> Result<bool> {
        Ok(self
            .find(id)?
            .is_some_and(|entry| marked(&marks[entry.segment], entry.position)))
    }
    pub fn verification_map(&self) -> Marks {
        self.segments
            .iter()
            .map(|s| vec![0; s.count.div_ceil(64) as usize])
            .collect()
    }
    /// One bit per chunk, only for the packs the files actually use. A writer
    /// checks the packs it adds when it seals them, so mark only the old ones.
    pub fn first_use(&self, id: Id, len: u32, used: &mut [Vec<u64>]) -> Result<Option<Check>> {
        let e = self.entry(&id, Some(len), (self.segments.len(), 0))?;
        let Some(words) = used.get_mut(e.segment) else {
            return Ok(None);
        };
        if words.is_empty() {
            words.resize(self.segments[e.segment].count.div_ceil(64) as usize, 0);
        }
        let first = !marked(words, e.position);
        words[(e.position / 64) as usize] |= 1u64 << (e.position % 64);
        Ok(first.then_some(Check(id, e)))
    }
    /// Mark a direct use before queuing work, even if an earlier check
    /// is still in flight. A chunk checked as a base needs no second read.
    pub fn unverified(
        &self,
        id: Id,
        len: u32,
        marks: &Marks,
        direct: &mut Marks,
    ) -> Result<Option<Check>> {
        Ok(self
            .first_use(id, len, direct)?
            .filter(|Check(_, e)| !marked(&marks[e.segment], e.position)))
    }
    pub fn read(&self, i: Id, len: u32) -> Result<Buffer> {
        Ok(codec::own(self.read_near(i, len, &Recent::default())?))
    }
    /// The same for a reader of neighbours, which mostly build on the same chunks.
    pub fn read_near(&self, i: Id, len: u32, recent: &Recent) -> Result<Arc<Buffer>> {
        crate::watch::read(len as usize)?;
        Ok(self.whole(i, len, recent)?.0)
    }
    /// A chunk that may build on others, wherever it is, and its depth.
    fn whole(&self, i: Id, len: u32, recent: &Recent) -> Result<(Arc<Buffer>, u8)> {
        let e = self.entry(&i, Some(len), (self.segments.len(), 0))?;
        self.decode(i, e, codec::MAX_DEPTH, &mut |_| {}, recent)
    }
    /// An old chunk that stands alone, which other new chunks probably need as well.
    fn base(&self, key: Id, len: u32) -> Result<Arc<Buffer>> {
        let recent = &self.benches.bases;
        recent.get(&key, None, len, || {
            let e = self.entry(&key, Some(len), (self.segments.len(), 0))?;
            Ok(self.unpack(key, e, 0, &mut |_| {}, recent)?.0)
        })
    }
    /// A second view of the same packs with its own caches. New packs join one view only.
    pub fn share(&self) -> Self {
        Self {
            dir: self.dir.clone(),
            replacements: self.replacements.clone(),
            incoming: self.incoming.clone(),
            segments: self.segments.clone(),
            multi: self.multi.clone(),
            cache: Mutex::default(),
            pack_files: Mutex::default(),
            profile: self.profile,
            compact: self.compact,
            dense: self.dense,
            limits: self.limits,
            benches: self.benches.clone(),
        }
    }
    pub fn verify_physical(&self) -> Result<()> {
        const PART: u64 = tree::PART as u64;
        let checked = self.segments.iter().filter(|s| s.digest.is_some());
        let parts: Vec<_> = checked
            .clone()
            .flat_map(|s| (0..s.record_bytes.div_ceil(PART)).map(move |n| (&**s, n)))
            .collect();
        let workers = self.limits.reading().workers_for(PART as usize);
        let hashes = crate::parallel::map(workers, &parts, |&(s, n)| {
            let start = n * PART;
            let mut bytes = Buffer::new((s.record_bytes - start).min(PART) as usize);
            crate::watch::read(bytes.len())?;
            read_at(&*self.pack_file(s.pack)?, &mut bytes, 8 + start)?;
            // A lone part is the whole input and needs the final form of the hash.
            Ok(if s.record_bytes <= PART {
                *blake3::hash(&bytes).as_bytes()
            } else {
                tree::part(n, &bytes)
            })
        })
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
        let mut rest = &hashes[..];
        for s in checked {
            let (own, later) = rest.split_at(s.record_bytes.div_ceil(PART) as usize);
            rest = later;
            let found = match own {
                [] => blake3::hash(&[]),
                [one] => blake3::Hash::from_bytes(*one),
                _ => tree::root(own),
            };
            if s.digest != Some(*found.as_bytes()) {
                return Err(bad("a pack of stored data does not match its checksum"));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Encoded {
    known: bool,
    payload: Option<Buffer>,
    pub base_bytes: u64,
    /// Whether a base was compared, and whether that produced the stored form.
    pub delta: Option<bool>,
}

pub struct Writer<'a> {
    dir: &'a Path,
    tmp: &'a Path,
    store: &'a mut Store,
    lanes: Lanes,
    active: Vec<Pending>,
    /// The pack that takes the next record, and the bytes it got in this turn.
    turn: usize,
    given: u64,
    /// Bytes stored since a pack was last opened.
    since: u64,
    pub packs: Vec<Id>,
    pub payload: u64,
    pub base_bytes: u64,
    pub reused_history: u64,
    pub reused_pending: u64,
    threads: usize,
    room: usize,
    /// Whether sealing reads every new chunk back and compares it with its ID.
    checked: bool,
}
