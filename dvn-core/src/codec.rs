mod delta;
mod dense;

use crate::{
    Result, bad,
    buffer::Buffer,
    format::{Id, Reader},
    table::Shape,
};
use delta::{HEAD, number};
use dense::undense;
use std::{cell::RefCell, sync::Arc, thread::LocalKey};
use zstd_safe::{CCtx, CParameter, DCtx};

pub(crate) use delta::{
    SHORT, delta, resembles, resembles_from, scattered, slight, tiny, tiny_patch,
};
pub(crate) use dense::{dense_back, rejoins, row, table};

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

impl Form {
    /// Raw bytes have no codec tag, even when the first byte looks like one.
    pub(crate) fn of(payload: &[u8], len: u32) -> Result<Self> {
        if payload.len() == len as usize {
            Ok(Self::Alone)
        } else {
            form(payload)
        }
    }

    pub(crate) fn bases(&self) -> &[Id] {
        match self {
            Self::Alone => &[],
            Self::Delta(base) => std::slice::from_ref(base),
            Self::Dense(bases) => bases,
        }
    }

    /// Depth if the encoded record can be reused at the destination.
    /// A missing or too-deep base requires an independent encoding.
    pub(crate) fn depth_with(
        &self,
        depth: impl Fn(&Id) -> Result<Option<u8>>,
    ) -> Result<Option<u8>> {
        match self {
            Self::Alone => Ok(Some(0)),
            Self::Delta(base) => Ok(depth(base)?.filter(|d| *d < MAX_DEPTH).map(|d| d + 1)),
            Self::Dense(bases) => {
                let mut independent = true;
                for base in bases {
                    independent &= depth(base)? == Some(0);
                }
                Ok(independent.then_some(1))
            }
        }
    }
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

/// Makes the records of dense chunks. It keeps its tables from one chunk to the next.
#[derive(Default)]
pub(crate) struct Packer(Option<CCtx<'static>>);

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
mod tests;
