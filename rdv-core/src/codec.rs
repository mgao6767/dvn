use crate::{
    Result, bad,
    buffer::Buffer,
    format::{Id, Reader},
    table::{Shape, Split},
};
use std::{cell::RefCell, sync::Arc, thread::LocalKey};
use zstd_safe::{CCtx, CParameter, DCtx};

const ZERO: u8 = 0;
/// A Zstandard frame of the chunk.
const ZSTD: u8 = 1;
const PATCH: u8 = 2;
/// A Zstandard frame of the chunk XORed with its base.
const XOR: u8 = 3;
/// A Zstandard frame that also copies from the bases of the chunk. Only in repositories
/// whose header names it.
pub(crate) const DENSE: u8 = 4;
/// A Zstandard frame of the chunk with its columns together. It may copy from bases, whose
/// columns were put together the same way.
pub(crate) const TABLE: u8 = 5;
/// The lowest level that finds copies far back in a base. On tables it packs as fast as
/// LZ4 and leaves about half as much.
const LEVEL: i32 = 3;
/// Memory of one compressor at this level, whatever the chunk: its tables and the block
/// that it works on. A test holds it to that.
pub(crate) const WORK: usize = 2 << 20;
/// Memory of the compressor of dense chunks, whose tables grow with the bases.
pub(crate) const FAR_WORK: usize = 4 << 20;
/// Memory for reading a frame into a buffer that is there already.
pub(crate) const READ: usize = 256 << 10;
/// Bases that one dense chunk may have. A chunk that an edit moved a little overlaps two
/// older ones, and one whose cuts fell elsewhere overlaps more.
pub(crate) const MAX_BASES: usize = 4;
/// The bases of one dense chunk are together at most this many times as long as the
/// longest chunk.
pub(crate) const BASE_CHUNKS: usize = 2;
/// Bases between a chunk and one that stands alone. No record says how deep it is: that
/// follows from its bases, so no stored number can come to disagree with them.
pub(crate) const MAX_DEPTH: u8 = 2;
/// A chunk builds on others if that leaves at most this part of what it takes alone. A
/// later version of its content may pay for that part again, since it cannot build on
/// this chunk, so the saving has to be worth that.
pub(crate) const SMALL: usize = 2;
/// Whether a chunk of a table builds on others: if that leaves at most two thirds. In a
/// table a new column alone can take more than half of a chunk, and the others then still
/// need not be stored again.
pub(crate) fn worth(made: usize, alone: usize) -> bool {
    made * 3 <= alone * 2
}
/// A patch at the same place is kept if it is at most nine tenths of this part of what the
/// chunk takes alone. Changes in place leave a short patch. A long one means that content moved, and
/// then copies from the old chunk do far better.
pub(crate) const SHORT: usize = 8;
/// A patch or XOR mask starts with its tag and the ID of its base.
const HEAD: usize = 33;

