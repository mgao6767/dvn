//! Rows that differ between two versions of a file of lines.
//!
//! The chunks say where two versions differ. Inside those places this module compares
//! whole lines, through windows of a bounded size, so memory does not grow with the file.
//!
//! What it reports can be checked: take the old file, drop the removed lines and put in
//! the added ones, and the new file comes out. Everything between two reported lines has
//! been compared byte for byte. A report may hold more lines than the smallest one would,
//! for instance when a block of lines moved a long way. It never leaves a difference out.
//!
//! Where the first lines name other columns than before, lines are compared by the columns
//! that both versions have. Two rows are then equal if they agree in all of those, and the
//! columns that came or went are named once instead of with every row.

mod align;
mod delimited;
mod fields;
mod print;
mod records;
mod tally;
mod walk;

use crate::{
    Result,
    diff::Span,
    format::Id,
    guide::{Ask, Notes},
    list::Found,
};
use fields::{Names, content};
use std::ops::Range;

pub(crate) use align::{Values, read, resume, settle};
pub(crate) use delimited::{Record, Split, fields};
pub(crate) use fields::{lead, mix, pairs, pairs_of};
pub(crate) use print::{Again, came_and_went, last_line, listed, page, print, show, spelled};
pub(crate) use records::{may_be_delimited, multiline, sniff, sniff_records};
pub(crate) use tally::{
    EXAMPLES, changed_in, differing, everywhere, frequent, longer, silent, throughout,
};
pub(crate) use walk::{guided, pieces, plan, reading, starts, steps, walk};

/// How much one comparison holds at a time.
#[derive(Clone, Copy)]
pub(crate) struct Frame {
    /// Bytes of the first window. It doubles while no line in it finds a partner.
    pub first: usize,
    /// Every comparison has memory for windows of this length, and waits for that of longer
    /// ones.
    pub near: usize,
    /// Bytes of the largest window. A longer line is not taken for a row.
    pub most: usize,
    /// Most lines of one window.
    pub lines: usize,
    /// Bytes of a part that is compared on its own. A longer range is cut into parts.
    pub stride: u64,
    /// Bytes of old lines that are looked for in the new version to find a cut.
    pub needle: usize,
    /// How far from where they are expected those lines are looked for.
    pub reach: u64,
}
pub(crate) const FRAME: Frame = Frame {
    first: 8 << 10,
    near: 512 << 10,
    most: 4 << 20,
    lines: 1 << 16,
    stride: 8 << 20,
    needle: 2048,
    reach: 256 << 10,
};

/// One version of a file, read a piece at a time.
pub(crate) trait Text {
    /// Bytes from `at` to the end of its piece, or to `end`.
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]>;
    /// Copy exactly the requested bytes into a header or record buffer.
    /// Do not ask a piece index for the position after its last byte.
    fn fill(&mut self, into: &mut [u8], at: u64, size: u64) -> Result<()> {
        let outside = || crate::bad("read outside a file");
        let end = at
            .checked_add(into.len() as u64)
            .filter(|&end| end <= size)
            .ok_or_else(outside)?;
        let mut filled = 0;
        while filled < into.len() {
            let part = self.after(at + filled as u64, end)?;
            if part.is_empty() {
                return Err(outside());
            }
            let n = part.len().min(into.len() - filled);
            into[filled..filled + n].copy_from_slice(&part[..n]);
            filled += n;
        }
        Ok(())
    }
    /// Append the range a piece at a time. A short read leaves the
    /// available prefix in the buffer and returns false.
    fn append_range(&mut self, range: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        let mut at = range.start;
        while at < range.end {
            let part = self.after(at, range.end)?;
            if part.is_empty() {
                return Ok(false);
            }
            let n = (range.end - at).min(part.len() as u64) as usize;
            into.extend_from_slice(&part[..n]);
            at += n as u64;
        }
        Ok(true)
    }
    /// Bytes before `at`, back to the start of their piece, or to `begin`.
    fn before(&mut self, at: u64, begin: u64) -> Result<&[u8]>;
    /// The piece that holds `at`: its name, how far into it `at` is, and what is left of it.
    /// Two pieces of one name hold the same bytes.
    fn piece(&self, at: u64) -> (Id, u64, u64);
}

/// Within a known line or range, every step must advance. An empty
/// piece here means the source ended before its advertised length.
pub(crate) fn required(part: Result<&[u8]>) -> Result<&[u8]> {
    match part? {
        [] => Err(crate::bad("a file ended too early")),
        bytes => Ok(bytes),
    }
}

/// A line that only one version has, or a line and what it became. The side that has no
/// line is empty, and its range says where the line would be.
pub(crate) struct Row<'a> {
    pub old: Range<u64>,
    pub new: Range<u64>,
    pub was: &'a [u8],
    pub now: &'a [u8],
}

/// The columns that two versions of a table have in common, by name.
pub(crate) struct Shared {
    comma: u8,
    /// Where each of them is in the old and in the new version, in the order of the old one.
    places: Vec<(usize, usize)>,
    /// All columns of the old and of the new version.
    counts: (usize, usize),
    /// Whether all of them are where they were and rows have as many fields as before, as
    /// if columns were only renamed. Only then do equal lines hold equal rows.
    pub still: bool,
}

