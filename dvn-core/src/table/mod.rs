//! Tables on top of the byte store.
//!
//! The store cuts files by content and names every chunk by its bytes, whatever they mean.
//! This layer knows how some formats lay out a table. It rearranges the bytes of a chunk
//! so that each column stands together, which compresses better and still matches the old
//! chunks after columns changed, moved or were added. It also tells `diff` about rows and
//! columns. Nothing here decides what a chunk is or what it is called, and a chunk whose
//! shape was guessed wrong only takes more space.
pub(crate) mod array;
mod calendar;
pub(crate) mod csv;
pub(crate) mod diff;
pub(crate) mod excel;
pub(crate) mod feather;
pub(crate) mod fixed;
pub(crate) mod ipac;
pub(crate) mod layout;
pub(crate) mod lookup;
pub(crate) mod packed;
pub(crate) mod parquet;
mod parquet_rows;
mod parquet_table;
pub(crate) mod probe;
pub(crate) mod r;
pub(crate) mod r_table;
pub(crate) mod reader;
mod sas;
pub(crate) mod show;
pub(crate) mod spss;
pub(crate) mod stata;
mod stream;
#[cfg(test)]
mod test_data;
pub(crate) mod text;
pub(crate) mod xpt;

use crate::{Result, bad, buffer::Buffer, format::Reader};
use std::{
    cell::Cell,
    panic::{self, AssertUnwindSafe, catch_unwind},
    sync::Once,
};

thread_local! {
    /// Whether this thread is inside a crate that reads tables.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}
/// Run a crate that reads a format. Such a crate checks most of what it reads, and panics
/// at the rest. The message of such a panic says nothing to a person, so it is left out,
/// and None is returned. Every other panic is reported as before.
pub(crate) fn contained<R>(f: impl FnOnce() -> R) -> Option<R> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let before = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !INSIDE.get() {
                before(info)
            }
        }))
    });
    INSIDE.set(true);
    let done = catch_unwind(AssertUnwindSafe(f));
    INSIDE.set(false);
    done.ok()
}

