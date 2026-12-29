//! The rows of SPSS system files (sav and zsav), for `diff` and `show`.
//!
//! A file starts with a dictionary: a header, one record for each 8 bytes of a row, labels
//! and later additions such as long names. Then come the rows, each a run of cells of 8
//! bytes. Most files pack them: a byte of command stands for a small whole number, for
//! blanks or for a missing value, and only other cells are written out. A zsav file packs
//! that stream once more, in blocks of zlib that a list at its end finds.
//!
//! A packed row is found only by reading all rows before it. So the state of the reader is
//! noted every few thousand rows as it goes, and a row is read from the note before it.
//!
//! The walker gets rows of its own shape: 8 bytes for a number as the file has them, and
//! for a text its bytes without the gaps that the file leaves in a very long one.

mod dictionary;

use super::{
    diff::{self, Answer, Number, Plan, Rows, Value},
    layout::{Column, Format, Layout},
    r_stream::{Step, Stop, answer},
};
use crate::table::reader::{Coverage, Decode, Schema};
use crate::{Result, report::Report, rows::Text};
use std::borrow::Cow;
use std::ops::Range;

const DAMAGED: &str = "the file is damaged, or written in a way that dvn does not know";
const CUT: &str = "the file ends too early";
const EMPTY: &str = "the file has no variables";
const LONG: &str = "its dictionary or its rows are longer than dvn reads";

/// Whether a file starts as an SPSS system file does, packed twice or not.
pub(crate) fn starts(head: &[u8]) -> bool {
    head.starts_with(b"$FL2") || head.starts_with(b"$FL3")
}

/// Bytes that are held of the file at a time, if no block of zlib is longer.
const WINDOW: usize = 1 << 20;

/// The most that a block of zlib, a row or a part of the dictionary may be.
const MOST: u64 = 64 << 20;

/// Rows between two notes of where the reader is.
const STEP: u64 = 4096;

/// A very long text is cut into segments, one for every 252 bytes of its width. Each holds
/// 255 bytes of it, so the last ones may hold none.
const SEGMENT: usize = 252;
const HELD: usize = 255;

/// The bytes of a text of this width that are in one of its segments.
fn held(width: usize, segment: usize) -> usize {
    width.saturating_sub(HELD * segment).min(HELD)
}

/// A block of zlib: where its bytes would be in a file that is packed once, how many
/// they are, and where the block is in this file.
struct Block {
    at: u64,
    len: u64,
    from: u64,
    packed: u64,
}

/// The bytes of a file as one that is packed once at most would have them.
struct Feed<T> {
    text: T,
    /// Where these bytes end.
    end: u64,
    /// Empty unless the file is packed twice.
    blocks: Vec<Block>,
    held: Vec<u8>,
    base: u64,
}

impl<T: Text> Feed<T> {
    /// Bytes of the file itself. They must be there.
    fn raw(&mut self, mut at: u64, into: &mut [u8], size: u64) -> Step<()> {
        let mut done = 0;
        while done < into.len() {
            let part = self.text.after(at, size)?;
            if part.is_empty() {
                return Err(Stop::Why(CUT));
            }
            let n = part.len().min(into.len() - done);
            into[done..done + n].copy_from_slice(&part[..n]);
            done += n;
            at += n as u64
        }
        Ok(())
    }
    /// Hold the bytes around `at`. False if there are none.
    fn load(&mut self, at: u64) -> Step<bool> {
        if at >= self.end {
            return Ok(false);
        }
        self.held.clear();
        if self.blocks.is_empty() {
            let part = self.text.after(at, self.end)?;
            self.held.extend_from_slice(&part[..part.len().min(WINDOW)]);
            self.base = at;
            return Ok(!self.held.is_empty());
        }
        let n = self.blocks.partition_point(|b| b.at + b.len <= at);
        let Some(block) = self.blocks.get(n) else {
            return Ok(false);
        };
        let (start, len, from) = (block.at, block.len as usize, block.from);
        let mut packed = vec![0; block.packed as usize];
        let size = from + block.packed;
        self.raw(from, &mut packed, size)?;
        self.held.reserve_exact(len);
        let mut unpack = flate2::Decompress::new(true);
        let told = unpack.decompress_vec(&packed, &mut self.held, flate2::FlushDecompress::Finish);
        if !matches!(told, Ok(flate2::Status::StreamEnd)) || self.held.len() != len {
            self.held.clear();
            return Err(Stop::Why(DAMAGED));
        }
        self.base = start;
        Ok(true)
    }
    /// Fill `into` from `at` on. False if the bytes end before.
    fn fill(&mut self, mut at: u64, into: &mut [u8]) -> Step<bool> {
        let mut done = 0;
        while done < into.len() {
            let inside = at >= self.base && at - self.base < self.held.len() as u64;
            if !inside && !self.load(at)? {
                return Ok(false);
            }
            let from = (at - self.base) as usize;
            let n = (self.held.len() - from).min(into.len() - done);
            into[done..done + n].copy_from_slice(&self.held[from..from + n]);
            done += n;
            at += n as u64
        }
        Ok(true)
    }
}