/// How the lines of two versions are split and what their fields are called.
pub(crate) struct Form {
    pub comma: Option<u8>,
    /// The columns by which rows are compared, if the names differ.
    pub shared: Option<Shared>,
    /// The names of the columns in the old and in the new version. None are given if a
    /// first line does not tell them.
    pub names: (Names, Names),
    /// Where the columns that both versions have are, in the order of the old one.
    places: Vec<(usize, usize)>,
    /// Fields that a row has in the old and in the new version.
    counts: (usize, usize),
    /// Whether rows are shown as lines, because their fields are no columns.
    whole: bool,
    /// Whether that is so because a quote is open where a line ends.
    quote: bool,
}

/// How far the versions agree around a range, so that it can be widened to whole lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Around {
    /// The versions hold the same bytes from here to the start of the range. None if the
    /// range starts a line.
    pub floor: Option<u64>,
    /// And from the end of the range to here. None if the range ends where a line does.
    pub ceiling: Option<u64>,
    /// Length of the old version.
    pub size: u64,
}

/// A range to compare, and what is around it.
pub(crate) type Job = (Span, Around);

/// How a comparison ended.
#[derive(Debug, PartialEq)]
pub(crate) enum Walk {
    /// From here on, no line has a partner within the largest windows. Only `pass` says so.
    Lost(u64, u64),
    Done,
    /// These are not lines of text. What was reported is to be ignored.
    NotText,
    /// A line reaches from this range into the next range that differs, or back into the
    /// one before, so they have to be compared as one.
    Stuck,
    /// A field goes on in the next line, so lines are not rows and cannot be compared by
    /// their columns. What was reported is to be ignored.
    Open,
}

/// Whole lines of one side, from where the comparison stands.
#[derive(Default)]
struct Window {
    bytes: Vec<u8>,
    /// Where each line ends.
    ends: Vec<u32>,
    /// Whether the lines reach the end of the range.
    whole: bool,
    /// If lines are compared by the columns that both versions have: those fields of each
    /// line, in the same order for both versions, and where they end.
    cells: Option<(Vec<u8>, Vec<u32>)>,
    /// Whether one of those lines ends within quotes.
    open: bool,
}

/// What happens to the next lines of two windows. Each step takes lines from the front.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Step {
    /// This many lines are equal.
    Same(usize),
    /// One old line became one new line.
    Changed,
    Removed,
    Added,
}

/// Bytes of a range that one worker reads.
pub(crate) struct Piece {
    bytes: Range<u64>,
    /// Where the range ends, which the last line of the piece may reach.
    end: u64,
    /// Where reading starts: at a line, or at a byte that may end one.
    from: u64,
    line: bool,
}

/// How the values of a line are found in one version.
pub(crate) struct Reading {
    comma: Option<u8>,
    /// Fields of a line, and which of them the other version has as well, in one order.
    count: usize,
    picks: Vec<usize>,
}

/// Note the lines of a piece. A line with other fields than the first one is left out, and
/// so is all that follows a line too long to be a row.
pub(crate) fn note<T: Text>(
    text: &mut T,
    piece: &Piece,
    reading: &Reading,
    ask: &Ask,
    frame: &Frame,
) -> Result<Notes> {
    let mut notes = Notes::new(ask);
    let (mut all, mut row) = (Vec::new(), Vec::new());
    let mut take = |line: &[u8], at: u64| {
        all.clear();
        match reading.comma {
            Some(comma) => all.extend(
                fields(content(line), comma)
                    .with_width(reading.count)
                    .map(mix),
            ),
            None => all.push(mix(content(line))),
        }
        if all.len() == reading.count {
            row.clear();
            row.extend(reading.picks.iter().map(|&n| all[n]));
            notes.take(ask, at, &row)
        }
    };
    let mut at = piece.from;
    // Whether a line starts at `from`, and what was read of it before this part.
    let (mut line, mut from, mut held) = (piece.line, at, Vec::new());
    while at < piece.end && (!line || from < piece.bytes.end) {
        let part = text.after(at, piece.end)?;
        if part.is_empty() {
            break;
        }
        let mut done = 0;
        while let Some(n) = memchr::memchr(b'\n', &part[done..]) {
            let rest = &part[done..done + n + 1];
            if line && held.is_empty() {
                take(rest, from)
            } else if line {
                held.extend_from_slice(rest);
                take(&held, from);
                held.clear()
            }
            done += n + 1;
            (line, from) = (true, at + done as u64);
            if from >= piece.bytes.end {
                break;
            }
        }
        if line && from < piece.bytes.end {
            held.extend_from_slice(&part[done..]);
            if held.len() > frame.most {
                break;
            }
        }
        at += part.len() as u64
    }
    Ok(notes)
}

/// What differs in one file: every row counted, and those kept that were asked for.
#[derive(Default)]
pub(crate) struct Tally {
    pub added: u64,
    pub removed: u64,
    pub changed: u64,
    /// Changed rows by column of the new version, for rows that have its columns.
    columns: Vec<u64>,
    /// Changed rows that do not have the columns of the table.
    reshaped: u64,
    /// Changed rows of which only the line break differs. A table does not show them.
    endings: u64,
    /// Bytes of all these rows in the old and in the new version.
    pub bytes: (u64, u64),
    /// Whether these are all rows of both versions, except for the names of the columns.
    pub all: bool,
    /// Whether one of these rows of the old and of the new version has no line break.
    open: (bool, bool),
    pub found: Found,
}

/// A number with its thousands apart.
pub(crate) fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',')
        }
        out.push(c)
    }
    out
}

#[cfg(test)]
mod tests;
