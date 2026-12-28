use crate::{
    Limits, Profile, Result, bad,
    buffer::Buffer,
    codec::{self, Form},
    format::*,
    limits::{Shares, chunk_cost},
    map::{Near, Old},
    recent::Recent,
    sink::Sink,
    table::{Samples, Shape, Split, layout::Layout},
    tree,
};
use std::{
    cell::LazyCell,
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
};

mod multi;
use multi::Multi;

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
/// A record in the store of another repository that is to be taken over: where it lies,
/// its pack, the chunk, and its stored and its own length.
type Foreign = (usize, u64, Id, Id, u32, u32);
/// How many chunks may lie between a chunk and one that stands alone where it is read
/// across two repositories. Each stores none deeper than the codec allows.
pub(crate) const FAR: u8 = 16;
pub type Marks = Vec<Vec<u64>>;
/// The chunks that the files of the history are made of.
pub struct Live {
    pub direct: Marks,
    /// Whether one of them builds on a chunk that is none of them. A history has such
    /// chunks only after content was forgotten.
    pub orphans: bool,
}
pub struct Compaction {
    pub groups: Vec<Vec<usize>>,
    pub dead_bytes: u64,
}
struct Group {
    packs: Vec<usize>,
    objects: u64,
    bytes: u64,
}
impl Group {
    fn append(groups: &mut Vec<Self>, index: usize, objects: u64, bytes: u64) {
        let mut next = Group {
            packs: vec![index],
            objects,
            bytes,
        };
        while let Some(last) = groups.last() {
            if last.objects >= 2 * next.objects
                || last.bytes + next.bytes + 56 > TARGET
                || last.objects + next.objects > TARGET_ENTRIES as u64
            {
                break;
            }
            let mut older = groups.pop().unwrap();
            older.objects += next.objects;
            older.bytes += next.bytes;
            older.packs.extend(next.packs);
            next = older;
        }
        groups.push(next);
    }
}
fn marked(words: &[u64], index: u32) -> bool {
    words[(index / 64) as usize] & (1u64 << (index % 64)) != 0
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
        codec::BASE_CHUNKS * crate::buffer::footprint(self.max_chunk())
    }
    fn bases_room(&self) -> Room {
        Room {
            bytes: self.max_chunk() * codec::BASE_CHUNKS,
            buffers: self.base_room(),
        }
    }
    fn max_chunk(&self) -> usize {
        match self.profile {
            Profile::Gear => crate::pages::CDC_MAX,
            _ => BLOCK,
        }
    }
    fn directory(&self, pack: &Id) -> &Path {
        match &self.incoming {
            Some(incoming) if incoming.packs.contains(pack) => &incoming.dir,
            _ => &self.dir,
        }
    }
    fn page(&self, segment: &Segment, page: u32, cache: &mut IndexCache) -> Result<Arc<[u8]>> {
        let pages = self.limits.index_pages(INDEX_PAGE * 48);
        let most = if self.multi.is_some() {
            pages / 2
        } else {
            pages
        };
        segment.page(self.directory(&segment.pack), page, cache, most)
    }
    fn include(&mut self, dir: &Path, i: Id) -> Result<()> {
        self.add_segment(dir, i, &mut None)
    }
    fn add_segment(&mut self, dir: &Path, i: Id, index: &mut Option<Multi>) -> Result<()> {
        let raw = read_small(&dir.join(format!("{}.idx", hex(&i))))?;
        let kind = if self.compact { b'K' } else { b'I' };
        let mut r = Reader(unframe(&raw, kind, Some(i))?);
        let digest = if self.compact { Some(r.id()?) } else { None };
        let count = r.u64()?;
        if count.checked_mul(48) != Some(r.0.len() as u64) {
            return Err(bad("invalid index size"));
        }
        let mut end = 8u64;
        let mut last = None;
        let mut intervals = Vec::new();
        let mut buckets = Box::new([0u32; 257]);
        if index.as_mut().is_some_and(|m| !m.reserve(count as usize)) {
            *index = None;
        }
        for position in 0..count {
            let object = r.id()?;
            let offset = r.u64()?;
            let stored = r.u32()?;
            let len = r.u32()?;
            if stored == 0
                || stored > len
                || (!self.compact && stored != len)
                || len == 0
                || len as usize > self.max_chunk()
                || last.is_some_and(|x| x >= object)
            {
                return Err(bad("invalid index entry"));
            }
            if let Some(multi) = index.as_mut() {
                multi.push(object, position as u32, offset, stored, len);
            }
            last = Some(object);
            intervals.push((offset, stored));
            buckets[usize::from(object[0]) + 1] += 1;
        }
        intervals.sort_unstable();
        for (off, n) in intervals {
            if off != end {
                return Err(bad("overlapping or missing pack record"));
            }
            end = end
                .checked_add(36 + u64::from(n))
                .ok_or_else(|| bad("pack length overflow"))?;
        }
        let mut f = self.open_pack(dir, i)?;
        let mut magic = [0; 8];
        read(&mut f, &mut magic)?;
        if &magic != (if self.compact { COMPACT } else { MAGIC })
            || Some(f.metadata()?.len()) != end.checked_add(48)
        {
            return Err(bad("pack header or length mismatch"));
        }
        f.seek(SeekFrom::Start(end))?;
        let mut footer = [0; 48];
        read(&mut f, &mut footer)?;
        if &footer[..8] != END || footer[8..16] != count.to_le_bytes() || footer[16..] != i {
            return Err(bad("bad pack footer"));
        }
        for b in 1..257 {
            buckets[b] += buckets[b - 1]
        }
        if let Some(incoming) = &mut self.incoming {
            incoming.packs.insert(i);
            // A single incoming pack can reproduce an old pack ID exactly.
            self.pack_files
                .get_mut()
                .unwrap()
                .retain(|((id, _), _)| *id != i);
        }
        if let Some(multi) = index.as_mut() {
            multi.packs += 1;
        }
        self.segments.push(Arc::new(Segment {
            pack: i,
            buckets,
            count: count as u32,
            digest,
            record_bytes: end - 8,
        }));
        Ok(())
    }
    fn find(&self, id: &Id) -> Result<Option<Entry>> {
        let first = match &self.incoming {
            Some(incoming) if incoming.missing.contains(id) => incoming.first,
            _ => 0,
        };
        let indexed = self.multi.as_ref().map_or(0, |index| index.packs);
        let start = indexed.max(first);
        if start == self.segments.len() && indexed > 0 && first == 0 {
            return Ok(self.multi.as_ref().and_then(|m| m.find(id, &self.segments)));
        }
        let mut cache = self.cache.lock().unwrap();
        let bucket = usize::from(id[0]);
        for (index, segment) in self.segments.iter().enumerate().skip(start).rev() {
            let (mut low, mut high) = (segment.buckets[bucket], segment.buckets[bucket + 1]);
            while low < high {
                let mid = low + (high - low) / 2;
                let page = self.page(segment, mid / INDEX_PAGE as u32, &mut cache)?;
                let offset = (mid as usize % INDEX_PAGE) * 48;
                let mut r = Reader(&page[offset..offset + 48]);
                match r.id()?.cmp(id) {
                    std::cmp::Ordering::Less => low = mid + 1,
                    std::cmp::Ordering::Greater => high = mid,
                    std::cmp::Ordering::Equal => {
                        let offset = r.u64()?;
                        let stored = r.u32()?;
                        let len = r.u32()?;
                        if len == 0
                            || len as usize > self.max_chunk()
                            || stored == 0
                            || stored > len
                            || (!self.compact && stored != len)
                        {
                            return Err(bad("invalid cached index entry"));
                        }
                        return Ok(Some(Entry {
                            pack: segment.pack,
                            segment: index,
                            position: mid,
                            stored,
                            offset,
                            len,
                        }));
                    }
                }
            }
        }
        Ok(self
            .multi
            .as_ref()
            .and_then(|m| m.find(id, &self.segments))
            .filter(|e| e.segment >= first))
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
    fn open_pack(&self, dir: &Path, pack: Id) -> Result<File> {
        if dir == self.dir
            && let Some(path) = self.replacements.get(&pack)
        {
            return open_record(path);
        }
        open_record(&dir.join(format!("{}.pack", hex(&pack))))
    }
    // Keep the patch pack and its base packs open across alternating reads.
    fn pack_file(&self, pack: Id) -> Result<Arc<File>> {
        let wanted = (pack, lane());
        let mut handles = self.pack_files.lock().unwrap();
        let entry = if let Some(index) = handles.iter().position(|(key, _)| *key == wanted) {
            handles.remove(index).unwrap()
        } else {
            let file = self.open_pack(self.directory(&pack), pack)?;
            if handles.len() == OPEN_PACKS * LANES {
                handles.pop_back();
            }
            (wanted, Arc::new(file))
        };
        let file = entry.1.clone();
        handles.push_front(entry);
        Ok(file)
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
    /// The chunks that stand alone behind this one: itself, or what it builds on, which
    /// resembles it.
    fn roots(&self, mut key: Id) -> Result<Vec<Id>> {
        for _ in 0..=codec::MAX_DEPTH {
            let e = self
                .find(&key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&key))))?;
            match self.form(e)? {
                Form::Alone => return Ok(vec![key]),
                Form::Dense(bases) => return Ok(bases),
                Form::Delta(parent) => key = parent,
            }
        }
        Err(bad("delta chain exceeds its depth limit"))
    }
    /// Choose a form for a chunk whose content was at about the same place before, in old
    /// chunks of other lengths: an insertion or a removal moved it, or the cuts fell
    /// elsewhere. `near` lists those old chunks, and `tables` says what table their file
    /// was. Only the dense codec can refer to them.
    fn moved(
        &self,
        bytes: &[u8],
        near: &Near,
        table: Option<&Columns>,
        tables: Known<'_>,
        mut out: Encoded,
    ) -> Result<Encoded> {
        let lead = near.lead.map(|lead| lead as isize);
        let near = &near.chunks[..];
        // Dense chunks build on chunks that stand alone: the old chunks themselves, or what
        // those build on.
        let missing = |key: &Id| bad(format!("missing chunk {}", hex(key)));
        let mut roots = Vec::with_capacity(near.len());
        let mut held = Vec::with_capacity(near.len());
        let (from, mut at) = (lead.unwrap_or(0) as i64, 0i64);
        let to = from + bytes.len() as i64;
        for (n, (key, _)) in near.iter().enumerate() {
            let len = i64::from(self.find(key)?.ok_or_else(|| missing(key))?.len);
            // Most first: the bytes of the place that this old chunk holds.
            held.push((std::cmp::Reverse((at + len).min(to) - at.max(from)), n));
            roots.push(self.roots(*key)?);
            at += len
        }
        // Where not all of them fit, the ones to go are those behind the old chunks that
        // hold the least of the place. Taken in the order of the file, the chunk that holds
        // nearly all of it could be the one that is left out.
        held.sort();
        let mut room = self.bases_room();
        let mut chosen: Vec<(Id, u32)> = Vec::new();
        let mut direct = true;
        for &(_, n) in &held {
            direct &= roots[n][..] == [near[n].0];
            for root in &roots[n] {
                if chosen.iter().any(|(id, _)| id == root) {
                    continue;
                }
                let e = self.find(root)?.ok_or_else(|| missing(root))?;
                if chosen.len() < codec::MAX_BASES && room.take(e.len) {
                    chosen.push((*root, e.len))
                } else {
                    direct = false
                }
            }
        }
        // They stand in the order of the file, which is what `lead` counts in.
        let mut bases: Vec<(Id, u32)> = Vec::with_capacity(chosen.len());
        for root in roots.iter().flatten() {
            let found = chosen.iter().find(|(id, _)| id == root);
            if let Some(base) = found.filter(|base| !bases.contains(base)) {
                bases.push(*base)
            }
        }
        let start: usize = bases.iter().map(|(_, len)| *len as usize).sum();
        out.base_bytes = start as u64;
        out.delta = Some(false);
        if bases.is_empty() {
            out.payload = alone(bytes, table);
            return Ok(out);
        }
        // The bases and the window take more than a chunk on its way is counted for, so
        // all of this happens at a bench.
        let made = self
            .benches
            .with(self.limits.benches(), |bench| -> Result<_> {
                let mut held = Vec::with_capacity(bases.len());
                for (key, len) in &bases {
                    held.push(self.base(*key, *len)?)
                }
                // The columns of the bases, unless plain copies turn out to be enough.
                let mut columns = Vec::new();
                if let Some(table) = table {
                    for ((id, _), old) in bases.iter().zip(&held) {
                        // A base that is one of the old chunks has its place in their file.
                        let place = || {
                            let (_, start) = near.iter().find(|(key, _)| key == id)?;
                            tables().old?.shape(*start, old.len())
                        };
                        let shape = self.shape_of(*id)?.or_else(place);
                        let shape = shape.unwrap_or_else(|| table.like(old));
                        columns.push(((*id, shape), old.len()))
                    }
                }
                let row = codec::row(held);
                // Compressing against unrelated content is wasted work, so ask first
                // whether much of it will be found. Where the old chunks build on others,
                // the content has other places in the bases than in the file, and only
                // the compressor can tell.
                let alike =
                    codec::resembles_from(&row, bytes, lead) || codec::scattered(&row, bytes);
                if direct && !alike && table.is_none() {
                    return Ok(None);
                }
                // Nothing else will hold these bytes, so see that they come back.
                let checked = |made: Option<Buffer>, row: &[u8]| {
                    let made = made?;
                    let back = codec::dense_back(&made, row, bytes.len());
                    let sound = back.is_ok_and(|back| back[..] == *bytes);
                    debug_assert!(sound, "dense chunk does not decode to its input");
                    sound.then_some(made)
                };
                // Between rows that only moved, copies of whole stretches are shortest. In
                // a table that is a matter of seeing them.
                let mut plain = None;
                if table.is_none() || alike {
                    let ids: Vec<Id> = bases.iter().map(|(id, _)| *id).collect();
                    plain = checked(bench.packer.dense(&ids, &row, bytes), &row);
                }
                let Some(table) = table else {
                    return Ok(plain);
                };
                let mut stored = 0;
                for (id, _) in &bases {
                    stored += u64::from(self.find(id)?.ok_or_else(|| missing(id))?.stored)
                }
                let enough = |made: &Buffer| {
                    let made = made.len() as u64 * STRETCHES;
                    made * start as u64 <= stored * bytes.len() as u64
                };
                if plain.as_ref().is_some_and(enough) {
                    return Ok(plain);
                }
                let (mut split, mut at) = (Vec::with_capacity(columns.len()), 0);
                for ((id, shape), len) in &columns {
                    let base = &row[at..at + len];
                    let made = || Ok(Arc::new(shape.split(base).bytes));
                    let recent = &self.benches.bases;
                    split.push(recent.get(id, Some(shape), *len as u32, made)?);
                    at += len
                }
                drop(row);
                let row = codec::row(split);
                let shapes: Vec<_> = columns.into_iter().map(|(base, _)| base).collect();
                let made = bench
                    .packer
                    .table(&table.shape, &table.split, &shapes, &row);
                Ok(match (plain, checked(made, &row)) {
                    (Some(plain), Some(made)) if plain.len() <= made.len() => Some(plain),
                    (plain, made) => made.or(plain),
                })
            })?;
        let Some(made) = made else {
            out.payload = alone(bytes, table);
            return Ok(out);
        };
        // A slight record is taken as it is. Beyond that, a chunk builds on others only
        // where that takes at most half of what it takes alone: a later version of its
        // content may pay for that part again.
        let len = bytes.len();
        if made.len() > codec::slight(len) {
            let alone = alone(bytes, table);
            let most = alone.as_ref().map_or(len, |a| a.len());
            let worth = match table {
                Some(_) => codec::worth(made.len(), most),
                None => made.len() * codec::SMALL <= most,
            };
            if !worth {
                out.payload = alone;
                return Ok(out);
            }
        }
        out.payload = Some(made);
        out.delta = Some(true);
        Ok(out)
    }
    // Follow base references until one leaves room for another edge. Reading only the
    // start of each record is enough to learn its depth.
    // Also tells whether reading the base means decoding a dense chunk.
    fn shallow_base(&self, mut key: Id, len: u32, max_depth: u8) -> Result<Option<(Id, bool)>> {
        for _ in 0..=codec::MAX_DEPTH {
            let e = self
                .find(&key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&key))))?;
            if e.len != len {
                return Err(bad("manifest and index disagree on length"));
            }
            match self.form(e)? {
                Form::Delta(parent) if 1 + self.depth(parent)? >= max_depth => key = parent,
                // Its bases have other lengths, so none of them can stand in for it.
                Form::Dense(_) if max_depth < 2 => return Ok(None),
                form => return Ok(Some((key, matches!(form, Form::Dense(_))))),
            }
        }
        Err(bad("delta chain exceeds its depth limit"))
    }
    /// How many bases lie between a chunk and one that stands alone.
    fn depth(&self, mut key: Id) -> Result<u8> {
        for depth in 0..=codec::MAX_DEPTH {
            let e = self
                .find(&key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&key))))?;
            match self.form(e)? {
                Form::Alone => return Ok(depth),
                // Dense chunks build on ones that stand alone.
                Form::Dense(_) => return Ok(depth + 1),
                Form::Delta(parent) => key = parent,
            }
        }
        Err(bad("delta chain exceeds its depth limit"))
    }
    /// A chunk read from several stores: its record from one that has it, and what that
    /// builds on from wherever it is, at most `steps` records deep. A record that cannot
    /// be read in one store does not end the search: another may hold the chunk in
    /// another form.
    ///
    /// The stores of two repositories need not keep to one depth together, so the rule of
    /// the codec is not asked here. Every chunk on the way is compared with its ID.
    pub fn across(stores: &[&Store], i: Id, len: Option<u32>, steps: u8) -> Result<Buffer> {
        let mut failed = None;
        for store in stores {
            let Some(e) = store.find(&i)? else {
                continue;
            };
            if len.is_some_and(|len| len != e.len) {
                continue;
            }
            let read = || -> Result<Buffer> {
                let mut record = Buffer::new(36 + e.stored as usize);
                read_at(&*store.pack_file(e.pack)?, &mut record, e.offset)?;
                if record[..32] != i || record[32..36] != e.len.to_le_bytes() {
                    return Err(bad("invalid chunk header"));
                }
                let data = if e.stored == e.len {
                    record.skip(36);
                    record
                } else {
                    if steps == 0 {
                        return Err(bad("chunks build on each other too deeply"));
                    }
                    if matches!(record.get(36), Some(&(codec::DENSE | codec::TABLE)))
                        && !store.dense
                    {
                        return Err(bad("unsupported chunk codec"));
                    }
                    let mut room = store.max_chunk() * codec::BASE_CHUNKS;
                    // A base was compared with its ID where it was read, so the decoder
                    // is told that it stands alone.
                    let decoded = codec::decode(&record[36..], e.len, 1, |key, len, shape| {
                        let bytes = Self::across(stores, key, len, steps - 1)?;
                        room = room
                            .checked_sub(bytes.len())
                            .ok_or_else(|| bad("bases of a chunk are too long"))?;
                        let bytes = match shape {
                            Some(shape) => shape.split(&bytes).bytes,
                            None => bytes,
                        };
                        Ok((Arc::new(bytes), 0))
                    })?;
                    decoded.0
                };
                if id(b'B', &data) != i {
                    return Err(bad("chunk checksum mismatch"));
                }
                Ok(data)
            };
            match read() {
                Ok(done) => return Ok(done),
                Err(e) => failed = Some(e),
            }
        }
        Err(failed.unwrap_or_else(|| bad(format!("missing chunk {}", hex(&i)))))
    }
    /// Take over from the store of another repository the chunks of `wanted` that are not
    /// here, into new packs in `dir`. Returns the packs, and how many chunks and stored
    /// bytes they got.
    ///
    /// A record is copied as it is if all that it builds on is here, or came before it, in
    /// a form that keeps it within the depth that a reader allows. Otherwise the chunk is
    /// read from wherever its parts are and stored standing alone. No chunk is stored
    /// twice: a record must come after what it builds on, and a second copy of a chunk in
    /// a later pack would come after records that build on the first.
    ///
    /// Sealing reads every new chunk back with the packs of this store, and so checks each
    /// against its ID. After an error the new packs are removed.
    pub fn adopt(
        &mut self,
        from: &Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        // Where each chunk lies, in the order in which the records lie.
        let mut todo: Vec<Foreign> = Vec::new();
        let mut listed = std::collections::HashSet::new();
        for key in wanted {
            if self.contains(key)? || !listed.insert(*key) {
                continue;
            }
            let e = from
                .find(key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(key))))?;
            todo.push((e.segment, e.offset, e.pack, *key, e.stored, e.len))
        }
        drop(listed);
        todo.sort_unstable();
        let shares = self.limits.writing(dir);
        let lanes = Lanes::from(shares).in_order();
        let limits = (shares.workers, shares.room);
        let compact = self.compact;
        let mut writer = Writer::new(dir, tmp, self, limits, lanes);
        // How deep each new chunk is: how many others lie between it and one that stands
        // alone.
        let mut depths: std::collections::HashMap<Id, u8> = std::collections::HashMap::new();
        let mut bytes = 0u64;
        let mut pass = |writer: &mut Writer<'_>, todo: Vec<Foreign>| -> Result<Vec<Foreign>> {
            let coming: std::collections::HashSet<Id> = todo.iter().map(|item| item.3).collect();
            let mut later = Vec::new();
            crate::parallel::ordered(
                limits,
                |item: &Foreign| crate::buffer::footprint(item.4 as usize),
                |item: Foreign| {
                    let (_, offset, pack, key, stored, len) = item;
                    let mut record = Buffer::new(36 + stored as usize);
                    read_at(&*from.pack_file(pack)?, &mut record, offset)?;
                    if record[..32] != key || record[32..36] != len.to_le_bytes() {
                        return Err(bad("pack and index disagree on a chunk"));
                    }
                    record.skip(36);
                    Ok((item, record))
                },
                |(item, record)| {
                    let (_, _, _, key, stored, len) = item;
                    let form = match stored == len {
                        true => Form::Alone,
                        false => codec::form(&record[..record.len().min(codec::START)])?,
                    };
                    let bases: &[Id] = match &form {
                        Form::Alone => &[],
                        Form::Delta(base) => std::slice::from_ref(base),
                        Form::Dense(bases) => bases,
                    };
                    // What it builds on comes in this turn, further on, or in the next.
                    if bases
                        .iter()
                        .any(|base| coming.contains(base) && !depths.contains_key(base))
                    {
                        later.push(item);
                        return Ok(());
                    }
                    // How deep a chunk is on which a new one may build. None if it is not here.
                    let depth = |base: &Id| -> Result<Option<u8>> {
                        match depths.get(base) {
                            Some(depth) => Ok(Some(*depth)),
                            None if writer.store.contains(base)? => {
                                writer.store.depth(*base).map(Some)
                            }
                            None => Ok(None),
                        }
                    };
                    let fits = match &form {
                        Form::Alone => Some(0),
                        Form::Delta(base) => depth(base)?
                            .map(|depth| depth + 1)
                            .filter(|depth| *depth <= codec::MAX_DEPTH),
                        Form::Dense(bases) => {
                            let mut alone = true;
                            for base in bases {
                                alone &= depth(base)? == Some(0)
                            }
                            alone.then_some(1)
                        }
                    };
                    let (depth, payload) = match fits {
                        Some(depth) => (depth, record),
                        None => {
                            let all = [from, &*writer.store];
                            let raw = Self::across(&all, key, Some(len), FAR)?;
                            let alone = match compact {
                                true => codec::independent(&raw).unwrap_or(raw),
                                false => raw,
                            };
                            (0, alone)
                        }
                    };
                    depths.insert(key, depth);
                    bytes += payload.len() as u64;
                    writer.append(key, len, payload)
                },
                |push| todo.into_iter().try_for_each(push),
            )?;
            Ok(later)
        };
        let mut work = || -> Result<()> {
            while !todo.is_empty() {
                let before = todo.len();
                todo = pass(&mut writer, std::mem::take(&mut todo))?;
                if todo.len() == before {
                    return Err(bad("chunks build on each other in a circle"));
                }
            }
            Ok(())
        };
        let mut done = work();
        if done.is_ok() {
            done = writer.seal()
        }
        let packs = std::mem::take(&mut writer.packs);
        drop(writer);
        if let Err(e) = done {
            for pack in packs {
                for ext in ["pack", "idx"] {
                    let _ = fs::remove_file(dir.join(format!("{}.{ext}", hex(&pack))));
                }
            }
            return Err(e);
        }
        Ok((packs, depths.len() as u64, bytes))
    }
    /// The entries of the index of a pack as another repository gives it out, checked as
    /// `include` checks an index of this one: the chunk, where its record starts, and its
    /// stored and its own length. The pack itself is not looked at.
    pub(crate) fn listed(
        raw: &[u8],
        pack: Id,
        profile: Profile,
        compact: bool,
    ) -> Result<Vec<(Id, u64, u32, u32)>> {
        let longest = match profile {
            Profile::Gear => crate::pages::CDC_MAX,
            _ => BLOCK,
        };
        let kind = if compact { b'K' } else { b'I' };
        let mut r = Reader(unframe(raw, kind, Some(pack))?);
        if compact {
            r.id()?;
        }
        let count = r.u64()?;
        if count > TARGET_ENTRIES as u64 || count * 48 != r.0.len() as u64 {
            return Err(bad("invalid index size"));
        }
        let mut entries: Vec<(Id, u64, u32, u32)> = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let (object, offset, stored, len) = (r.id()?, r.u64()?, r.u32()?, r.u32()?);
            if stored == 0
                || stored > len
                || (!compact && stored != len)
                || len as usize > longest
                || entries.last().is_some_and(|last| last.0 >= object)
            {
                return Err(bad("invalid index entry"));
            }
            entries.push((object, offset, stored, len))
        }
        let mut intervals: Vec<(u64, u32)> = entries.iter().map(|e| (e.1, e.2)).collect();
        intervals.sort_unstable();
        let mut end = 8u64;
        for (offset, stored) in intervals {
            if offset != end {
                return Err(bad("overlapping or missing pack record"));
            }
            end = end
                .checked_add(36 + u64::from(stored))
                .ok_or_else(|| bad("pack length overflow"))?;
        }
        Ok(entries)
    }
    /// A store in `dir` of records as another repository holds them, each once, for
    /// `adopt` to take over from. Nothing in it is believed: no record is read back, and
    /// one may build on a chunk that is not in it. `adopt` compares with its ID whatever
    /// it takes.
    pub(crate) fn gather(
        dir: &Path,
        tmp: &Path,
        (profile, compact): (Profile, bool),
        limits: Limits,
        feed: impl FnOnce(&mut dyn FnMut(Id, u32, Buffer) -> Result<()>) -> Result<()>,
    ) -> Result<Self> {
        let mut store = Self::load(dir, &[], profile, compact)?
            .with_dense(compact)
            .limited(limits);
        let shares = limits.writing(dir);
        let lanes = Lanes::from(shares).in_order();
        let mut writer = Writer::new(dir, tmp, &mut store, (shares.workers, shares.room), lanes);
        writer.checked = false;
        let mut seen = std::collections::HashSet::new();
        let mut done = feed(&mut |key, len, payload| match seen.insert(key) {
            true => writer.append(key, len, payload),
            false => Ok(()),
        });
        if done.is_ok() {
            done = writer.seal()
        }
        drop(writer);
        match done {
            Ok(()) => Ok(store),
            Err(e) => {
                store.discard();
                Err(e)
            }
        }
    }
    /// Remove the packs of a store that `gather` made.
    pub(crate) fn discard(self) {
        let packs: Vec<Id> = self.segments.iter().map(|s| s.pack).collect();
        let dir = self.dir.clone();
        // Its files are open until it is gone.
        drop(self);
        for pack in packs {
            for ext in ["pack", "idx"] {
                let _ = fs::remove_file(dir.join(format!("{}.{ext}", hex(&pack))));
            }
        }
    }
    /// What the records of these chunks build on, without the chunks themselves.
    pub(crate) fn bases_outside(&self, wanted: &[Id]) -> Result<Vec<Id>> {
        let inside: std::collections::HashSet<Id> = wanted.iter().copied().collect();
        let mut outside = std::collections::BTreeSet::new();
        for key in wanted {
            let e = self
                .find(key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(key))))?;
            let form = self.form(e)?;
            let bases: &[Id] = match &form {
                Form::Alone => &[],
                Form::Delta(base) => std::slice::from_ref(base),
                Form::Dense(bases) => bases,
            };
            outside.extend(bases.iter().filter(|base| !inside.contains(*base)))
        }
        Ok(outside.into_iter().collect())
    }
    /// How deep each of these chunks is here: how many others lie between it and one that
    /// stands alone. None for a chunk that is not here.
    pub(crate) fn depths(&self, ids: &[Id]) -> Result<Vec<Option<u8>>> {
        let depth = |id: &Id| match self.contains(id)? {
            true => self.depth(*id).map(Some),
            false => Ok(None),
        };
        ids.iter().map(depth).collect()
    }
    /// Give the records of these chunks to a store that is elsewhere, in an order and a
    /// form in which it can append each as it comes. `known` says how deep the chunks are
    /// there that these build on and that are not among them.
    ///
    /// This is the half of `adopt` that reads. A record goes as it is if all that it
    /// builds on is there, or went before it, within the depth that a reader allows.
    /// Otherwise the chunk is read here, compared with its ID, and goes standing alone.
    pub(crate) fn offer(
        &self,
        wanted: &[Id],
        known: &std::collections::HashMap<Id, u8>,
        mut emit: impl FnMut(Id, u32, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let mut todo: Vec<Foreign> = Vec::new();
        let mut listed = std::collections::HashSet::new();
        for key in wanted {
            if !listed.insert(*key) {
                continue;
            }
            let e = self
                .find(key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(key))))?;
            todo.push((e.segment, e.offset, e.pack, *key, e.stored, e.len))
        }
        drop(listed);
        todo.sort_unstable();
        let mut depths: std::collections::HashMap<Id, u8> = std::collections::HashMap::new();
        while !todo.is_empty() {
            let coming: std::collections::HashSet<Id> = todo.iter().map(|item| item.3).collect();
            let before = todo.len();
            let mut later = Vec::new();
            for item in std::mem::take(&mut todo) {
                let (_, offset, pack, key, stored, len) = item;
                let mut record = Buffer::new(36 + stored as usize);
                read_at(&*self.pack_file(pack)?, &mut record, offset)?;
                if record[..32] != key || record[32..36] != len.to_le_bytes() {
                    return Err(bad("pack and index disagree on a chunk"));
                }
                record.skip(36);
                let form = match stored == len {
                    true => Form::Alone,
                    false => codec::form(&record[..record.len().min(codec::START)])?,
                };
                let bases: &[Id] = match &form {
                    Form::Alone => &[],
                    Form::Delta(base) => std::slice::from_ref(base),
                    Form::Dense(bases) => bases,
                };
                if bases
                    .iter()
                    .any(|base| coming.contains(base) && !depths.contains_key(base))
                {
                    later.push(item);
                    continue;
                }
                let depth = |base: &Id| depths.get(base).or_else(|| known.get(base)).copied();
                let fits = match &form {
                    Form::Alone => Some(0),
                    Form::Delta(base) => depth(base)
                        .map(|depth| depth + 1)
                        .filter(|depth| *depth <= codec::MAX_DEPTH),
                    Form::Dense(bases) => {
                        bases.iter().all(|base| depth(base) == Some(0)).then_some(1)
                    }
                };
                match fits {
                    Some(depth) => {
                        depths.insert(key, depth);
                        emit(key, len, &record)?
                    }
                    None => {
                        let raw = self.read(key, len)?;
                        let alone = match self.compact {
                            true => codec::independent(&raw).unwrap_or(raw),
                            false => raw,
                        };
                        depths.insert(key, 0);
                        emit(key, len, &alone)?
                    }
                }
            }
            if later.len() == before {
                return Err(bad("chunks build on each other in a circle"));
            }
            todo = later
        }
        Ok(())
    }
    /// Take the records that `feed` hands over into new packs in `dir`: the half of
    /// `adopt` that writes. Returns the packs, and how many chunks and stored bytes they
    /// got.
    ///
    /// Nothing is believed. A record that builds on what is not here, or too deeply, is
    /// refused, and sealing reads every new chunk back and compares it with its ID. After
    /// an error the new packs are removed.
    pub(crate) fn accept(
        &mut self,
        dir: &Path,
        tmp: &Path,
        feed: impl FnOnce(&mut dyn FnMut(Id, u32, Buffer) -> Result<()>) -> Result<()>,
    ) -> Result<(Vec<Id>, u64, u64)> {
        let shares = self.limits.writing(dir);
        let lanes = Lanes::from(shares).in_order();
        let limits = (shares.workers, shares.room);
        let longest = self.max_chunk();
        let mut writer = Writer::new(dir, tmp, self, limits, lanes);
        let mut depths: std::collections::HashMap<Id, u8> = std::collections::HashMap::new();
        let mut bytes = 0u64;
        let mut done = {
            let mut take = |key: Id, len: u32, payload: Buffer| -> Result<()> {
                if len as usize > longest || payload.len() > len as usize {
                    return Err(bad("a chunk came longer than a chunk can be"));
                }
                // No chunk is stored twice.
                if depths.contains_key(&key) || writer.store.contains(&key)? {
                    return Ok(());
                }
                let form = match payload.len() == len as usize {
                    true => Form::Alone,
                    false => codec::form(&payload[..payload.len().min(codec::START)])?,
                };
                let depth = |base: &Id| -> Result<Option<u8>> {
                    match depths.get(base) {
                        Some(depth) => Ok(Some(*depth)),
                        None if writer.store.contains(base)? => writer.store.depth(*base).map(Some),
                        None => Ok(None),
                    }
                };
                let fits = match &form {
                    Form::Alone => Some(0),
                    Form::Delta(base) => depth(base)?
                        .map(|depth| depth + 1)
                        .filter(|depth| *depth <= codec::MAX_DEPTH),
                    Form::Dense(bases) => {
                        let mut alone = true;
                        for base in bases.iter() {
                            alone &= depth(base)? == Some(0)
                        }
                        alone.then_some(1)
                    }
                };
                let Some(depth) = fits else {
                    return Err(bad(
                        "a chunk came in a form that builds on what is not here",
                    ));
                };
                depths.insert(key, depth);
                bytes += payload.len() as u64;
                writer.append(key, len, payload)
            };
            feed(&mut take)
        };
        if done.is_ok() {
            done = writer.seal()
        }
        let packs = std::mem::take(&mut writer.packs);
        drop(writer);
        if let Err(e) = done {
            for pack in packs {
                for ext in ["pack", "idx"] {
                    let _ = fs::remove_file(dir.join(format!("{}.{ext}", hex(&pack))));
                }
            }
            return Err(e);
        }
        Ok((packs, depths.len() as u64, bytes))
    }
    /// How a record is stored, from its first bytes.
    fn form(&self, e: Entry) -> Result<Form> {
        if e.stored == e.len {
            return Ok(Form::Alone);
        }
        let mut start = vec![0; (e.stored as usize).min(codec::START)];
        read_at(&*self.pack_file(e.pack)?, &mut start, e.offset + 36)?;
        codec::form(&start)
    }
    /// The shape that the record of this chunk gives for it.
    fn shape_of(&self, key: Id) -> Result<Option<Shape>> {
        let e = self
            .find(&key)?
            .ok_or_else(|| bad(format!("missing chunk {}", hex(&key))))?;
        if e.stored == e.len {
            return Ok(None);
        }
        let mut start = vec![0; (e.stored as usize).min(SHAPE)];
        read_at(&*self.pack_file(e.pack)?, &mut start, e.offset + 36)?;
        Ok(codec::shape(&start))
    }
    /// Do something that needs as much memory as a bench is counted for.
    pub fn at_bench<T>(&self, run: impl FnOnce() -> T) -> T {
        self.benches.with(self.limits.benches(), |_| run())
    }
    /// Where an old chunk has pieces of new content.
    pub fn find_in(
        &self,
        old: Old,
        samples: &Samples,
        layout: Option<&Layout>,
    ) -> Result<Vec<(u64, u64)>> {
        self.benches.with(self.limits.benches(), |_| {
            let bytes = match self.roots(old.id)?[..] == [old.id] {
                true => self.base(old.id, old.len)?,
                false => self.read_near(old.id, old.len, &self.benches.bases)?,
            };
            let shape = Tables::shape(layout, old.start, &bytes).unwrap_or(Shape::Plain);
            Ok(samples.find(old.start, &bytes, &shape, &shape.split(&bytes)))
        })
    }
    fn columns(&self, bytes: &[u8], shape: impl FnOnce() -> Option<Shape>) -> Option<Columns> {
        if !self.dense || bytes.len() < MOVED_LEAST || codec::zero(bytes) {
            return None;
        }
        let shape = shape()?;
        let split = shape.split(bytes);
        let sound = codec::rejoins(bytes, &shape, &split);
        debug_assert!(sound, "columns do not give back their chunk");
        sound.then_some(Columns { shape, split })
    }
    /// Choose a physical form for one chunk that starts at this offset of its file. Several
    /// workers may call this together. `near` names the old chunks to compare it with. It is
    /// asked only for a chunk that is new.
    pub fn encode(
        &self,
        key: &Id,
        bytes: &[u8],
        offset: u64,
        near: impl FnOnce() -> Result<Option<Near>>,
        tables: Known<'_>,
        max_depth: u8,
    ) -> Result<Encoded> {
        let mut out = Encoded::default();
        if self.contains(key)? {
            out.known = true;
            return Ok(out);
        }
        if !self.compact {
            return Ok(out);
        }
        let len = bytes.len() as u32;
        // Splitting a chunk that changed in a few bytes would be for nothing, so it waits
        // until it is asked for.
        let table =
            LazyCell::new(|| self.columns(bytes, || Tables::shape(tables().new, offset, bytes)));
        let near = match max_depth > 0 && !codec::zero(bytes) {
            true => near()?,
            false => None,
        };
        let Some(near) = near else {
            return self.same_length(bytes, None, &table, tables, max_depth, out);
        };
        if let [(base, start)] = near.chunks[..] {
            let e = self
                .find(&base)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&base))))?;
            if e.len == len {
                return self.same_length(
                    bytes,
                    Some((base, start)),
                    &table,
                    tables,
                    max_depth,
                    out,
                );
            }
        }
        if !self.dense || bytes.len() < MOVED_LEAST {
            out.payload = alone(bytes, table.as_ref());
            return Ok(out);
        }
        self.moved(bytes, &near, table.as_ref(), tables, out)
    }
    /// The form for a chunk whose base, if any, has its length and starts at this place.
    fn same_length(
        &self,
        bytes: &[u8],
        base: Option<(Id, u64)>,
        table: &LazyCell<Option<Columns>, impl FnOnce() -> Option<Columns>>,
        tables: Known<'_>,
        max_depth: u8,
        mut out: Encoded,
    ) -> Result<Encoded> {
        let len = bytes.len() as u32;
        let load = |(base, dense): (Id, bool)| -> Result<_> {
            let read = || self.whole(base, len, &self.benches.bases);
            let (old, depth) = if dense {
                self.benches.with(self.limits.benches(), |_| read())?
            } else {
                read()?
            };
            Ok((base, old, depth))
        };
        let start = base.map_or(0, |(_, start)| start);
        let base = match base {
            Some((base, _)) => self.shallow_base(base, len, max_depth)?,
            None => None,
        };
        let mut held = None;
        if let Some(base) = base
            && codec::tiny(bytes.len()).is_some()
        {
            // A tiny patch wins without compressing the chunk for comparison.
            let (base, old, depth) = held.insert(load(base)?);
            out.base_bytes = u64::from(len);
            out.payload = codec::tiny_patch(bytes, old, *base, *depth);
            if out.payload.is_some() {
                out.delta = Some(true);
                return Ok(out);
            }
        }
        out.payload = alone(bytes, table.as_ref());
        if let Some(base) = base
            && out.payload.as_ref().is_none_or(|v| v.len() > codec::BARE)
        {
            let (base, old, depth) = held.map_or_else(|| load(base), Ok)?;
            out.base_bytes = u64::from(len);
            let best = out.payload.as_ref().map_or(bytes.len(), |p| p.len());
            let delta = codec::delta(bytes, &old, base, depth, best / codec::SHORT);
            out.delta = Some(delta.is_some());
            // In a table, columns that changed or changed places can leave a patch that is
            // much longer than copies of whole columns.
            let long = delta
                .as_ref()
                .is_some_and(|d| d.len() > codec::slight(bytes.len()));
            let done = delta.is_some() && !(long && table.is_some());
            if delta.is_some() {
                out.payload = delta
            }
            if !done
                && self.dense
                && bytes.len() >= MOVED_LEAST
                && (table.is_some() || codec::resembles(&old, bytes))
            {
                // An insertion and a removal of equal length moved what lies between them,
                // or a column of a table changed.
                if depth == 0 {
                    self.benches.bases.keep(&base, &old)
                } else {
                    drop(old)
                }
                let near = Near::one(base, start);
                if !long {
                    return self.moved(bytes, &near, table.as_ref(), tables, out);
                }
                let tried = Encoded::default();
                let made = self.moved(bytes, &near, table.as_ref(), tables, tried)?;
                let len = |e: &Encoded| e.payload.as_ref().map_or(usize::MAX, |p| p.len());
                if len(&made) < len(&out) {
                    return Ok(made);
                }
            }
        }
        Ok(out)
    }
    /// Where a chunk is, which must have this length and come before this place.
    fn entry(&self, i: &Id, expected: Option<u32>, before: (usize, u64)) -> Result<Entry> {
        let e = self
            .find(i)?
            .ok_or_else(|| bad(format!("missing chunk {}", hex(i))))?;
        if expected.is_some_and(|n| n != e.len) || (e.segment, e.offset) >= before {
            return Err(bad("manifest and index disagree on length"));
        }
        Ok(e)
    }
    /// A chunk and its depth. One that was read lately is not read again.
    fn decode(
        &self,
        i: Id,
        e: Entry,
        remaining: u8,
        visit: &mut dyn FnMut(Entry),
        recent: &Recent,
    ) -> Result<(Arc<Buffer>, u8)> {
        if let Some(bytes) = recent.find(&i, e.len) {
            visit(e);
            return Ok((bytes, 0));
        }
        let (bytes, depth) = self.unpack(i, e, remaining, visit, recent)?;
        if depth == 0 {
            recent.read(&i, &bytes)
        }
        Ok((bytes, depth))
    }
    /// The same from the pack. What it builds on may have been read lately.
    fn unpack(
        &self,
        i: Id,
        e: Entry,
        remaining: u8,
        visit: &mut dyn FnMut(Entry),
        recent: &Recent,
    ) -> Result<(Arc<Buffer>, u8)> {
        let len = e.len;
        let mut record = Buffer::new(36 + e.stored as usize);
        read_at(&*self.pack_file(e.pack)?, &mut record, e.offset)?;
        if record[..32] != i || record[32..36] != len.to_le_bytes() {
            return Err(bad("invalid chunk header"));
        }
        let (data, depth) = if e.stored == len {
            record.skip(36);
            (record, 0)
        } else {
            if matches!(record.get(36), Some(&(codec::DENSE | codec::TABLE))) && !self.dense {
                return Err(bad("unsupported chunk codec"));
            }
            // A reader sets memory aside for bases of at most this length.
            let mut room = self.max_chunk() * codec::BASE_CHUNKS;
            codec::decode(&record[36..], len, remaining, |key, len, shape| {
                let base = self.entry(&key, len, (e.segment, e.offset))?;
                room = room
                    .checked_sub(base.len as usize)
                    .ok_or_else(|| bad("bases of a chunk are too long"))?;
                if len.is_some() {
                    return self.decode(key, base, remaining - 1, visit, recent);
                }
                // The others have to stand alone.
                let bytes = recent.get(&key, shape, base.len, || {
                    let bytes = match recent.find(&key, base.len) {
                        Some(bytes) => bytes,
                        None => self.unpack(key, base, 0, &mut |_| {}, recent)?.0,
                    };
                    Ok(match shape {
                        Some(shape) => Arc::new(shape.split(&bytes).bytes),
                        None => bytes,
                    })
                })?;
                visit(base);
                Ok((bytes, 0))
            })?
        };
        if id(b'B', &data) != i {
            return Err(bad("chunk checksum mismatch"));
        }
        visit(e);
        Ok((Arc::new(data), depth))
    }
    // Preserve physical order so every delta still follows its base after consolidation.
    pub fn plan(&self, marks: &Marks) -> Result<Compaction> {
        let mut groups = Vec::new();
        let mut pending = Vec::new();
        let mut dead_bytes = 0u64;
        for (index, s) in self.segments.iter().enumerate() {
            let live: u64 = marks[index].iter().map(|w| u64::from(w.count_ones())).sum();
            if live == 0 {
                dead_bytes += s.record_bytes + 48 * u64::from(s.count);
                continue;
            }
            let mut size = s.record_bytes;
            if live != u64::from(s.count) {
                let mut cache = self.cache.lock().unwrap();
                for page in 0..s.count.div_ceil(INDEX_PAGE as u32) {
                    let data = self.page(s, page, &mut cache)?;
                    for (n, entry) in data.as_chunks::<48>().0.iter().enumerate() {
                        if !marked(&marks[index], page * INDEX_PAGE as u32 + n as u32) {
                            let stored = u32::from_le_bytes(entry[40..44].try_into().unwrap());
                            size -= 36 + u64::from(stored);
                            dead_bytes += 84 + u64::from(stored);
                        }
                    }
                }
            }
            // Preserve dependency order: a delta can only follow its bases.
            // Within each run, fold adjacent packs until each older pack
            // has at least twice as many objects as the next.
            if live == u64::from(s.count) && s.record_bytes >= SETTLED {
                groups.extend(pending.drain(..).map(|group: Group| group.packs));
                groups.push(vec![index]);
            } else {
                Group::append(&mut pending, index, live, size);
            }
        }
        groups.extend(pending.into_iter().map(|group| group.packs));
        Ok(Compaction { groups, dead_bytes })
    }
    /// Whether a record builds on a chunk that no file is made of. What it builds on is
    /// then content that was forgotten, and it has to go.
    fn builds_on_orphan(&self, start: &[u8], direct: &Marks) -> Result<bool> {
        let bases = match codec::form(&start[..start.len().min(codec::START)])? {
            Form::Alone => return Ok(false),
            Form::Delta(base) => vec![base],
            Form::Dense(bases) => bases,
        };
        for base in bases {
            let e = self
                .find(&base)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&base))))?;
            if !marked(&direct[e.segment], e.position) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub fn consolidate(&self, groups: &[Vec<usize>], alive: &Live, tmp: &Path) -> Result<Vec<Id>> {
        let marks = &alive.direct;
        let mut target =
            Store::load(&self.dir, &[], self.profile, self.compact)?.limited(self.limits);
        target.dense = self.dense;
        let shares = self.limits.writing(&self.dir);
        let mut catalogue = Vec::new();
        for group in groups {
            if !alive.orphans
                && group.len() == 1
                && marks[group[0]].iter().map(|w| w.count_ones()).sum::<u32>()
                    == self.segments[group[0]].count
            {
                let key = self.segments[group[0]].pack;
                target.include(&self.dir, key)?;
                catalogue.push(key);
                continue;
            }
            let threads = shares.workers;
            let lanes = Lanes::from(shares).in_order();
            let mut writer =
                Writer::new(&self.dir, tmp, &mut target, (threads, shares.room), lanes);
            for &index in group {
                let seg = &self.segments[index];
                let mut live = Vec::new();
                {
                    let mut cache = self.cache.lock().unwrap();
                    for page in 0..seg.count.div_ceil(INDEX_PAGE as u32) {
                        let data = self.page(seg, page, &mut cache)?;
                        for (n, entry) in data.as_chunks::<48>().0.iter().enumerate() {
                            if marked(&marks[index], page * INDEX_PAGE as u32 + n as u32) {
                                let mut r = Reader(entry);
                                let (key, offset) = (r.id()?, r.u64()?);
                                live.push((offset, key, r.u32()?, r.u32()?));
                            }
                        }
                    }
                }
                live.sort_unstable();
                crate::parallel::ordered(
                    (threads, shares.room),
                    |(_, _, stored, _)| crate::buffer::footprint(*stored as usize),
                    |(offset, key, stored, len): (u64, Id, u32, u32)| {
                        let mut record = Buffer::new(36 + stored as usize);
                        read_at(&*self.pack_file(seg.pack)?, &mut record, offset)?;
                        if record[..32] != key || record[32..36] != len.to_le_bytes() {
                            return Err(bad("pack/index mismatch during compaction"));
                        }
                        record.skip(36);
                        if alive.orphans
                            && stored != len
                            && self.builds_on_orphan(&record, marks)?
                        {
                            // It stands alone from here on.
                            let raw = self.read(key, len)?;
                            let alone = codec::independent(&raw).unwrap_or(raw);
                            return Ok((key, len, alone));
                        }
                        Ok((key, len, record))
                    },
                    |(key, len, payload)| writer.append(key, len, payload),
                    |push| live.into_iter().try_for_each(push),
                )?;
            }
            writer.seal()?;
            catalogue.extend_from_slice(&writer.packs);
        }
        // The caller loads and verifies the complete catalogue before publishing it.
        Ok(catalogue)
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
/// A trial repair keeps the original indexes. Every record must fit back in
/// its old place and a compact pack must have exactly its original checksum.
#[derive(Default)]
pub(crate) struct Repairs(BTreeMap<Id, Replacement>);
struct Replacement {
    file: File,
    path: Temporary,
}
struct Temporary(PathBuf);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}
impl Replacement {
    fn copy(mut source: File, tmp: &Path) -> Result<Self> {
        let path = tmp.join(unique());
        let file = File::create_new(&path)?;
        let mut copy = Self {
            file,
            path: Temporary(path),
        };
        let mut buffer = Buffer::new(1 << 20);
        loop {
            let n = source.read(&mut buffer)?;
            if n == 0 {
                return Ok(copy);
            }
            crate::watch::read(n)?;
            copy.file.write_all(&buffer[..n])?;
        }
    }
}
impl Repairs {
    pub fn receiving(&self, store: &Store, dir: &Path, wanted: &[Id]) -> Store {
        let mut view = store.share();
        for (&id, copy) in &self.0 {
            view.replacements.insert(id, copy.path.0.clone());
        }
        view.incoming = Some(Box::new(Incoming {
            first: view.segments.len(),
            missing: wanted.iter().copied().collect(),
            dir: dir.to_owned(),
            packs: BTreeSet::new(),
        }));
        view
    }
    // Even the tag and base ID may be damaged. They are only hints. The
    // original pack checksum decides whether the proposed encoding is right.
    fn compressed(
        store: &Store,
        entry: Entry,
        bytes: &[u8],
        shape: impl FnOnce() -> Option<Shape>,
    ) -> Result<Option<Buffer>> {
        let delta = || -> Result<Option<Buffer>> {
            let Form::Delta(base) = store.form(entry)? else {
                return Ok(None);
            };
            store.entry(&base, Some(entry.len), (entry.segment, entry.offset))?;
            let (old, depth) = store.whole(base, entry.len, &Recent::default())?;
            Ok(codec::delta(bytes, &old, base, depth, bytes.len()))
        };
        let fits = |data: &Buffer| data.len() == entry.stored as usize;
        match delta() {
            Ok(Some(data)) if fits(&data) => return Ok(Some(data)),
            Err(e) if e.kind() != crate::ErrorKind::Integrity => return Err(e),
            _ => {}
        }
        if let Some(table) = store.columns(bytes, shape)
            && let Some(data) = alone(bytes, Some(&table)).filter(fits)
        {
            return Ok(Some(data));
        }
        Ok(codec::independent(bytes).filter(fits))
    }
    /// A copy from another repository may have been packed another way.
    /// Use its record when it fits, or try the local encoding of the same bytes.
    pub fn take(
        &mut self,
        store: &Store,
        tmp: &Path,
        incoming: &Store,
        key: Id,
        len: u32,
    ) -> Result<()> {
        let entry = store.entry(&key, Some(len), (store.segments.len(), 0))?;
        let other = incoming.entry(&key, Some(len), (incoming.segments.len(), 0))?;
        if entry.stored == other.stored {
            // The receiver checked this record against its ID when sealing the
            // pack. The trial checks it again with the local bases and index.
            let mut bytes = Buffer::new(other.stored as usize);
            crate::watch::read(bytes.len())?;
            read_at(
                &*incoming.pack_file(other.pack)?,
                &mut bytes,
                other.offset + 36,
            )?;
            return self.write(store, tmp, entry, key, &bytes);
        }
        let bytes = incoming.read(key, len)?;
        self.supply(store, tmp, key, &bytes, || Tables::shape(None, 0, &bytes))
            .map(drop)
    }
    /// The caller has hashed these bytes and found a damaged chunk with that ID.
    /// Return false if only the header could be restored. A remote may still
    /// have the original payload, for example a patch whose base ID was lost.
    pub fn supply(
        &mut self,
        store: &Store,
        tmp: &Path,
        key: Id,
        bytes: &[u8],
        shape: impl FnOnce() -> Option<Shape>,
    ) -> Result<bool> {
        let entry = store.entry(&key, Some(bytes.len() as u32), (store.segments.len(), 0))?;
        let encoded;
        let payload = if entry.stored == entry.len {
            bytes
        } else {
            encoded = Self::compressed(store, entry, bytes, shape)?;
            // A damaged header or base alone can make a sound payload unreadable.
            encoded.as_deref().unwrap_or_default()
        };
        self.write(store, tmp, entry, key, payload)?;
        Ok(!payload.is_empty())
    }
    fn write(
        &mut self,
        store: &Store,
        tmp: &Path,
        entry: Entry,
        key: Id,
        payload: &[u8],
    ) -> Result<()> {
        let copy = match self.0.entry(entry.pack) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                let source = store.open_pack(&store.dir, entry.pack)?;
                e.insert(Replacement::copy(source, tmp)?)
            }
        };
        copy.file.seek(SeekFrom::Start(entry.offset))?;
        copy.file.write_all(&key)?;
        copy.file.write_all(&entry.len.to_le_bytes())?;
        copy.file.write_all(payload)?;
        Ok(())
    }
    pub fn install(self, store: Store, check: impl FnOnce(&Store) -> Result<()>) -> Result<()> {
        if self.0.is_empty() {
            return Err(bad(
                "no matching working bytes could restore the damaged records",
            ));
        }
        let mut trial = Store::load(&store.dir, &[], store.profile, store.compact)?
            .with_dense(store.dense)
            .limited(store.limits);
        let mut ready = BTreeMap::new();
        for (id, copy) in self.0 {
            copy.file.sync_all()?;
            trial.replacements.insert(id, copy.path.0.clone());
            ready.insert(id, copy.path);
        }
        for segment in &store.segments {
            trial.include(&store.dir, segment.pack)?;
        }
        let dir = store.dir.clone();
        drop(store);
        check(&trial)?;
        drop(trial);
        crate::watch::check()?;
        io_fault("repair-install")?;
        // Each rename restores one original pack. An interruption needs no
        // rollback and the remaining packs can be repaired on the next run.
        for (id, copy) in ready {
            let path = dir.join(format!("{}.pack", hex(&id)));
            rename_entry(&copy.0, &path, true)?;
            stop("repair-renamed");
        }
        sync_dir(&dir)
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
impl Encoded {
    /// A chunk that the history already holds.
    pub fn known() -> Self {
        Self {
            known: true,
            ..Self::default()
        }
    }
}
/// Offset, stored length and logical length of each chunk in a pack.
type Entries = BTreeMap<Id, (u64, u32, u32)>;
struct Pending {
    path: PathBuf,
    sink: Sink,
    entries: Entries,
    end: u64,
}
/// How a writer spreads new chunks over packs that it fills side by side.
#[derive(Clone, Copy)]
pub struct Lanes {
    /// Packs open at once.
    pub most: usize,
    /// Bytes to store before opening another pack, so that small commits make only one.
    pub after: u64,
    /// Bytes to put in one pack before moving to the next.
    pub stripe: u64,
    /// Whether the drive takes scattered requests as fast as long sequential ones.
    pub scattered: bool,
    /// Parts of each pack that may be on their way to the drive.
    pub parts: usize,
}
impl From<Shares> for Lanes {
    fn from(shares: Shares) -> Self {
        Self {
            most: shares.lanes,
            after: 32 << 20,
            stripe: crate::sink::PART as u64,
            scattered: shares.scattered,
            parts: shares.parts,
        }
    }
}
impl Lanes {
    /// Keep the order of the records, which compaction relies on.
    pub fn in_order(self) -> Self {
        Self { most: 1, ..self }
    }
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
impl<'a> Writer<'a> {
    pub fn new(
        dir: &'a Path,
        tmp: &'a Path,
        store: &'a mut Store,
        (threads, room): (usize, usize),
        lanes: Lanes,
    ) -> Self {
        Self {
            dir,
            tmp,
            store,
            lanes,
            active: Vec::new(),
            turn: 0,
            given: 0,
            since: 0,
            packs: Vec::new(),
            payload: 0,
            base_bytes: 0,
            reused_history: 0,
            reused_pending: 0,
            threads,
            room,
            checked: true,
        }
    }
    pub fn add(&mut self, key: Id, bytes: Buffer, encoded: Encoded) -> Result<()> {
        self.base_bytes += encoded.base_bytes;
        if encoded.known {
            self.reused_history += bytes.len() as u64;
            return Ok(());
        }
        // Another path or an earlier chunk of this commit may have stored it meanwhile.
        if self.active.iter().any(|p| p.entries.contains_key(&key))
            || !self.packs.is_empty() && self.store.contains(&key)?
        {
            self.reused_pending += bytes.len() as u64;
            return Ok(());
        }
        let len = bytes.len() as u32;
        self.append(key, len, encoded.payload.unwrap_or(bytes))
    }
    fn append(&mut self, key: Id, len: u32, payload: Buffer) -> Result<()> {
        self.choose()?;
        let stored = payload.len() as u32;
        let size = 36 + u64::from(stored);
        let p = &mut self.active[self.turn];
        p.entries.insert(key, (p.end, stored, len));
        let mut head = [0; crate::buffer::HEAD];
        head[..32].copy_from_slice(&key);
        head[32..].copy_from_slice(&len.to_le_bytes());
        io_fault("pack-write")?;
        p.sink.push(&head, payload)?;
        p.end += size;
        let full = p.end >= TARGET || p.entries.len() >= TARGET_ENTRIES;
        self.given += size;
        self.since += size;
        self.payload += u64::from(stored);
        if full {
            let p = self.active.remove(self.turn);
            self.turn = 0;
            self.given = 0;
            self.complete(vec![p])?;
        }
        Ok(())
    }
    /// Pick the pack for the next record and open one if needed.
    fn choose(&mut self) -> Result<()> {
        let open = self.active.len();
        if open == 0 || open < self.lanes.most && self.since >= self.lanes.after {
            let path = self.tmp.join(unique());
            let mut file = File::create_new(&path)?;
            file.write_all(if self.store.compact { COMPACT } else { MAGIC })?;
            self.active.push(Pending {
                sink: Sink::new(
                    file,
                    &path,
                    self.store.compact,
                    !self.lanes.scattered,
                    self.lanes.parts,
                ),
                path,
                entries: BTreeMap::new(),
                end: 8,
            });
            (self.turn, self.given, self.since) = (open, 0, 0);
        } else if self.given >= self.lanes.stripe {
            (self.turn, self.given) = ((self.turn + 1) % open, 0);
        }
        Ok(())
    }
    /// Whether sealing has work to do that other writes to the drive would not slow down.
    pub fn seals_alongside(&self) -> bool {
        self.lanes.scattered && !self.active.is_empty()
    }
    /// Complete and check every open pack.
    pub fn seal(&mut self) -> Result<()> {
        let open = std::mem::take(&mut self.active);
        self.complete(open)
    }
    fn complete(&mut self, mut packs: Vec<Pending>) -> Result<()> {
        let (dir, compact) = (self.dir, self.store.compact);
        let finished = if packs.len() == 1 {
            vec![packs.remove(0).finish(dir, compact)]
        } else {
            std::thread::scope(|scope| {
                let threads: Vec<_> = packs
                    .into_iter()
                    .map(|p| scope.spawn(move || p.finish(dir, compact)))
                    .collect();
                threads
                    .into_iter()
                    .map(|t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                    .collect()
            })
        };
        let finished = finished.into_iter().collect::<Result<Vec<_>>>()?;
        let mut written = Vec::new();
        for (key, entries) in &finished {
            self.store.include(dir, *key)?;
            let start = written.len();
            written.extend(
                entries
                    .iter()
                    .map(|(&object, &(offset, _, len))| (offset, object, len)),
            );
            written[start..].sort_unstable();
        }
        // Known before they are checked: whoever removes packs after an error finds them.
        self.packs.extend(finished.iter().map(|(key, _)| *key));
        if !self.checked {
            return Ok(());
        }
        let store = &*self.store;
        let (recent, limits) = store.shared((self.threads, self.room));
        crate::parallel::ordered(
            limits,
            |&(_, _, len)| store.cost(len as usize),
            |(_, object, len)| store.read_near(object, len, &recent).map(drop),
            |()| Ok(()),
            |push| written.into_iter().try_for_each(push),
        )
    }
}
impl Pending {
    /// Write the rest and publish the pack with its index. A failure removes the file.
    fn finish(self, dir: &Path, compact: bool) -> Result<(Id, Entries)> {
        let Self {
            path,
            sink,
            entries,
            ..
        } = self;
        let published = sink
            .finish()
            .and_then(|(file, digest)| publish_pack(dir, compact, file, digest, &path, &entries));
        if published.is_err() {
            let _ = fs::remove_file(&path);
        }
        Ok((published?, entries))
    }
}
fn publish_pack(
    dir: &Path,
    compact: bool,
    mut file: File,
    digest: Option<blake3::Hash>,
    temporary: &Path,
    entries: &Entries,
) -> Result<Id> {
    let count = (entries.len() as u64).to_le_bytes();
    let mut index = Vec::new();
    if let Some(digest) = digest {
        index.extend(digest.as_bytes())
    }
    index.extend(count);
    for (key, (offset, stored, len)) in entries {
        index.extend(key);
        index.extend(offset.to_le_bytes());
        index.extend(stored.to_le_bytes());
        index.extend(len.to_le_bytes());
    }
    let kind = if compact { b'K' } else { b'I' };
    let key = id(kind, &index);
    file.write_all(&[&END[..], &count, &key].concat())?;
    file.sync_all()?;
    drop(file);
    let path = dir.join(format!("{}.pack", hex(&key)));
    if path.try_exists()? {
        fs::remove_file(temporary)?
    } else {
        rename_entry(temporary, &path, false)?
    }
    publish(
        &dir.join(format!("{}.idx", hex(&key))),
        &frame(kind, &index)?,
    )?;
    Ok(key)
}
impl Drop for Writer<'_> {
    fn drop(&mut self) {
        for p in self.active.drain(..) {
            drop(p.sink);
            let _ = fs::remove_file(p.path);
        }
    }
}
