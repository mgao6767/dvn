//! Tables on top of the byte store.
//!
//! The store cuts files by content and names every chunk by its bytes, whatever they mean.
//! This layer knows how some formats lay out a table. It rearranges the bytes of a chunk
//! so that each column stands together, which compresses better and still matches the old
//! chunks after columns changed, moved or were added. It also tells `diff` about rows and
//! columns. Nothing here decides what a chunk is or what it is called, and a chunk whose
//! shape was guessed wrong only takes more space.
pub(crate) mod diff;
pub(crate) mod fixed;
pub(crate) mod layout;
pub(crate) mod packed;
pub(crate) mod parquet;
mod parquet_rows;
mod parquet_table;
mod sas;
pub(crate) mod show;
mod stata;
pub(crate) mod text;

use crate::{Result, bad, buffer::Buffer, format::Reader};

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
/// The place in `old` where the first byte of `new` probably was. Both are split, and
/// `ratio` says how many old bytes hold what so many new ones do. Looks for a few stretches
/// of the new columns among the old ones, and needs two that agree. None says nothing.
pub(crate) fn moved(
    ratio: (u64, u64),
    (new, new_shape, new_split): (&[u8], &Shape, &Split),
    (old, old_shape, old_split): (&[u8], &Shape, &Split),
) -> Option<i64> {
    const SAMPLES: usize = 16;
    const SAMPLE: usize = 32;
    // Places are known to about a row or a small part of the chunk.
    let near = crate::reuse::Pace::slack(new.len()) as i64;
    let (a, b) = (&new_split.bytes, &old_split.bytes);
    if a.len() < SAMPLES * SAMPLE * 2 || b.len() < SAMPLE {
        return None;
    }
    let new_places = Places::new(new_shape, new, new_split)?;
    let old_places = Places::new(old_shape, old, old_split)?;
    let mut found: Vec<i64> = Vec::with_capacity(SAMPLES);
    for n in 0..SAMPLES {
        let at = (2 * n + 1) * a.len() / (2 * SAMPLES);
        let sample = &a[at..at + SAMPLE];
        let first = u64::from_le_bytes(sample[..8].try_into().unwrap());
        let mut same = b
            .windows(SAMPLE)
            .enumerate()
            .filter(|(_, w)| {
                u64::from_le_bytes(w[..8].try_into().unwrap()) == first && *w == sample
            })
            .map(|(at, _)| at);
        // What occurs twice does not tell where it was.
        let (Some(there), None) = (same.next(), same.next()) else {
            continue;
        };
        let past = new_places.raw(at) as i128 * i128::from(ratio.0) / i128::from(ratio.1);
        let by = old_places.raw(there) as i64 - i64::try_from(past).ok()?;
        if found.iter().any(|other| (other - by).abs() <= near) {
            return Some(by);
        }
        found.push(by)
    }
    None
}
/// About where in a chunk the bytes of its split form are.
enum Places {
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
            Shape::Plain => None,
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
