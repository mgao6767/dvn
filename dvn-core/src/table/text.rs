//! Lines of fields between delimiters, such as CSV.
//!
//! A line is regular if it ends in LF, has the expected number of fields and, where the
//! shape says so, a CR before its LF. The split bytes hold the first field of every regular
//! line, each followed by LF, then the second fields, and so on, and at last all other
//! bytes in their order. A quote hides delimiters up to the next quote or the end of its
//! line. A field that holds a line break therefore makes two odd lines, which costs a
//! little space but lets a chunk start anywhere.

mod lines;

use super::{Split, number, varint};
use crate::{Result, bad, buffer::Buffer, format::Reader};
use lines::{put, starts};

const COLUMNS: std::ops::RangeInclusive<u64> = 2..=4096;

/// Bytes looked at together.
const BLOCK: usize = 64;

/// Delimiters that `detect` knows, the most likely one first.
const DELIMITERS: [u8; 4] = *b",\t;|";

/// The shape of a stretch of delimited text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Text {
    pub delimiter: u8,
    /// Fields of a regular line: 2 to 4096.
    pub columns: u16,
    /// Regular lines end in CR LF, and the split bytes leave out their CR.
    pub crlf: bool,
}

/// Which lines of a chunk were regular.
pub(crate) struct Side {
    /// Pairs of numbers as stored: odd bytes, and the regular rows after them.
    runs: Vec<u8>,
    odd: usize,
    rows: usize,
    bytes: usize,
}