fn varint(mut n: u32, out: &mut Vec<u8>) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7
    }
    out.push(n as u8);
}
fn number(r: &mut Reader<'_>) -> Result<usize> {
    let mut n = 0u32;
    for shift in (0..32).step_by(7) {
        let b = r.take(1)?[0];
        if shift == 28 && b > 15 {
            return Err(bad("patch integer overflow"));
        }
        n |= u32::from(b & 127) << shift;
        if b < 128 {
            if shift != 0 && b == 0 {
                return Err(bad("noncanonical patch integer"));
            }
            return Ok(n as usize);
        }
    }
    Err(bad("unterminated patch integer"))
}
fn patch(base: &[u8], raw: &[u8], budget: usize) -> Option<Vec<u8>> {
    let mut runs = Vec::new();
    let mut count = 0u32;
    let mut end = 0;
    let complete = crate::compare::AUTO.runs(base, raw, |range| {
        varint((range.start - end) as u32, &mut runs);
        varint(range.len() as u32, &mut runs);
        if runs.len() + range.len() + HEAD + 1 > budget {
            return false;
        }
        end = range.end;
        runs.extend_from_slice(&raw[range]);
        count += 1;
        true
    });
    if !complete {
        return None;
    }
    let mut out = Vec::with_capacity(runs.len() + 5);
    varint(count, &mut out);
    out.extend(runs);
    Some(out)
}
fn packer() -> Option<CCtx<'static>> {
    let mut packer = CCtx::try_create()?;
    packer
        .set_parameter(CParameter::CompressionLevel(LEVEL))
        .ok()?;
    Some(packer)
}
type Slot<T> = LocalKey<RefCell<Option<T>>>;
thread_local! {
    /// Each worker keeps a compressor, whose tables stay from one chunk to the next.
    static PACK: RefCell<Option<CCtx<'static>>> = const { RefCell::new(None) };
    /// Samples have one of their own. Sharing would give the tables of the other one
    /// another size with every chunk.
    static PROBE: RefCell<Option<CCtx<'static>>> = const { RefCell::new(None) };
    static UNPACK: RefCell<Option<DCtx<'static>>> = const { RefCell::new(None) };
}
/// One frame of `raw` in `out`, and its length. None if there is no room for it.
fn frame(slot: &'static Slot<CCtx<'static>>, raw: &[u8], out: &mut [u8]) -> Option<usize> {
    slot.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = packer()
        }
        let made = slot.as_mut()?.compress2(out, raw);
        if made.is_err() {
            // What a failure leaves in a compressor is not worth finding out.
            *slot = None
        }
        made.ok()
    })
}
/// Compress behind `head`, unless the result would be longer than `most` in total.
fn compress(raw: &[u8], head: &[u8], most: usize) -> Option<Buffer> {
    let mut out = Buffer::new(head.len() + zstd_safe::compress_bound(raw.len()));
    out[..head.len()].copy_from_slice(head);
    let n = frame(&PACK, raw, &mut out[head.len()..])?;
    if head.len() + n > most {
        return None;
    }
    out.truncate(head.len() + n);
    Some(out)
}
fn sample_compressible(raw: &[u8]) -> bool {
    probe::<1024>(raw, 4)
}
/// The same for the columns of a table. Some may be noise while others are not, and only
/// the first bytes of a number may say little, so this takes more and longer windows.
fn columns_compressible(split: &[u8]) -> bool {
    probe::<16384>(split, 16)
}
fn probe<const SAMPLE: usize>(raw: &[u8], windows: usize) -> bool {
    if raw.len() <= 4 * SAMPLE {
        return true;
    }
    // Probe windows, preserving their order. Avoid a full compression pass on noise.
    let len = SAMPLE / windows;
    let mut sample = [0u8; SAMPLE];
    for (i, window) in sample.chunks_exact_mut(len).enumerate() {
        let start = (raw.len() - len) * i / (windows - 1);
        window.copy_from_slice(&raw[start..start + len])
    }
    // Room for any frame of the sample, so that noise is no failure.
    let mut out = [0u8; 20 << 10];
    frame(&PROBE, &sample, &mut out).is_none_or(|n| n < sample.len() * 98 / 100)
}
/// Whether a chunk holds only zeros. A shorter one than two bytes does not count.
pub(crate) fn zero(raw: &[u8]) -> bool {
    // Comparing the block with itself, one byte along, uses the vectorised memcmp.
    raw.len() > 1 && raw[0] == 0 && raw[1..] == raw[..raw.len() - 1]
}
/// Bytes at the start and at the end that two chunks have in common. Where little was
/// inserted or removed, that is nearly all of them.
pub(crate) fn shared_ends(old: &[u8], new: &[u8]) -> usize {
    const STEP: usize = 64;
    let same = |a: &u8, b: &u8| a == b;
    let most = old.len().min(new.len());
    // Slices compare with the vectorised memcmp, bytes only within the last step.
    let mut head = 0;
    while head + STEP <= most && old[head..head + STEP] == new[head..head + STEP] {
        head += STEP
    }
    let rest = old[head..most].iter().zip(&new[head..most]);
    head += rest.take_while(|(a, b)| same(a, b)).count();
    let (old, new) = (&old[head..], &new[head..]);
    let most = old.len().min(new.len());
    let mut tail = 0;
    while tail + STEP <= most
        && old[old.len() - tail - STEP..old.len() - tail]
            == new[new.len() - tail - STEP..new.len() - tail]
    {
        tail += STEP
    }
    let rest = old[..old.len() - tail].iter().rev();
    let rest = rest.zip(new[..new.len() - tail].iter().rev());
    head + tail + rest.take_while(|(a, b)| same(a, b)).count()
}
/// Whether a chunk probably shares much with an older one. A wrong yes costs a search that
/// finds little, and a wrong no costs space.
pub(crate) fn resembles(old: &[u8], new: &[u8]) -> bool {
    resembles_from(old, new, None)
}
/// The same, where `old` is a stretch of the old file and the content of the new chunk is
/// expected to start `lead` bytes into it.
pub(crate) fn resembles_from(old: &[u8], new: &[u8], lead: Option<isize>) -> bool {
    // A sample counts only if every byte of it is there. Where a program moved the columns
    // of a table, about half of them are cut by the edge of a column, so three of eight
    // would be missed about one time in ten.
    const SAMPLES: usize = 16;
    // Shorter repeats, as between the changed values of a narrow table, save little and
    // take long to find.
    const SAMPLE: usize = 48;
    const REACH: isize = 4096;
    let ends = shared_ends(old, new);
    if ends > 0 && ends >= new.len() / 8 {
        return true;
    }
    if new.len() < SAMPLES * SAMPLE * 2 || old.len() < SAMPLE {
        return false;
    }
    let len = old.len() as isize;
    let place = |n: usize| (2 * n + 1) * new.len() / (2 * SAMPLES);
    // How far a sample of the new chunk has moved, if the old one has it between two places.
    let find = |n: usize, from: isize, to: isize| {
        let sample = &new[place(n)..place(n) + SAMPLE];
        let first = u64::from_le_bytes(sample[..8].try_into().unwrap());
        let from = from.clamp(0, len) as usize;
        let mut places = old[from..to.clamp(0, len) as usize].windows(SAMPLE);
        places
            .position(|w| u64::from_le_bytes(w[..8].try_into().unwrap()) == first && w == sample)
            .map(|at| (from + at) as isize - place(n) as isize)
    };
    let enough = |moves: &[isize]| {
        let near = |n: usize, moved: isize| {
            let at = place(n) as isize + moved;
            find(n, at - REACH, at + REACH + SAMPLE as isize).is_some()
        };
        let found = (0..SAMPLES).filter(|&n| moves.iter().any(|&moved| near(n, moved)));
        found.count() >= 3
    };
    // Several edits leave short ends. What comes before all of them is where it was, and
    // what comes after them has moved by the difference in length. Between small edits the
    // content lies near one of these two places.
    let grown = len - new.len() as isize;
    let both = [0, grown];
    let expected = match &lead {
        Some(lead) => std::slice::from_ref(lead),
        None => &both[..if grown == 0 { 1 } else { 2 }],
    };
    if enough(expected) {
        return true;
    }
    // Where the cuts moved as well, the content may lie anywhere in the old chunk. One
    // sample from the middle tells where, and the others must then be near it.
    let middle = [SAMPLES / 2, SAMPLES / 2 - 1];
    middle
        .into_iter()
        .any(|n| find(n, 0, len).is_some_and(|moved| enough(&[moved])))
}
/// Whether old chunks hold much of a new one, in whatever order. Where rows went all over a
/// table, hardly two stretches of it moved by the same distance.
pub(crate) fn scattered(old: &[u8], new: &[u8]) -> bool {
    // Where every third row went, about one in four stretches of this length is still
    // whole, so three of sixteen are enough.
    const SAMPLES: usize = 64;
    const SAMPLE: usize = 32;
    if new.len() < SAMPLES * SAMPLE * 2 {
        return false;
    }
    let start = |bytes: &[u8]| u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let bit = |start: u64| start.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52;
    let sample = |n: usize| {
        let at = (2 * n + 1) * new.len() / (2 * SAMPLES);
        &new[at..at + SAMPLE]
    };
    let mut samples: Vec<_> = (0..SAMPLES)
        .map(|n| (start(sample(n)), sample(n)))
        .collect();
    samples.sort_unstable();
    // A bit for each start that occurs, to pass over nearly all old bytes at once.
    let mut starts = [0u64; 64];
    for (first, _) in &samples {
        starts[bit(*first) as usize / 64] |= 1 << (bit(*first) % 64)
    }
    let mut found = [false; SAMPLES];
    let mut count = 0;
    for there in old.windows(SAMPLE) {
        let first = start(there);
        if starts[bit(first) as usize / 64] & 1 << (bit(first) % 64) == 0 {
            continue;
        }
        let from = samples.partition_point(|sample| *sample < (first, there));
        let same = samples[from..].iter().zip(&mut found[from..]);
        for (_, found) in same.take_while(|(sample, _)| **sample == (first, there)) {
            count += usize::from(!*found);
            *found = true
        }
        if count * 16 >= SAMPLES * 3 {
            return true;
        }
    }
    false
}
/// A record this short is taken without asking whether another form is shorter still. It
/// is under half a percent of its chunk, so little is left to gain.
pub(crate) fn slight(raw_len: usize) -> usize {
    raw_len / 255
}
pub(crate) fn independent(raw: &[u8]) -> Option<Buffer> {
    if raw.len() < 2 {
        return None;
    }
    if zero(raw) {
        return Some(vec![ZERO].into());
    }
    if !sample_compressible(raw) {
        return None;
    }
    compress(raw, &[ZSTD], raw.len() * 98 / 100)
}
fn head(tag: u8, base_id: Id) -> [u8; HEAD] {
    let mut head = [tag; HEAD];
    head[1..].copy_from_slice(&base_id);
    head
}
fn patched(raw: &[u8], base: &[u8], head: &[u8], budget: usize) -> Option<Buffer> {
    patch(base, raw, budget)
        .filter(|p| p.len() + head.len() <= budget)
        .map(|p| [head, &p].concat().into())
}
/// Longest patch that is kept without compressing the chunk for comparison. None if the
/// chunk is too short for such a patch.
pub(crate) fn tiny(raw_len: usize) -> Option<usize> {
    Some(slight(raw_len) * 9 / 10).filter(|budget| *budget > HEAD + 1)
}
/// The same patch as `delta` returns, if it is a tiny one.
pub(crate) fn tiny_patch(raw: &[u8], base: &[u8], base_id: Id, base_depth: u8) -> Option<Buffer> {
    if base_depth >= MAX_DEPTH || base.len() != raw.len() {
        return None;
    }
    patched(raw, base, &head(PATCH, base_id), tiny(raw.len())?)
}
pub(crate) fn delta(
    raw: &[u8],
    base: &[u8],
    base_id: Id,
    base_depth: u8,
    independent_size: usize,
) -> Option<Buffer> {
    if base_depth >= MAX_DEPTH || base.len() != raw.len() {
        return None;
    }
    let budget = independent_size * 9 / 10;
    if budget <= HEAD + 1 {
        return None;
    }
    let mut head = head(PATCH, base_id);
    let mut best = patched(raw, base, &head, budget);
    // A slight patch is not worth the pass over the chunk that the XOR form takes.
    let slight = slight(raw.len()).max(16);
    if best.as_ref().is_none_or(|p| p.len() - HEAD > slight) {
        let mut xor = Buffer::new(raw.len());
        for (out, (a, b)) in xor.iter_mut().zip(raw.iter().zip(base)) {
            *out = a ^ b
        }
        if sample_compressible(&xor) {
            head[0] = XOR;
            let most = best.as_ref().map_or(budget, |p| p.len() - 1);
            best = compress(&xor, &head, most).or(best)
        }
    }
    best
}
fn decompress(input: &[u8], size: usize) -> Result<Buffer> {
    let mut out = Buffer::new(size);
    let n = UNPACK.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = DCtx::try_create()
        }
        let Some(reader) = slot.as_mut() else {
            return Err(bad("no memory to read a Zstandard frame"));
        };
        let read = reader.decompress(&mut out[..], input);
        if read.is_err() {
            *slot = None
        }
        read.map_err(|_| bad("invalid Zstandard frame"))
    })?;
    if n != size {
        return Err(bad("Zstandard output length mismatch"));
    }
    Ok(out)
}
/// What the start of a record tells about it.
pub(crate) enum Form {
    /// It has no base.
    Alone,
    /// A patch or XOR mask on a base of the same length.
    Delta(Id),
    /// Dense, one step from these bases, which stand alone.
    Dense(Vec<Id>),
}
/// Bytes that `form` needs at most.
pub(crate) const START: usize = 2 + 32 * MAX_BASES;
/// The longest record that says nothing but which base it has.
pub(crate) const BARE: usize = HEAD + 1;
pub(crate) fn form(start: &[u8]) -> Result<Form> {
    let mut r = Reader(start);
    match r.take(1)?[0] {
        ZERO | ZSTD => Ok(Form::Alone),
        PATCH | XOR => Ok(Form::Delta(r.id()?)),
        DENSE => Ok(Form::Dense(dense_bases(&mut r)?)),
        TABLE => Ok(match table_bases(&mut r)? {
            bases if bases.is_empty() => Form::Alone,
            bases => Form::Dense(bases),
        }),
        _ => Err(bad("unsupported chunk codec")),
    }
}
/// The shape of a chunk whose record starts like this. None if it names none.
pub(crate) fn shape(start: &[u8]) -> Option<Shape> {
    let mut r = Reader(start);
    if r.take(1).ok()?[0] != TABLE {
        return None;
    }
    table_bases(&mut r).ok()?;
    Shape::read(&mut r).ok()
}
fn dense_bases(r: &mut Reader<'_>) -> Result<Vec<Id>> {
    let bases = table_bases(r)?;
    if bases.is_empty() {
        return Err(bad("invalid number of bases"));
    }
    Ok(bases)
}
/// The bases of a table chunk, which may have none.
fn table_bases(r: &mut Reader<'_>) -> Result<Vec<Id>> {
    let count = usize::from(r.take(1)?[0]);
    if count > MAX_BASES {
        return Err(bad("invalid number of bases"));
    }
    (0..count).map(|_| r.id()).collect()
}
/// The start of a table record: its bases, the shape of the chunk and of every base, and
/// what the split left beside the bytes.
fn table_head(shape: &Shape, side: &[u8], bases: &[(Id, Shape)]) -> Vec<u8> {
    let mut head = vec![TABLE, bases.len() as u8];
    for (id, _) in bases {
        head.extend(id)
    }
    shape.write(&mut head);
    for (_, base) in bases {
        base.write_beside(shape, &mut head)
    }
    head.extend(side);
    head
}
/// The record of a chunk with its columns together, on its own. None if that saves nothing.
pub(crate) fn table(raw: &[u8], shape: &Shape, split: &Split) -> Option<Buffer> {
    if zero(raw) {
        return Some(vec![ZERO].into());
    }
    if !columns_compressible(&split.bytes) {
        return None;
    }
    let head = table_head(shape, &split.side, &[]);
    compress(&split.bytes, &head, raw.len() * 98 / 100)
}
/// Whether a split chunk comes back as it was, by way of what a record says about it.
pub(crate) fn rejoins(raw: &[u8], shape: &Shape, split: &Split) -> bool {
    let mut stored = Vec::new();
    shape.write(&mut stored);
    stored.extend(&split.side);
    let mut r = Reader(&stored);
    let back = (|| {
        let shape = Shape::read(&mut r)?;
        let side = shape.side(&mut r, raw.len())?;
        shape.join(&side, &split.bytes)
    })();
    r.0.is_empty() && back.is_ok_and(|back| back[..] == *raw)
}
/// The bases of a dense chunk in a row, as its frame refers to them.
pub(crate) fn row(mut bases: Vec<Arc<Buffer>>) -> Arc<Buffer> {
    if bases.len() == 1 {
        return bases.remove(0);
    }
    let mut row = Buffer::new(bases.iter().map(|b| b.len()).sum());
    let mut at = 0;
    for base in bases {
        row[at..at + base.len()].copy_from_slice(&base);
        at += base.len()
    }
    Arc::new(row)
}
/// The window that lets a frame copy from anywhere in this many bytes. None beyond what
/// every reader accepts.
fn window_log(bytes: usize) -> Option<u32> {
    let log = bytes.next_power_of_two().trailing_zeros().max(10);
    (log <= 27).then_some(log)
}
/// The sizes of both search tables for a frame with this window. The tables of the level
/// remember about a hundred thousand places, and bases have one for every three bytes, so
/// behind long bases the search would have forgotten where the first of them begin.
fn tables(window: u32) -> (u32, u32) {
    ((window - 2).min(19), (window - 3).min(18))
}
/// Makes the records of dense chunks. It keeps its tables from one chunk to the next.
#[derive(Default)]
pub(crate) struct Packer(Option<CCtx<'static>>);
impl Packer {
    /// The record of a chunk as a frame that copies from `bases`: these chunks in a row.
    pub fn dense(&mut self, ids: &[Id], bases: &[u8], raw: &[u8]) -> Option<Buffer> {
        self.on(
            &[&[DENSE, ids.len() as u8][..], &ids.concat()].concat(),
            bases,
            raw,
        )
    }
    /// The record of a chunk with its columns together, which copies from `row`: the bases
    /// split by the shapes given here, in a row.
    pub fn table(
        &mut self,
        shape: &Shape,
        split: &Split,
        bases: &[(Id, Shape)],
        row: &[u8],
    ) -> Option<Buffer> {
        self.on(&table_head(shape, &split.side, bases), row, &split.bytes)
    }
    /// A frame of `raw` behind `head` that copies from `bases`.
    fn on(&mut self, head: &[u8], bases: &[u8], raw: &[u8]) -> Option<Buffer> {
        let window = window_log(bases.len() + raw.len())?;
        let mut out = Buffer::new(head.len() + zstd_safe::compress_bound(raw.len()));
        out[..head.len()].copy_from_slice(head);
        if self.0.is_none() {
            self.0 = packer()
        }
        let packer = self.0.as_mut()?;
        // SAFETY: zstd reads a prefix only while it makes the next frame. That frame is
        // made right here, and a compressor that fails on the way is dropped below. So
        // nothing reads these bytes once this function has returned.
        let held: &'static [u8] =
            unsafe { std::slice::from_raw_parts(bases.as_ptr(), bases.len()) };
        let made = (|| {
            let (long, short) = tables(window);
            packer.set_parameter(CParameter::WindowLog(window))?;
            packer.set_parameter(CParameter::HashLog(long))?;
            packer.set_parameter(CParameter::ChainLog(short))?;
            packer.ref_prefix(held)?;
            packer.compress2(&mut out[head.len()..], raw)
        })();
        let Ok(n) = made else {
            self.0 = None;
            return None;
        };
        out.truncate(head.len() + n);
        Some(out)
    }
}
/// Read a frame that copies from `bases`.
fn undense(frame: &[u8], bases: &[u8], size: usize) -> Result<Buffer> {
    let mut out = Buffer::new(size);
    let mut reader =
        DCtx::try_create().ok_or_else(|| bad("no memory to read a Zstandard frame"))?;
    let read = reader
        .ref_prefix(bases)
        .and_then(|_| reader.decompress(&mut out[..], frame));
    drop(reader);
    if read.map_err(|_| bad("invalid Zstandard frame"))? != size {
        return Err(bad("Zstandard output length mismatch"));
    }
    Ok(out)
}
/// The chunk of a dense record, given its bases in a row.
pub(crate) fn dense_back(record: &[u8], bases: &[u8], size: usize) -> Result<Buffer> {
    if record.first() == Some(&TABLE) {
        let mut r = Reader(record);
        r.take(1)?;
        let table = Table::read(&mut r, size)?;
        return table.finish(undense(r.0, bases, table.side.bytes())?);
    }
    let mut r = Reader(record);
    if r.take(1)?[0] != DENSE {
        return Err(bad("unsupported chunk codec"));
    }
    dense_bases(&mut r)?;
    undense(r.0, bases, size)
}
/// What a table record says before its frame.
struct Table {
    bases: Vec<(Id, Shape)>,
    shape: Shape,
    side: crate::table::Side,
}
impl Table {
    fn read(r: &mut Reader<'_>, size: usize) -> Result<Self> {
        let ids = table_bases(r)?;
        let shape = Shape::read(r)?;
        let bases = ids
            .into_iter()
            .map(|id| Ok((id, Shape::read_beside(r, &shape)?)))
            .collect::<Result<_>>()?;
        let side = shape.side(r, size)?;
        if side.bytes() > size {
            return Err(bad("columns disagree with the length of the chunk"));
        }
        Ok(Self { bases, shape, side })
    }
    fn finish(&self, bytes: Buffer) -> Result<Buffer> {
        self.shape.join(&self.side, &bytes)
    }
}
/// A buffer that nobody else changes. It is copied only if others hold it as well.
pub(crate) fn own(bytes: Arc<Buffer>) -> Buffer {
    Arc::try_unwrap(bytes).unwrap_or_else(|shared| Buffer::copy(&shared))
}
/// The chunk of a record and its depth. `base` finds the bases, which others may hold too.
/// It gets the length that a base must have, or the shape by which to put its columns
/// together.
pub(crate) fn decode(
    input: &[u8],
    len: u32,
    remaining: u8,
    mut base: impl FnMut(Id, Option<u32>, Option<&Shape>) -> Result<(Arc<Buffer>, u8)>,
) -> Result<(Buffer, u8)> {
    let mut r = Reader(input);
    let tag = r.take(1)?[0];
    let size = len as usize;
    match tag {
        ZERO => {
            r.end()?;
            let mut out = Buffer::new(size);
            out.fill(0);
            Ok((out, 0))
        }
        ZSTD => Ok((decompress(r.0, size)?, 0)),
        PATCH | XOR => {
            if remaining == 0 {
                return Err(bad("delta chain exceeds its depth limit"));
            }
            let (parent, parent_depth) = base(r.id()?, Some(len), None)?;
            let depth = parent_depth + 1;
            if parent.len() != size || depth > remaining {
                return Err(bad("inconsistent delta base"));
            }
            let mut out = own(parent);
            if tag == XOR {
                for (b, x) in out.iter_mut().zip(&*decompress(r.0, size)?) {
                    *b ^= x
                }
            } else {
                let count = number(&mut r)?;
                if count == 0 || count > size {
                    return Err(bad("invalid patch run count"));
                }
                let mut end: usize = 0;
                for _ in 0..count {
                    let start = end
                        .checked_add(number(&mut r)?)
                        .ok_or_else(|| bad("patch offset overflow"))?;
                    let n = number(&mut r)?;
                    end = start
                        .checked_add(n)
                        .ok_or_else(|| bad("patch length overflow"))?;
                    if n == 0 || end > size {
                        return Err(bad("patch outside chunk"));
                    }
                    out[start..end].copy_from_slice(r.take(n)?)
                }
                r.end()?;
            }
            Ok((out, depth))
        }
        DENSE => {
            let ids = dense_bases(&mut r)?;
            if remaining == 0 {
                return Err(bad("invalid delta depth"));
            }
            let mut bases = Vec::with_capacity(ids.len());
            for id in ids {
                let (bytes, parent_depth) = base(id, None, None)?;
                if parent_depth != 0 {
                    return Err(bad("inconsistent delta base"));
                }
                bases.push(bytes)
            }
            Ok((undense(r.0, &row(bases), size)?, 1))
        }
        TABLE => {
            let table = Table::read(&mut r, size)?;
            if table.bases.is_empty() {
                return Ok((table.finish(decompress(r.0, table.side.bytes())?)?, 0));
            }
            if remaining == 0 {
                return Err(bad("invalid delta depth"));
            }
            let mut bases = Vec::with_capacity(table.bases.len());
            for (id, shape) in &table.bases {
                let (bytes, parent_depth) = base(*id, None, Some(shape))?;
                if parent_depth != 0 {
                    return Err(bad("inconsistent delta base"));
                }
                bases.push(bytes)
            }
            let bytes = undense(r.0, &row(bases), table.side.bytes())?;
            Ok((table.finish(bytes)?, 1))
        }
        _ => Err(bad("unsupported chunk codec")),
    }
}
/// The same with bases that nobody else holds.
#[cfg(test)]
pub(crate) fn decode_alone(
    input: &[u8],
    len: u32,
    remaining: u8,
    mut base: impl FnMut(Id, Option<u32>) -> Result<(Buffer, u8)>,
) -> Result<(Buffer, u8)> {
    decode(input, len, remaining, |id, len, shape| {
        let (bytes, depth) = base(id, len)?;
        let bytes = match shape {
            Some(shape) => shape.split(&bytes).bytes,
            None => bytes,
        };
        Ok((Arc::new(bytes), depth))
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    /// Rows of a table: each differs a little from the one before.
    fn table(seed: u32, len: usize) -> Vec<u8> {
        let mut x = seed | 1;
        let mut bytes = Vec::with_capacity(len + 64);
        while bytes.len() < len {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            bytes.extend_from_slice(format!("{:08},{:5},row of a table\n", x, x % 977).as_bytes())
        }
        bytes.truncate(len);
        bytes
    }
    #[test]
    fn frames_come_back_and_a_compressor_stays_within_its_memory() {
        // The longest chunk behind the longest bases.
        let bases = table(1, BASE_CHUNKS << 20);
        let raw = [&bases[300_000..900_000], &table(2, 448_576)[..]].concat();
        let alone = independent(&raw).unwrap();
        assert!(alone.len() < raw.len() / 2);
        let (back, depth) =
            decode_alone(&alone, raw.len() as u32, 0, |_, _| Err(bad("no base"))).unwrap();
        assert!(back[..] == raw[..] && depth == 0);
        PACK.with(|slot| assert!(slot.borrow().as_ref().unwrap().sizeof() <= WORK));
        let ids = [[7; 32], [8; 32]];
        let mut packer = Packer::default();
        let dense = packer.dense(&ids, &bases, &raw).unwrap();
        // What the bases hold costs next to nothing.
        assert!(
            dense.len() < alone.len() * 2 / 3,
            "{} {}",
            dense.len(),
            alone.len()
        );
        assert!(packer.0.as_ref().unwrap().sizeof() <= FAR_WORK);
        assert!(dense_back(&dense, &bases, raw.len()).unwrap()[..] == raw[..]);
        let halves = |id: Id, _| {
            let half = if id == ids[0] {
                &bases[..1 << 20]
            } else {
                &bases[1 << 20..]
            };
            Ok((Buffer::copy(half), 0))
        };
        let (back, depth) = decode_alone(&dense, raw.len() as u32, 1, halves).unwrap();
        assert!(back[..] == raw[..] && depth == 1);
        // Without the bases, or with other ones, the frame does not give the chunk.
        let other = table(3, bases.len());
        assert!(!dense_back(&dense, &other, raw.len()).is_ok_and(|b| b[..] == raw[..]));
        // Noise that the start of long bases holds is found there, in whatever order.
        let mut y = 99u64;
        let mut next = || {
            y = y
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (y >> 56) as u8
        };
        let far: Vec<u8> = (0..2 << 20).map(|_| next()).collect();
        let moved: Vec<u8> = far[..400 * 320]
            .chunks(320)
            .flat_map(|row| [&row[160..], &row[..100], &row[100..160]].concat())
            .collect();
        let dense = packer.dense(&ids, &far, &moved).unwrap();
        assert!(dense.len() < moved.len() / 20, "{}", dense.len());
        assert!(dense_back(&dense, &far, moved.len()).unwrap()[..] == moved[..]);
        // Noise is left as it is, and zeros take one byte.
        let mut x = 7u64;
        let noise: Vec<u8> = (0..100_000)
            .map(|_| {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (x >> 56) as u8
            })
            .collect();
        assert!(independent(&noise).is_none());
        assert_eq!(independent(&[0; 5000]).unwrap()[..], [ZERO]);
    }
    #[test]
    fn shared_ends_count_what_an_insertion_leaves() {
        let old: Vec<u8> = (0..5000u32).map(|n| (n * 31 % 251) as u8).collect();
        assert_eq!(shared_ends(&old, &old), old.len());
        assert_eq!(shared_ends(&old, &[]), 0);
        for at in [0, 1, 63, 64, 65, 2500, 4999, 5000] {
            for extra in [1, 7, 64, 300] {
                let mut new = old.clone();
                // No inserted byte equals a neighbour, so the count is exact.
                new.splice(at..at, std::iter::repeat_n(255, extra));
                assert_eq!(shared_ends(&old, &new), old.len(), "{at} {extra}");
                assert_eq!(shared_ends(&new, &old), old.len(), "{at} {extra}");
            }
        }
        let mut other = old.clone();
        other[10] = 255;
        other[4000] = 255;
        assert_eq!(shared_ends(&old, &other), 10 + 999);
    }
    #[test]
    fn resemblance_is_found_wherever_the_content_starts() {
        let old: Vec<u8> = (0..300_000u32)
            .flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes())
            .collect();
        // The new chunk starts far inside the old one and has its own edits.
        let mut new = old[400_000..900_000].to_vec();
        new.splice(100_000..100_000, *b"inserted");
        new.drain(300_000..300_100);
        assert!(resembles(&old, &new));
        let other: Vec<u8> = (0..125_000u32)
            .flat_map(|n| (n.wrapping_mul(40_503) + 7).to_le_bytes())
            .collect();
        assert!(!resembles(&old, &other));
    }
    #[test]
    fn resemblance_survives_many_small_edits() {
        let text = |seed: u32| -> Vec<u8> {
            (0..30_000u32)
                .flat_map(|n| format!("{},{}\n", n, n.wrapping_mul(seed) % 9973).into_bytes())
                .collect()
        };
        let old = text(7919);
        let mut new = old.clone();
        // Insertions and removals every few thousand bytes, also right at both ends.
        for n in (0..60).rev() {
            let at = n * new.len() / 60;
            if n % 2 == 0 {
                new.splice(at..at, *b"inserted row\n");
            } else {
                new.drain(at..at + 9);
            }
        }
        assert!(shared_ends(&old, &new) < new.len() / 8);
        assert!(resembles(&old, &new) && resembles(&new, &old));
        assert!(!resembles(&old, &text(104_729)));
        let mut noise = vec![0; old.len()];
        blake3::Hasher::new().finalize_xof().fill(&mut noise);
        assert!(!resembles(&old, &noise) && !resembles(&noise, &old));
        assert!(!resembles(&old, b"short") && !resembles(b"short", &old));
    }
    #[test]
    fn tiny_patches_equal_the_patch_of_the_full_choice() {
        let text: Vec<u8> = (0..400_000u32)
            .flat_map(|n| (n % 977).to_string().into_bytes())
            .collect();
        let mut noise = vec![0; 1 << 18];
        blake3::Hasher::new().finalize_xof().fill(&mut noise);
        let mut constant = vec![9; 1 << 18];
        constant[5] = 1;
        let (mut taken, mut left) = (0, 0);
        for data in [&text[..1 << 18], &noise, &constant] {
            for len in [9_000, 10_199, 10_200, 11_000, 70_001, 1 << 18] {
                for edits in [1, 5, 30, 120, 400] {
                    let base = &data[..len];
                    let mut raw = base.to_vec();
                    for n in 0..edits {
                        raw[(n * 7919 + 13) % len] ^= 0x55
                    }
                    // The full choice makes the same patch, unless the chunk alone is
                    // so short that it gives the patch no room.
                    let full = delta(&raw, base, [4; 32], 0, len);
                    let Some(tiny) = tiny_patch(&raw, base, [4; 32], 0) else {
                        left += 1;
                        continue;
                    };
                    taken += 1;
                    assert_eq!(tiny[..], full.unwrap()[..], "{len} {edits}");
                }
            }
        }
        assert!(taken > 20 && left > 20, "{taken} {left}");
    }
    #[test]
    fn codecs_round_trip_and_reject_malformed_inputs() {
        let mut noise = vec![0; 262144];
        blake3::Hasher::new()
            .update(b"codec-fixture")
            .finalize_xof()
            .fill(&mut noise);
        for data in [vec![0; 1024], vec![3; 8192]] {
            let encoded = independent(&data).unwrap();
            let (got, d) = decode_alone(&encoded, data.len() as u32, 2, |_, _| panic!()).unwrap();
            assert_eq!(got[..], data);
            assert_eq!(d, 0)
        }
        assert!(independent(&noise).is_none());
        let base_id = [7; 32];
        let mut sparse = noise.clone();
        sparse[3] ^= 1;
        sparse[1023] ^= 15;
        let dense: Vec<_> = noise.iter().map(|b| b ^ 0x5a).collect();
        for (tag, raw) in [(PATCH, sparse), (XOR, dense)] {
            let encoded = delta(&raw, &noise, base_id, 1, raw.len()).unwrap();
            assert_eq!(encoded[0], tag);
            let source = |i, _| {
                assert_eq!(i, base_id);
                Ok((noise.clone().into(), 1))
            };
            let (got, d) = decode_alone(&encoded, raw.len() as u32, 2, source).unwrap();
            assert_eq!(got[..], raw);
            assert_eq!(d, 2);
            assert!(decode_alone(&encoded, raw.len() as u32, 1, source).is_err());
            assert!(decode_alone(&encoded, raw.len() as u32, 0, |_, _| panic!()).is_err());
            assert!(delta(&raw, &noise, base_id, 2, raw.len()).is_none());
        }
        for body in [
            &[1, 0, 0][..],
            &[0x81, 0, 0, 1, 42],
            &[1, 8, 1, 42],
            &[1, 0, 1, 42, 0],
            &[255, 255, 255, 255, 31],
        ] {
            let mut encoded = vec![PATCH];
            encoded.extend(base_id);
            encoded.extend(body);
            assert!(decode_alone(&encoded, 8, 2, |_, _| Ok((vec![0; 8].into(), 0))).is_err());
        }
    }
}