/// Goes through the dictionary and takes its digest.
struct Walk<'a, T> {
    feed: &'a mut Feed<T>,
    at: u64,
    big: bool,
    digest: blake3::Hasher,
    /// Whether what is read now says something that the rows do not.
    counts: bool,
}

impl<T: Text> Walk<'_, T> {
    fn take(&mut self, into: &mut [u8]) -> Step<()> {
        if !self.feed.fill(self.at, into)? {
            return Err(Stop::Why(CUT));
        }
        if self.counts {
            self.digest.update(into);
        }
        self.at += into.len() as u64;
        Ok(())
    }
    fn bytes(&mut self, len: u64) -> Step<Vec<u8>> {
        if len > MOST {
            return Err(Stop::Why(LONG));
        }
        let mut bytes = vec![0; len as usize];
        self.take(&mut bytes)?;
        Ok(bytes)
    }
    fn skip(&mut self, mut len: u64) -> Step<()> {
        let mut part = [0; 4096];
        while len > 0 {
            let n = len.min(part.len() as u64) as usize;
            self.take(&mut part[..n])?;
            len -= n as u64
        }
        Ok(())
    }
    fn int(&mut self) -> Step<i32> {
        let mut bytes = [0; 4];
        self.take(&mut bytes)?;
        Ok(match self.big {
            true => i32::from_be_bytes(bytes),
            false => i32::from_le_bytes(bytes),
        })
    }
    /// A count, which is not negative.
    fn count(&mut self) -> Step<u64> {
        u64::try_from(self.int()?).map_err(|_| Stop::Why(DAMAGED))
    }
    fn long(&mut self) -> Step<u64> {
        let mut bytes = [0; 8];
        self.take(&mut bytes)?;
        let value = match self.big {
            true => i64::from_be_bytes(bytes),
            false => i64::from_le_bytes(bytes),
        };
        u64::try_from(value).map_err(|_| Stop::Why(DAMAGED))
    }
}

/// Where the rows of a file are and what is in them.
struct Table {
    big: bool,
    /// What a command of the packed stream is more than its number.
    bias: f64,
    packed: bool,
    /// Where the rows start, and how many 8 bytes a row has in the file.
    data: u64,
    cells: usize,
    rows: Option<u64>,
    columns: Vec<Column>,
    /// Bytes of a row for the walker, and which bytes of a row of the file they are: where
    /// from, where to and how many.
    width: usize,
    pieces: Vec<(usize, usize, usize)>,
    /// A digest of the dictionary without what follows from the rows.
    digest: [u8; 32],
}

/// The blocks of a file that is packed twice, from the list at its end.
fn blocks<T: Text>(feed: &mut Feed<T>, data: u64, size: u64, big: bool) -> Step<Vec<Block>> {
    let mut walk = Walk {
        feed,
        at: data,
        big,
        digest: blake3::Hasher::new(),
        counts: false,
    };
    let (start, list, len) = (walk.long()?, walk.long()?, walk.long()?);
    if start != data || list < data + 24 || list.checked_add(len).is_none_or(|end| end > size) {
        return Err(Stop::Why(DAMAGED));
    }
    walk.at = list;
    walk.skip(20)?;
    let count = walk.count()?;
    if len != 24 + 24 * count {
        return Err(Stop::Why(DAMAGED));
    }
    let mut blocks = Vec::new();
    let mut next = data;
    for _ in 0..count {
        let (at, from) = (walk.long()?, walk.long()?);
        let (len, packed) = (walk.count()?, walk.count()?);
        let end = from.checked_add(packed).ok_or(Stop::Why(DAMAGED))?;
        if at != next || len == 0 || from < data + 24 || end > list {
            return Err(Stop::Why(DAMAGED));
        }
        if len > MOST || packed > MOST {
            return Err(Stop::Why(LONG));
        }
        next = at + len;
        blocks.push(Block {
            at,
            len,
            from,
            packed,
        })
    }
    Ok(blocks)
}