impl Side {
    /// Regular lines.
    pub fn rows(&self) -> usize {
        self.rows
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

/// The shape of these bytes, which may start and end within a line. A guess.
pub(crate) fn detect(raw: &[u8]) -> Option<Text> {
    let head = &raw[..raw.len().min(4096)];
    let control = |b: &u8| b.is_ascii_control() && !b"\t\n\r".contains(b);
    if head.iter().any(control) {
        return None;
    }
    let lines = sample(raw);
    if lines.len() < 8 {
        return None;
    }
    let crlf = lines.iter().filter(|l| l.ends_with(b"\r\n")).count() * 2 > lines.len();
    let fields: Vec<_> = lines.iter().map(|line| fields(line)).collect();
    let mut best: Option<Text> = None;
    for (n, delimiter) in DELIMITERS.into_iter().enumerate() {
        let mut counts: Vec<u64> = fields.iter().map(|f| f[n]).collect();
        counts.sort_unstable();
        let median = counts[counts.len() / 2];
        let same = counts.iter().filter(|c| **c == median).count();
        if COLUMNS.contains(&median)
            && same * 5 >= counts.len() * 3
            && best.as_ref().is_none_or(|b| median > b.columns.into())
        {
            best = Some(Text {
                delimiter,
                columns: median as u16,
                crlf,
            })
        }
    }
    best
}

/// Up to 16 whole lines at each of four places, so that one odd stretch does not decide.
fn sample(raw: &[u8]) -> Vec<&[u8]> {
    /// Bytes read at one place, which bounds the time spent on data without lines.
    const REACH: usize = 128 << 10;
    let mut lines = Vec::with_capacity(64);
    let mut done = 0;
    for place in 0..4 {
        let start = done.max(raw.len() / 4 * place);
        let part = &raw[start..raw.len().min(start + REACH)];
        // Only a line feed before it shows that a line is whole.
        let cut = start == 0 || raw[start - 1] != b'\n';
        for (n, line) in part.split_inclusive(|b| *b == b'\n').enumerate() {
            if n == 16 + usize::from(cut) || !line.ends_with(b"\n") {
                break;
            }
            done = done.max(start) + line.len();
            if n > 0 || !cut {
                lines.push(line)
            }
        }
    }
    lines
}

/// Fields of a line for each of the known delimiters.
fn fields(line: &[u8]) -> [u64; 4] {
    let mut fields = [1; 4];
    let mut quoted = false;
    for b in line {
        if *b == b'"' {
            quoted = !quoted
        } else if !quoted && let Some(n) = DELIMITERS.iter().position(|d| d == b) {
            fields[n] += 1
        }
    }
    fields
}

impl Text {
    /// Bytes that a regular line loses.
    fn dropped(&self) -> usize {
        self.crlf.into()
    }
    pub fn split(&self, raw: &[u8]) -> Split {
        let lines = Lines::of(self, raw);
        let columns = usize::from(self.columns);
        let mut out = Buffer::new(raw.len() - lines.rows * self.dropped());
        let mut at = 0;
        for column in 0..columns {
            let last = column + 1 == columns;
            let end = 1 + if last { self.dropped() } else { 0 };
            for row in lines.starts.chunks_exact(columns + 1) {
                let from = row[column] as usize;
                let len = row[column + 1] as usize - end - from;
                put(&mut out, at, raw, from, len, b'\n');
                at += len + 1
            }
        }
        out[at..].copy_from_slice(&lines.odd);
        let mut side = Vec::with_capacity(lines.runs.len() + 4);
        varint(lines.count, &mut side);
        side.extend(lines.runs);
        Split { bytes: out, side }
    }
    /// Read the runs of a chunk of `len` bytes and refuse those that cannot belong to it.
    pub fn side(&self, r: &mut Reader<'_>, len: usize) -> Result<Side> {
        let wrong = || bad("invalid runs of regular lines");
        let count = number(r)?;
        let stored = r.0;
        // A run takes two bytes or more, so a false count ends this loop early.
        let (mut odd, mut rows) = (0u64, 0u64);
        for n in 0..count {
            let (o, r) = (number(r)?, number(r)?);
            if o == 0 && (n != 0 || r == 0) || r == 0 && n + 1 != count {
                return Err(wrong());
            }
            odd = odd.checked_add(o).ok_or_else(wrong)?;
            rows = rows.checked_add(r).ok_or_else(wrong)?;
        }
        let rest = (len as u64).checked_sub(odd).ok_or_else(wrong)?;
        let least = u64::from(self.columns) + self.dropped() as u64;
        let fits = match rows {
            0 => rest == 0,
            // `split` finds no regular lines in more than this.
            _ => len <= u32::MAX as usize && rows.checked_mul(least).is_some_and(|n| n <= rest),
        };
        if !fits {
            return Err(wrong());
        }
        // Neither number is above `len` now.
        let (odd, rows) = (odd as usize, rows as usize);
        Ok(Side {
            runs: stored[..stored.len() - r.0.len()].to_vec(),
            odd,
            rows,
            bytes: len - rows * self.dropped(),
        })
    }
    /// The inverse of `split`. It needs no quotes: line feeds alone end the fields.
    pub fn join(&self, side: &Side, bytes: &[u8]) -> Result<Buffer> {
        let wrong = || bad("columns disagree with the runs of regular lines");
        let columns = usize::from(self.columns);
        let fields = side.rows.checked_mul(columns).ok_or_else(wrong)?;
        let end = bytes.len().checked_sub(side.odd).ok_or_else(wrong)?;
        if bytes.len() != side.bytes || bytes.len() > u32::MAX as usize && fields != 0 {
            return Err(wrong());
        }
        let starts = starts(&bytes[..end], fields).ok_or_else(wrong)?;
        let mut out = Buffer::new(bytes.len() + side.rows * self.dropped());
        let (mut at, mut from, mut row) = (0, end, 0);
        let mut runs = Reader(&side.runs);
        while !runs.0.is_empty() {
            let odd = number(&mut runs)? as usize;
            let regular = number(&mut runs)? as usize;
            out[at..at + odd].copy_from_slice(&bytes[from..from + odd]);
            at += odd;
            from += odd;
            for first in row..row + regular {
                let mut field = first;
                for _ in 0..columns {
                    let start = starts[field] as usize;
                    let len = starts[field + 1] as usize - 1 - start;
                    put(&mut out, at, bytes, start, len, self.delimiter);
                    at += len + 1;
                    field += side.rows
                }
                // The last field got a delimiter too, where the line has to end.
                if self.crlf {
                    out[at - 1] = b'\r';
                    at += 1
                }
                out[at - 1] = b'\n'
            }
            row += regular
        }
        if at != out.len() {
            return Err(wrong());
        }
        Ok(out)
    }
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend([self.delimiter, self.crlf.into()]);
        varint(self.columns.into(), out)
    }
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        let head = r.take(2)?;
        let columns = number(r)?;
        if b"\n\r\"".contains(&head[0]) || head[1] > 1 || !COLUMNS.contains(&columns) {
            return Err(bad("invalid shape of delimited text"));
        }
        Ok(Self {
            delimiter: head[0],
            columns: columns as u16,
            crlf: head[1] == 1,
        })
    }
}

/// The lines of a chunk.
struct Lines {
    /// For every regular line where each field starts, and where the next line does.
    starts: Vec<u32>,
    rows: usize,
    /// All other lines.
    odd: Vec<u8>,
    /// The runs as stored, and how many they are.
    runs: Vec<u8>,
    count: u64,
    /// The run that is not stored yet.
    run: (usize, usize),
}

#[cfg(test)]
mod tests;