/// How the bytes of one chunk form rows and columns. It is stored with the chunk, so a
/// chunk needs nothing of its file to be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Shape {
    /// The bytes as they are.
    Plain,
    Text(text::Text),
    Fixed(fixed::Fixed),
}
/// A chunk with its columns together.
pub(crate) struct Split {
    pub bytes: Buffer,
    /// What `join` needs besides the shape, ready to be stored. Empty for most shapes.
    pub side: Vec<u8>,
}
impl Shape {
    /// Put the columns together. This works for any bytes under any shape, since a base is
    /// split by the shape that a record names for it.
    pub fn split(&self, raw: &[u8]) -> Split {
        match self {
            Self::Plain => Split {
                bytes: Buffer::copy(raw),
                side: Vec::new(),
            },
            Self::Text(shape) => shape.split(raw),
            Self::Fixed(shape) => Split {
                bytes: shape.split(raw),
                side: Vec::new(),
            },
        }
    }
    /// Read what `split` left beside the bytes, for a chunk of `len` bytes.
    pub fn side(&self, r: &mut Reader<'_>, len: usize) -> Result<Side> {
        Ok(match self {
            Self::Text(shape) => Side::Text(shape.side(r, len)?),
            _ => Side::None(len),
        })
    }
    /// The chunk again. `bytes` comes from an untrusted record, so this may fail. It
    /// neither panics nor takes more memory than the chunk and an index of its fields.
    pub fn join(&self, side: &Side, bytes: &[u8]) -> Result<Buffer> {
        if bytes.len() != side.bytes() {
            return Err(bad("columns disagree with the length of the chunk"));
        }
        match (self, side) {
            (Self::Plain, _) => Ok(Buffer::copy(bytes)),
            (Self::Fixed(shape), _) => Ok(shape.join(bytes)),
            (Self::Text(shape), Side::Text(side)) => shape.join(side, bytes),
            _ => Err(bad("columns disagree with the shape of the chunk")),
        }
    }
    pub fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Plain => out.push(0),
            Self::Text(shape) => {
                out.push(1);
                shape.write(out)
            }
            Self::Fixed(shape) => {
                out.push(2);
                shape.write(out)
            }
        }
    }
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        match r.take(1)?[0] {
            0 => Ok(Self::Plain),
            1 => Ok(Self::Text(text::Text::read(r)?)),
            2 => Ok(Self::Fixed(fixed::Fixed::read(r)?)),
            _ => Err(bad("unsupported shape of a table")),
        }
    }
    /// Write the shape of a base next to that of its chunk. Chunks of one file mostly
    /// differ only in where they start, and a wide table has a long shape.
    pub fn write_beside(&self, chunk: &Self, out: &mut Vec<u8>) {
        if let (Self::Fixed(base), Self::Fixed(shape)) = (self, chunk)
            && *base
                == (fixed::Fixed {
                    at: base.at,
                    ..shape.clone()
                })
        {
            out.push(3);
            return varint(u64::from(base.at), out);
        }
        self.write(out)
    }
    pub fn read_beside(r: &mut Reader<'_>, chunk: &Self) -> Result<Self> {
        if r.0.first() != Some(&3) {
            return Self::read(r);
        }
        r.take(1)?;
        let at = number(r)?;
        match chunk {
            Self::Fixed(shape) if at < u64::from(shape.every()) => Ok(Self::Fixed(fixed::Fixed {
                at: at as u32,
                ..shape.clone()
            })),
            _ => Err(bad("invalid shape of a base")),
        }
    }
}
/// Short pieces of the columns of new content, to find the places where old content has the
/// same ones. Columns that changed, came, went or moved do not matter, since the others
/// still have theirs.
pub(crate) struct Samples {
    /// Each piece, and about where in its file it was.
    all: Vec<(u128, u64)>,
    /// Which hashes occur, to pass over nearly everything else at once.
    seen: Vec<u64>,
    taken: usize,
}
impl Samples {
    /// Long enough for two numbers, and so short that rows which came or went between them
    /// leave some.
    const PIECE: usize = 16;
    const BITS: u32 = 18;
    pub fn new() -> Self {
        Self {
            all: Vec::new(),
            seen: vec![0; 1 << (Self::BITS - 6)],
            taken: 0,
        }
    }
    fn slot(piece: u128) -> (usize, u64) {
        let both = piece as u64 ^ ((piece >> 64) as u64).rotate_left(29);
        let h = both.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - Self::BITS);
        ((h / 64) as usize, 1 << (h % 64))
    }
    /// Take so many pieces, evenly from these bytes, which start at this offset.
    pub fn take(&mut self, count: usize, offset: u64, raw: &[u8], shape: &Shape, split: &Split) {
        let bytes = &split.bytes;
        let Some(places) = Places::new(shape, raw, split) else {
            return;
        };
        let last = bytes.len().saturating_sub(Self::PIECE);
        for n in 0..if last == 0 { 0 } else { count } {
            let at = (2 * n + 1) * last / (2 * count);
            let piece = bytes[at..at + Self::PIECE].try_into().unwrap();
            let place = offset + places.raw(at) as u64;
            self.all.push((u128::from_le_bytes(piece), place))
        }
        self.taken += count
    }
    /// Call this once all are taken. What occurs twice does not tell where it was.
    pub fn ready(mut self) -> Self {
        self.all.sort_unstable();
        let once = self.all.chunk_by(|a, b| a.0 == b.0);
        self.all = once
            .filter(|same| same.len() == 1)
            .map(|one| one[0])
            .collect();
        for (piece, _) in &self.all {
            let (word, bit) = Self::slot(*piece);
            self.seen[word] |= bit
        }
        self
    }
    /// Pieces that can tell a place.
    pub fn telling(&self) -> usize {
        self.all.len()
    }
    /// Whether hardly any can.
    pub fn dull(&self) -> bool {
        self.all.len() * 4 < self.taken
    }
    /// The new and the old place of all pieces that an old chunk has exactly once.
    pub fn find(&self, offset: u64, raw: &[u8], shape: &Shape, split: &Split) -> Vec<(u64, u64)> {
        let Some(places) = Places::new(shape, raw, split) else {
            return Vec::new();
        };
        let mut found = vec![(0u32, 0u32); self.all.len()];
        for (at, window) in split.bytes.windows(Self::PIECE).enumerate() {
            let piece = u128::from_le_bytes(window.try_into().unwrap());
            let (word, bit) = Self::slot(piece);
            if self.seen[word] & bit != 0
                && let Ok(n) = self.all.binary_search_by_key(&piece, |s| s.0)
            {
                found[n] = (found[n].0.saturating_add(1), at as u32)
            }
        }
        let pairs = self.all.iter().zip(found);
        pairs
            .filter(|(_, (count, _))| *count == 1)
            .map(|((_, new), (_, at))| (*new, offset + places.raw(at as usize) as u64))
            .collect()
    }
}
/// About where in a chunk the bytes of its split form are.
enum Places {
    /// They were not moved.
    Same,
    /// The part of the chunk, of 256, that each byte comes from.
    Parts(Buffer, usize),
    /// The lines of a chunk of text, whose fields end where its line breaks are.
    Lines {
        breaks: Vec<u32>,
        rows: usize,
        len: usize,
    },
}
impl Places {
    fn new(shape: &Shape, raw: &[u8], split: &Split) -> Option<Self> {
        match shape {
            Shape::Plain => Some(Self::Same),
            Shape::Fixed(shape) => {
                let part = raw.len().div_ceil(256).max(1);
                let mut parts = Buffer::new(raw.len());
                for (n, b) in parts.iter_mut().enumerate() {
                    *b = (n / part) as u8
                }
                Some(Self::Parts(shape.split(&parts), part))
            }
            Shape::Text(shape) => {
                let side = shape.side(&mut Reader(&split.side), raw.len()).ok()?;
                let breaks = split.bytes.iter().enumerate();
                let breaks = breaks.filter(|(_, b)| **b == b'\n');
                Some(Self::Lines {
                    breaks: breaks.map(|(at, _)| at as u32).collect(),
                    rows: Some(side.rows()).filter(|rows| *rows > 0)?,
                    len: raw.len(),
                })
            }
        }
    }
    fn raw(&self, at: usize) -> usize {
        match self {
            Self::Same => at,
            Self::Parts(parts, part) => usize::from(parts[at]) * part,
            Self::Lines { breaks, rows, len } => {
                let field = breaks.partition_point(|end| (*end as usize) < at);
                field % rows * len / rows
            }
        }
    }
}
pub(crate) enum Side {
    /// Nothing, for a chunk of this many bytes.
    None(usize),
    Text(text::Side),
}
impl Side {
    /// Length of the split bytes.
    pub fn bytes(&self) -> usize {
        match self {
            Self::None(len) => *len,
            Self::Text(side) => side.bytes(),
        }
    }
}
/// Append a number, seven bits to a byte, lowest first.
pub(crate) fn varint(mut n: u64, out: &mut Vec<u8>) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7
    }
    out.push(n as u8);
}
/// Read a number that `varint` wrote. Other spellings of the same number are refused.
pub(crate) fn number(r: &mut Reader<'_>) -> Result<u64> {
    let mut n = 0u64;
    for shift in (0..64).step_by(7) {
        let b = r.take(1)?[0];
        if shift == 63 && b > 1 || shift != 0 && b == 0 {
            return Err(bad("invalid number"));
        }
        n |= u64::from(b & 127) << shift;
        if b < 128 {
            return Ok(n);
        }
    }
    Err(bad("invalid number"))
}