/// Where the reader of a packed stream is: the next byte, the commands that it read last,
/// and how many of them are done.
#[derive(Clone, Copy)]
struct Mark {
    at: u64,
    codes: [u8; 8],
    next: u8,
}

/// One version for the walker.
struct Side<T> {
    feed: Feed<T>,
    table: Table,
    /// Shows the values. It finds no row.
    layout: Layout,
    /// Where the reader is, and the row that comes next there.
    now: Mark,
    row: u64,
    /// Where it was before every `STEP` rows, as far as it got.
    marks: Vec<Mark>,
    /// A row as the file has it.
    raw: Vec<u8>,
    /// Why rows could not be read.
    why: Option<&'static str>,
    /// Whether the other version has another dictionary.
    other: bool,
}

impl<T: Text> Side<T> {
    fn open(size: u64, text: T) -> Step<Self> {
        let mut feed = Feed {
            text,
            end: size,
            blocks: Vec::new(),
            held: Vec::new(),
            base: 0,
        };
        let table = Table::read(&mut feed)?;
        let start = Mark {
            at: table.data,
            codes: [0; 8],
            next: 8,
        };
        let mut side = Self {
            layout: Layout {
                format: Format::Spss,
                size,
                big_endian: table.big,
                columns: table.columns.clone(),
                row: table.width as u32,
                rows: 0,
                start: 0,
                start_row: 0,
                page: 0,
                lead: 0,
                per_page: 0,
                early: Vec::new(),
                deleted: 0,
                gone: [].into(),
                runs: Vec::new().into(),
            },
            raw: vec![0; table.cells * 8],
            feed,
            table,
            now: start,
            row: 0,
            marks: vec![start],
            why: None,
            other: false,
        };
        // A file that does not say how many rows it has is read to its end once.
        if side.table.rows.is_none() {
            while side.next()? {}
            side.table.rows = Some(side.row)
        }
        side.layout.rows = side.table.rows.unwrap_or(0);
        Ok(side)
    }
    /// Read the row at which the reader is into `raw`. False if the rows end before it.
    fn next(&mut self) -> Step<bool> {
        let table = &self.table;
        if !table.packed {
            let at = table.data + self.row * self.raw.len() as u64;
            if !self.feed.fill(at, &mut self.raw)? {
                return Ok(false);
            }
            self.row += 1;
            return Ok(true);
        }
        if self.row.is_multiple_of(STEP) && self.row / STEP == self.marks.len() as u64 {
            self.marks.push(self.now)
        }
        let number = |v: f64| match table.big {
            true => v.to_be_bytes(),
            false => v.to_le_bytes(),
        };
        let mark = &mut self.now;
        for (n, cell) in self.raw.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            loop {
                if mark.next == 8 {
                    let mut codes = [0; 8];
                    if !self.feed.fill(mark.at, &mut codes)? {
                        return if n == 0 {
                            Ok(false)
                        } else {
                            Err(Stop::Why(CUT))
                        };
                    }
                    (mark.at, mark.codes, mark.next) = (mark.at + 8, codes, 0)
                }
                let code = mark.codes[usize::from(mark.next)];
                mark.next += 1;
                match code {
                    0 => continue,
                    // The end of the rows, which stays the end.
                    252 if n == 0 => {
                        mark.next -= 1;
                        return Ok(false);
                    }
                    252 => return Err(Stop::Why(CUT)),
                    253 => {
                        if !self.feed.fill(mark.at, cell)? {
                            return Err(Stop::Why(CUT));
                        }
                        mark.at += 8
                    }
                    254 => cell.fill(b' '),
                    255 => cell.copy_from_slice(&number(-f64::MAX)),
                    code => cell.copy_from_slice(&number(f64::from(code) - table.bias)),
                }
                break;
            }
        }
        self.row += 1;
        Ok(true)
    }
    /// Put the reader before a row.
    fn seek(&mut self, row: u64) -> Step<()> {
        if !self.table.packed {
            self.row = row;
            return Ok(());
        }
        let noted = (row / STEP).min(self.marks.len() as u64 - 1);
        if row < self.row || noted * STEP > self.row {
            (self.now, self.row) = (self.marks[noted as usize], noted * STEP)
        }
        while self.row < row {
            if !self.next()? {
                return Err(Stop::Why(CUT));
            }
        }
        Ok(())
    }
    /// Add these rows to `into`, as the walker has them.
    fn rows(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Step<()> {
        if rows.end > self.table.rows.unwrap_or(0) {
            return Err(Stop::Why(CUT));
        }
        self.seek(rows.start)?;
        for _ in rows {
            if !self.next()? {
                return Err(Stop::Why(CUT));
            }
            let start = into.len();
            into.resize(start + self.table.width, 0);
            for &(from, to, len) in &self.table.pieces {
                into[start + to..start + to + len].copy_from_slice(&self.raw[from..from + len])
            }
        }
        Ok(())
    }
}

