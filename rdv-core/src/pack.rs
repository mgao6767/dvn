use crate::{
    Limits, Profile, Result, bad,
    buffer::Buffer,
    codec::{self, Form},
    format::*,
    limits::{Shares, chunk_cost},
    sink::Sink,
    table::{Shape, Split, layout::Layout},
    tree,
};
use std::{
    cell::LazyCell,
    collections::{BTreeMap, VecDeque},
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex},
};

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
    /// Old chunks that were decoded last, the latest at the end. Neighbouring new chunks
    /// build on the same ones.
    bases: Mutex<VecDeque<(Id, Base)>>,
}
/// An old chunk. Whoever needs it first decodes it, and others wait for that.
type Base = Arc<Mutex<Option<Arc<Buffer>>>>;
/// Memory that one bench may take: the bases as they are read and once more in a row, the
/// result, a copy to compare and the tables, and its share of the bases that are kept. As
/// elsewhere, this assumes chunks of the usual length, and bases that are about two of them
/// together. A table also holds its columns, their bases one by one and an index of the
/// fields.
pub(crate) const BENCH: usize = (10 + KEPT) * crate::buffer::USUAL + codec::FAR_WORK;
/// Bases of the usual length that are kept for each bench.
const KEPT: usize = 2;
impl Benches {
    /// The place for a base, among as many as take at most `room` bytes.
    fn base(&self, key: Id, len: usize, room: usize) -> Base {
        let mut bases = self.bases.lock().unwrap();
        let found = bases.iter().position(|(id, _)| *id == key);
        let base = found.and_then(|n| bases.remove(n));
        let base = base.map_or_else(Base::default, |(_, base)| base);
        // One that is not kept is still good for whoever holds it.
        if crate::buffer::footprint(len) <= room {
            bases.push_back((key, base.clone()));
        }
        base
    }
    /// Let go of the oldest bases beyond this many bytes.
    fn trim(&self, room: usize) {
        let mut bases = self.bases.lock().unwrap();
        let mut held = 0;
        // One that is being decoded counts once it is there.
        let size = |base: &Base| {
            let bytes = base.try_lock().ok();
            bytes
                .and_then(|b| b.as_ref().map(|b| b.capacity()))
                .unwrap_or(0)
        };
        let keep = bases.iter().rev().take_while(|(_, base)| {
            held += size(base);
            held <= room
        });
        let old = bases.len() - keep.count();
        bases.drain(..old);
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

/// Chunks that stand alone and that one reader held last, the latest at the end. Neighbours
/// build on the same ones, and so do two versions of a file. Every one of them was checked
/// against its ID when it was read.
#[derive(Default)]
pub(crate) struct Recent {
    held: VecDeque<(Id, Arc<Buffer>)>,
    /// Memory that all of them may take.
    room: usize,
}
#[cfg(test)]
impl Recent {
    pub fn count(&self) -> usize {
        self.held.len()
    }
    pub fn fits(&self) -> bool {
        self.held.iter().map(|(_, b)| b.capacity()).sum::<usize>() <= self.room
    }
}
impl Recent {
    fn get(&mut self, key: &Id, len: u32) -> Option<Arc<Buffer>> {
        let same = |(id, bytes): &(Id, Arc<Buffer>)| id == key && bytes.len() == len as usize;
        let found = self.held.iter().rposition(same)?;
        let entry = self.held.remove(found)?;
        let bytes = entry.1.clone();
        self.held.push_back(entry);
        Some(bytes)
    }
    fn put(&mut self, key: Id, bytes: &Arc<Buffer>) {
        if bytes.capacity() > self.room {
            return;
        }
        let mut held: usize = self.held.iter().map(|(_, b)| b.capacity()).sum();
        while held + bytes.capacity() > self.room
            && let Some((_, oldest)) = self.held.pop_front()
        {
            held -= oldest.capacity()
        }
        self.held.push_back((key, bytes.clone()))
    }
}

/// What is known about the tables in both versions of a file.
#[derive(Clone, Copy, Default)]
pub(crate) struct Tables<'a> {
    pub new: Option<&'a Layout>,
    pub old: Option<&'a Layout>,
}
/// Finds out about them when first asked, which must not happen at a bench: it reads old
/// chunks, and that may take one.
pub(crate) type Known<'a> = &'a (dyn Fn() -> Tables<'a> + Sync);
impl Tables<'_> {
    /// The shape of a chunk: what the layout of its file says, or else what the bytes
    /// look like.
    fn shape(layout: Option<&Layout>, offset: u64, bytes: &[u8]) -> Option<Shape> {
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
const STRETCHES: u64 = 16;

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
pub type Marks = Vec<Vec<u64>>;
pub struct Compaction {
    pub groups: Vec<Vec<usize>>,
    pub dead_bytes: u64,
}
fn marked(words: &[u64], index: u32) -> bool {
    words[(index / 64) as usize] & (1u64 << (index % 64)) != 0
}
pub struct Store {
    dir: PathBuf,
    segments: Vec<Arc<Segment>>,
    cache: Mutex<IndexCache>,
    pack_files: Mutex<VecDeque<Handle>>,
    profile: Profile,
    compact: bool,
    /// Whether records may use the dense codec.
    dense: bool,
    limits: Limits,
    benches: Arc<Benches>,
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
        let mut s = Self {
            dir: dir.to_owned(),
            segments: Vec::new(),
            cache: Mutex::default(),
            pack_files: Mutex::default(),
            compact,
            dense: false,
            profile,
            limits: Limits::default(),
            benches: Arc::default(),
        };
        for &i in packs {
            s.include(dir, i)?
        }
        Ok(s)
    }
    /// Keep to these limits instead of the defaults.
    pub fn limited(self, limits: Limits) -> Self {
        Self { limits, ..self }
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
    /// Room for chunks that a reader keeps while it has set `base_cost` aside twice, which
    /// a job does that holds two chunks or reads two versions. It decodes one chunk at a
    /// time, and that takes only half of it.
    pub fn recent(&self) -> Recent {
        Recent {
            held: VecDeque::new(),
            room: self.base_cost().saturating_sub(codec::READ),
        }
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
    fn page(&self, segment: &Segment, page: u32, cache: &mut IndexCache) -> Result<Arc<[u8]>> {
        let most = self.limits.index_pages(INDEX_PAGE * 48);
        segment.page(&self.dir, page, cache, most)
    }
    fn include(&mut self, dir: &Path, i: Id) -> Result<()> {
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
        for _ in 0..count {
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
        let mut f = open_record(&dir.join(format!("{}.pack", hex(&i))))?;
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
        let mut cache = self.cache.lock().unwrap();
        let bucket = usize::from(id[0]);
        for (index, segment) in self.segments.iter().enumerate().rev() {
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
        Ok(None)
    }
    pub fn profile(&self) -> Profile {
        self.profile
    }
    pub fn contains(&self, i: &Id) -> Result<bool> {
        Ok(self.find(i)?.is_some())
    }
    pub fn verification_map(&self) -> Marks {
        self.segments
            .iter()
            .map(|s| vec![0; s.count.div_ceil(64) as usize])
            .collect()
    }
    /// Whether a chunk still needs checking. Its index entry is checked here.
    pub fn unverified(&self, id: Id, len: u32, marks: &Marks) -> Result<bool> {
        let entry = self
            .find(&id)?
            .ok_or_else(|| bad(format!("missing chunk {}", hex(&id))))?;
        if len != entry.len {
            return Err(bad("manifest and index disagree on length"));
        }
        Ok(!marked(&marks[entry.segment], entry.position))
    }
    /// Check a chunk with its bases, and list the position of every record involved.
    pub fn verify_chunk(&self, id: Id, len: u32) -> Result<Vec<(usize, u32)>> {
        crate::watch::read(len as usize)?;
        let mut seen = Vec::with_capacity(1);
        let end = (self.segments.len(), 0);
        let mut visit = |e: Entry| seen.push((e.segment, e.position));
        self.decode(
            id,
            Some(len),
            end,
            codec::MAX_DEPTH,
            &mut visit,
            &mut Recent::default(),
        )?;
        Ok(seen)
    }
    pub fn read(&self, i: Id, len: u32) -> Result<Buffer> {
        Ok(codec::own(self.read_near(
            i,
            len,
            &mut Recent::default(),
        )?))
    }
    /// The same for a reader that keeps what it held last.
    pub fn read_near(&self, i: Id, len: u32, recent: &mut Recent) -> Result<Arc<Buffer>> {
        crate::watch::read(len as usize)?;
        let end = (self.segments.len(), 0);
        let most = codec::MAX_DEPTH;
        Ok(self.decode(i, Some(len), end, most, &mut |_| {}, recent)?.0)
    }
    /// An old chunk that stands alone, which other new chunks probably need as well.
    fn base(&self, key: Id, len: u32) -> Result<Arc<Buffer>> {
        let room = self.limits.benches() * KEPT * crate::buffer::USUAL;
        let place = self.benches.base(key, len as usize, room);
        let mut held = place.lock().unwrap();
        if let Some(bytes) = &*held {
            return Ok(bytes.clone());
        }
        let end = (self.segments.len(), 0);
        let alone = &mut Recent::default();
        let (bytes, depth) = self.decode(key, Some(len), end, 0, &mut |_| {}, alone)?;
        if depth != 0 {
            return Err(bad("inconsistent delta base"));
        }
        *held = Some(bytes.clone());
        drop(held);
        self.benches.trim(room);
        Ok(bytes)
    }
    /// Keep an old chunk that stands alone and was decoded already.
    fn keep(&self, key: Id, bytes: Arc<Buffer>) {
        let room = self.limits.benches() * KEPT * crate::buffer::USUAL;
        let place = self.benches.base(key, bytes.len(), room);
        if let Ok(mut held) = place.try_lock() {
            held.get_or_insert(bytes);
        }
        self.benches.trim(room)
    }
    // Keep the patch pack and its base packs open across alternating reads.
    fn pack_file(&self, pack: Id) -> Result<Arc<File>> {
        let wanted = (pack, lane());
        let mut handles = self.pack_files.lock().unwrap();
        let entry = if let Some(index) = handles.iter().position(|(key, _)| *key == wanted) {
            handles.remove(index).unwrap()
        } else {
            let file = open_record(&self.dir.join(format!("{}.pack", hex(&pack))))?;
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
            segments: self.segments.clone(),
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
    /// elsewhere. `near` lists those old chunks in file order, and `lead` says how far
    /// into them the content is expected to start. `was` says where the first of them
    /// starts, and what table that file was. Only the dense codec can refer to them.
    fn moved(
        &self,
        bytes: &[u8],
        near: &[Id],
        lead: Option<isize>,
        table: Option<&Columns>,
        was: (u64, Known<'_>),
        mut out: Encoded,
    ) -> Result<Encoded> {
        // Dense chunks build on chunks that stand alone: the old chunks themselves, or what
        // those build on.
        let missing = |key: &Id| bad(format!("missing chunk {}", hex(key)));
        let mut roots = Vec::with_capacity(near.len());
        let mut held = Vec::with_capacity(near.len());
        let mut starts = Vec::with_capacity(near.len());
        let (from, mut at) = (lead.unwrap_or(0) as i64, 0i64);
        let to = from + bytes.len() as i64;
        for (n, key) in near.iter().enumerate() {
            let len = i64::from(self.find(key)?.ok_or_else(|| missing(key))?.len);
            // Most first: the bytes of the place that this old chunk holds.
            held.push((std::cmp::Reverse((at + len).min(to) - at.max(from)), n));
            roots.push(self.roots(*key)?);
            starts.push(at as u64);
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
            direct &= roots[n][..] == [near[n]];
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
                            let n = near.iter().position(|key| key == id)?;
                            was.1().old?.shape(was.0 + starts[n], old.len())
                        };
                        let shape = self.shape_of(*id)?.or_else(place);
                        let shape = shape.unwrap_or_else(|| table.like(old));
                        columns.push(((*id, shape), old.len()))
                    }
                }
                let row = match &held[..] {
                    [one] => one.clone(),
                    _ => Arc::new(codec::joined(&held)),
                };
                drop(held);
                // Compressing against unrelated content is wasted work, so ask first
                // whether much of it will be found. Where the old chunks build on others,
                // the content has other places in the bases than in the file, and only
                // the compressor can tell.
                let alike = codec::resembles_from(&row, bytes, lead);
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
                for ((_, shape), len) in &columns {
                    split.push(shape.split(&row[at..at + len]).bytes);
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
    /// Where in the old file a chunk of a table started, if the old chunk that was picked
    /// for this shows it.
    fn place(
        &self,
        near: &crate::reuse::Near,
        bytes: &[u8],
        table: &Columns,
        layout: Option<&Layout>,
    ) -> Result<Option<u64>> {
        let Some(check) = &near.check else {
            return Ok(None);
        };
        let start = check.start;
        self.benches.with(self.limits.benches(), |_| {
            let old = match self.roots(check.id)?[..] == [check.id] {
                true => self.base(check.id, check.len)?,
                false => Arc::new(self.read(check.id, check.len)?),
            };
            let Some(shape) = Tables::shape(layout, start, &old) else {
                return Ok(None);
            };
            let split = shape.split(&old);
            let by = crate::table::moved(
                check.ratio,
                (bytes, &table.shape, &table.split),
                (&old, &shape, &split),
            );
            Ok(by.and_then(|by| start.checked_add_signed(by)))
        })
    }
    /// Choose a physical form for one chunk. Several workers may call this together.
    /// A base from `place` was not at the same place in the file.
    pub fn encode(
        &self,
        key: &Id,
        bytes: &[u8],
        base: Option<Id>,
        place: crate::reuse::Place<'_>,
        tables: Known<'_>,
        max_depth: u8,
    ) -> Result<Encoded> {
        let near = place.near;
        let mut out = Encoded::default();
        if self.contains(key)? {
            out.known = true;
            return Ok(out);
        }
        if !self.compact {
            return Ok(out);
        }
        let base = base.filter(|_| max_depth > 0 && !codec::zero(bytes));
        let len = bytes.len() as u32;
        // Splitting a chunk that changed in a few bytes would be for nothing, so it waits
        // until it is asked for.
        let table = LazyCell::new(|| {
            if !self.dense || bytes.len() < MOVED_LEAST || codec::zero(bytes) {
                return None;
            }
            let shape = Tables::shape(tables().new, place.offset, bytes)?;
            let split = shape.split(bytes);
            let sound = codec::rejoins(bytes, &shape, &split);
            debug_assert!(sound, "columns do not give back their chunk");
            sound.then_some(Columns { shape, split })
        });
        // A base from the same place in the file started where this chunk does.
        let start = near.map_or(place.old.unwrap_or(place.offset), |near| near.start);
        let was = (start, tables);
        let Some(candidate) = base else {
            return self.same_length(bytes, None, &table, was, max_depth, out);
        };
        let e = self
            .find(&candidate)?
            .ok_or_else(|| bad(format!("missing chunk {}", hex(&candidate))))?;
        if near.is_none() && e.len == len {
            return self.same_length(bytes, base, &table, was, max_depth, out);
        }
        // A base from another place or of another length is a guess. The caller counts
        // those from another place apart from the bases at the same place.
        if !self.dense || bytes.len() < MOVED_LEAST {
            out.payload = alone(bytes, table.as_ref());
            return Ok(out);
        }
        let single = [candidate];
        let (ids, lead) = match near {
            Some(near) => (&near.ids[..], Some(near.lead as isize)),
            None => (&single[..], None),
        };
        let mut out = if ids.len() == 1 && e.len == len {
            self.same_length(bytes, base, &table, was, max_depth, out)?
        } else {
            self.moved(bytes, ids, lead, table.as_ref(), was, out)?
        };
        if let Some(near) = near {
            out.guess = out.delta.take();
            if near.check.is_some()
                && let Some(table) = table.as_ref()
            {
                out.place = self.place(near, bytes, table, tables().old)?
            }
        }
        Ok(out)
    }
    /// The form for a chunk whose base, if any, has its length.
    fn same_length(
        &self,
        bytes: &[u8],
        base: Option<Id>,
        table: &LazyCell<Option<Columns>, impl FnOnce() -> Option<Columns>>,
        was: (u64, Known<'_>),
        max_depth: u8,
        mut out: Encoded,
    ) -> Result<Encoded> {
        let len = bytes.len() as u32;
        let load = |(base, dense): (Id, bool)| -> Result<_> {
            let end = (self.segments.len(), 0);
            let read = || {
                let (most, alone) = (codec::MAX_DEPTH, &mut Recent::default());
                self.decode(base, Some(len), end, most, &mut |_| {}, alone)
            };
            let (old, depth) = if dense {
                self.benches.with(self.limits.benches(), |_| read())?
            } else {
                read()?
            };
            Ok((base, old, depth))
        };
        let base = match base {
            Some(base) => self.shallow_base(base, len, max_depth)?,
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
            if delta.is_some() {
                out.payload = delta
            } else if self.dense
                && bytes.len() >= MOVED_LEAST
                && (table.is_some() || codec::resembles(&old, bytes))
            {
                // An insertion and a removal of equal length moved what lies between them,
                // or a column of a table changed.
                if depth == 0 {
                    self.keep(base, old)
                } else {
                    drop(old)
                }
                return self.moved(bytes, &[base], None, table.as_ref(), was, out);
            }
        }
        Ok(out)
    }
    /// A chunk and its depth. One that is found among the recent ones is not read again, and
    /// the index still has to say that it is where a base may be.
    fn decode(
        &self,
        i: Id,
        expected: Option<u32>,
        before: (usize, u64),
        remaining: u8,
        visit: &mut impl FnMut(Entry),
        recent: &mut Recent,
    ) -> Result<(Arc<Buffer>, u8)> {
        let e = self
            .find(&i)?
            .ok_or_else(|| bad(format!("missing chunk {}", hex(&i))))?;
        let len = e.len;
        if expected.is_some_and(|n| n != len) || (e.segment, e.offset) >= before {
            return Err(bad("manifest and index disagree on length"));
        }
        if let Some(bytes) = recent.get(&i, len) {
            visit(e);
            return Ok((bytes, 0));
        }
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
            codec::decode(&record[36..], len, remaining, |base, len| {
                let before = (e.segment, e.offset);
                let found = self.decode(base, len, before, remaining - 1, visit, recent)?;
                room = room
                    .checked_sub(found.0.len())
                    .ok_or_else(|| bad("bases of a chunk are too long"))?;
                Ok(found)
            })?
        };
        if id(b'B', &data) != i {
            return Err(bad("chunk checksum mismatch"));
        }
        visit(e);
        let data = Arc::new(data);
        if depth == 0 {
            recent.put(i, &data)
        }
        Ok((data, depth))
    }
    // Preserve physical order so every delta still follows its base after consolidation.
    pub fn plan(&self, marks: &Marks) -> Result<Compaction> {
        let mut groups = Vec::new();
        let mut group = Vec::new();
        let (mut bytes, mut objects, mut dead_bytes) = (0u64, 0u64, 0u64);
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
            if live == u64::from(s.count) && s.record_bytes >= SETTLED {
                groups.extend((!group.is_empty()).then(|| std::mem::take(&mut group)));
                groups.push(vec![index]);
                (bytes, objects) = (0, 0);
                continue;
            }
            if !group.is_empty()
                && (bytes + size + 56 > TARGET || objects + live > TARGET_ENTRIES as u64)
            {
                groups.push(std::mem::take(&mut group));
                bytes = 0;
                objects = 0;
            }
            group.push(index);
            bytes += size;
            objects += live;
        }
        if !group.is_empty() {
            groups.push(group)
        }
        Ok(Compaction { groups, dead_bytes })
    }
    pub fn consolidate(&self, groups: &[Vec<usize>], marks: &Marks, tmp: &Path) -> Result<Vec<Id>> {
        let mut target =
            Store::load(&self.dir, &[], self.profile, self.compact)?.limited(self.limits);
        target.dense = self.dense;
        let shares = self.limits.writing(&self.dir);
        let mut catalogue = Vec::new();
        for group in groups {
            if group.len() == 1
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
#[derive(Default)]
pub struct Encoded {
    known: bool,
    payload: Option<Buffer>,
    pub base_bytes: u64,
    /// Whether a base was compared, and whether that produced the stored form.
    pub delta: Option<bool>,
    /// The same for old chunks from the place where the content probably was.
    pub guess: Option<bool>,
    /// Where in the old file the chunk started, if that was looked for and found.
    pub place: Option<u64>,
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
        let store = &*self.store;
        crate::parallel::ordered(
            (self.threads, self.room),
            |&(_, _, len)| store.cost(len as usize),
            |(_, object, len)| store.read(object, len).map(drop),
            |()| Ok(()),
            |push| written.into_iter().try_for_each(push),
        )?;
        self.packs.extend(finished.iter().map(|(key, _)| *key));
        Ok(())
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