impl<T: Text> Schema for Side<T> {
    fn columns(&self) -> &[Column] {
        &self.layout.columns
    }
    fn width(&self) -> usize {
        self.table.width
    }
    fn count(&self) -> u64 {
        self.layout.rows
    }
    fn coding(&self) -> (Format, bool) {
        (Format::Spss, self.table.big)
    }
}

impl<T: Text> Decode for Side<T> {
    fn value<'a>(&self, column: usize, cell: &'a [u8]) -> Cow<'a, [u8]> {
        self.layout.value(&self.layout.columns[column], cell).into()
    }
    fn amount(&self, column: usize, cell: &[u8]) -> Option<Number> {
        let number = self.layout.number(&self.layout.columns[column], cell);
        number.map(Number::Real)
    }
    fn show(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<String> {
        Ok(self.layout.show(&self.layout.columns[column], cell))
    }
    fn exact(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<String> {
        Ok(self.layout.exact(&self.layout.columns[column], cell))
    }
    fn full(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<Value> {
        Ok(self.layout.full(&self.layout.columns[column], cell))
    }
    fn matches(&self, field: &super::lookup::Field<'_>, cell: &[u8]) -> Option<bool> {
        field.fixed(&self.layout, &self.columns()[field.column], cell)
    }
}

impl<T: Text> Coverage for Side<T> {
    fn notes(&self, _: u64) -> Option<Vec<String>> {
        let note = "labels, formats or other parts of the dictionary differ";
        Some(match self.other {
            true => vec![note.into()],
            false => Vec::new(),
        })
    }
}

impl<T: Text> Rows for Side<T> {
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        match answer(self.rows(rows, into))? {
            Ok(()) => Ok(true),
            Err(why) => {
                self.why = Some(why);
                Ok(false)
            }
        }
    }
    /// A packed row is nowhere that could be named.
    fn offset(&mut self, _: u64) -> Result<Option<u64>> {
        Ok(None)
    }
}
type Opens<'a, T> = dyn Fn(bool) -> Result<T> + Sync + 'a;

/// Report what changed between two files, as `super::diff::describe` does. `memory` is for
/// windows of rows. Returns why they cannot be compared if that is so, and then nothing was
/// written.
pub(crate) fn describe<T: Text + Send>(
    sizes: (u64, u64),
    open: &Opens<'_, T>,
    ((threads, _), memory): ((usize, usize), usize),
    report: &mut Report<'_>,
) -> Result<std::result::Result<(), String>> {
    let mut sides = crate::parallel::map(threads, &[false, true], |&new| {
        let size = if new { sizes.1 } else { sizes.0 };
        answer(Side::open(size, open(new)?))
    })
    .into_iter();
    let mut next = |which| -> Result<std::result::Result<Side<T>, String>> {
        let side = sides.next().transpose()?.unwrap_or(Err(DAMAGED));
        let told = |why| format!("the {which} version is an SPSS file that cannot be read: {why}");
        Ok(side.map_err(told))
    };
    let (mut old, mut new) = match (next("old")?, next("new")?) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(why), _) | (_, Err(why)) => return Ok(Err(why)),
    };
    new.other = old.table.digest != new.table.digest;
    if let Err(why) = diff::filled(&old, &new) {
        return Ok(Err(why.into()));
    }
    let plan = Plan {
        parts: match report.opts.key.is_empty() {
            true => vec![(0..old.count(), 0..new.count())],
            false => Vec::new(),
        },
        outside: (false, false),
        numbers: &mut diff::counted,
    };
    let told = diff::compare(&mut old, &mut new, plan, memory, None, report)?;
    Ok(told.map_err(|why| old.why.or(new.why).unwrap_or(why).to_string()))
}

/// Do a job with the rows of one file.
pub(crate) fn single<T: Text + Send>(
    size: u64,
    open: &Opens<'_, T>,
    job: &mut dyn FnMut(&mut dyn Rows) -> Result<()>,
) -> Result<Answer<()>> {
    match answer(Side::open(size, open(true)?))? {
        Ok(mut side) => job(&mut side).map(Ok),
        Err(why) => Ok(Err(why)),
    }
}
