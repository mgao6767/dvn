//! Sheets of Excel workbooks, for `diff` and `show`.
//!
//! A workbook is read by the crate `calamine`, which keeps what it reads in memory. So
//! everything here has a limit, and a workbook beyond it is refused instead of read. A sheet
//! becomes delimited text with one line for each of its rows, and is compared and shown as
//! such text is.
//!
//! Values are taken as they are stored and not as they are formatted: a number in full, a
//! date as a date, and of a formula its last result. A text that reads like something else,
//! such as a number, starts with an apostrophe, which is how Excel marks it too. So two
//! cells are the same text only if they hold the same value of the same kind.

mod cells;
mod spaces;

use super::diff::Answer;
use super::layout::Format;
use crate::{
    Error, Result,
    format::{Id, id},
    rows::Text,
};
use calamine::{
    Data, DataRef, Reader, SheetType, SheetVisible, Xls, XlsError, XlsOptions, Xlsb, Xlsx,
};
use cells::{field, write};
use std::{
    collections::BTreeMap,
    io::{self, Read, Seek, SeekFrom},
    ops::Range,
    sync::{Arc, Mutex, PoisonError},
};

/// Whether a file starts as a workbook since Excel 2007 does, which is a ZIP archive.
pub(crate) fn zipped(head: &[u8]) -> bool {
    head.starts_with(b"PK\x03\x04") && !super::array::archive(head)
}

/// Whether a file starts as a workbook before Excel 2007 does. So do documents of Word,
/// and a workbook of today that has a password.
pub(crate) fn old(head: &[u8]) -> bool {
    head.starts_with(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1])
}
const LOCKED: &str = "the workbook has a password";
const LARGE: &str = "the workbook is larger than dvn reads within its memory limit";
const DAMAGED: &str = "the workbook cannot be read";
const NO_SHEET: &str = "the workbook has no sheet of cells";
const NO_CELLS: &str = "the sheet has no cells";

/// Parts that no workbook has more of.
const PARTS: usize = 1 << 16;

/// Bytes that a workbook may take in memory, given what a command may hold on its way.
pub(crate) fn room(memory: usize) -> usize {
    (memory / 4).clamp(64 << 20, 1 << 30)
}
type Failed = Arc<Mutex<Option<Error>>>;

/// A file for a crate that reads and seeks. Why it could not be read is kept, because the
/// crate only passes on that something went wrong.
struct Bytes<T> {
    text: T,
    size: u64,
    at: u64,
    failed: Failed,
}

impl<T: Text> Read for Bytes<T> {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.size || into.is_empty() {
            return Ok(0);
        }
        match self.text.after(self.at, self.size) {
            Ok(part) => {
                let n = part.len().min(into.len());
                into[..n].copy_from_slice(&part[..n]);
                self.at += n as u64;
                Ok(n)
            }
            Err(error) => {
                *self.failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(error);
                Err(io::Error::other("the file cannot be read"))
            }
        }
    }
}

impl<T> Seek for Bytes<T> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.size.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        let none = || io::Error::new(io::ErrorKind::InvalidInput, "no such place");
        self.at = at.ok_or_else(none)?;
        Ok(self.at)
    }
}

/// A sheet as text in memory, in pieces of a fixed length.
#[derive(Clone, Copy)]
pub(crate) struct Held<'a>(pub &'a [u8]);
const PIECE: u64 = 1 << 16;

impl Held<'_> {
    fn part(&self, range: Range<u64>) -> &[u8] {
        let stop = range.end.min(self.0.len() as u64) as usize;
        self.0.get(range.start as usize..stop).unwrap_or(&[])
    }
}

impl Text for Held<'_> {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        Ok(self.part(at..(at - at % PIECE + PIECE).min(end)))
    }
    fn before(&mut self, at: u64, begin: u64) -> Result<&[u8]> {
        let start = at.saturating_sub(1);
        Ok(self.part((start - start % PIECE).max(begin)..at))
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        let from = at - at % PIECE;
        let piece = self.part(from..from + PIECE);
        (
            id(b'B', piece),
            at - from,
            (from + piece.len() as u64).saturating_sub(at),
        )
    }
}

/// What was read of a workbook.
pub(crate) struct Book {
    /// How it is written: as Excel does today, or as it did before 2007.
    pub format: Format,
    /// Its sheets of cells, in their order.
    pub sheets: Vec<String>,
    /// The one that was asked for.
    pub chosen: usize,
    /// This sheet as delimited text.
    pub text: Vec<u8>,
    /// What every other sheet holds, by its name. None if it cannot be read.
    pub others: BTreeMap<String, Option<Id>>,
}

impl Book {
    pub fn name(&self) -> &str {
        &self.sheets[self.chosen]
    }
}
pub(crate) enum Opened {
    /// The file is no workbook.
    Not,
    /// Why its rows cannot be read.
    Refused(&'static str),
    Book(Book),
}

/// Read a sheet of a workbook: the one of this name, or the first one that is not hidden.
/// With `others`, the other sheets are read as well, to tell whether they changed. That the
/// file cannot be read, or that it has no such sheet, is an error.
pub(crate) fn read<T: Text>(
    (size, text): (u64, T),
    wanted: Option<&str>,
    others: bool,
    room: usize,
) -> Result<Opened> {
    let failed = Failed::default();
    let mut bytes = Bytes {
        text,
        size,
        at: 0,
        failed: failed.clone(),
    };
    let opened = super::contained(|| {
        let mut head = [0; 8];
        let read = bytes.read(&mut head).unwrap_or(0);
        bytes.at = 0;
        match &head[..read] {
            head if zipped(head) => packed(bytes, wanted, others, room),
            head if old(head) => binary(bytes, wanted, others, room),
            _ => Ok(Opened::Not),
        }
    });
    if let Some(error) = failed.lock().unwrap_or_else(PoisonError::into_inner).take() {
        return Err(error);
    }
    opened.unwrap_or(Ok(Opened::Refused(DAMAGED)))
}

/// Read a workbook as Excel writes it since 2007.
fn packed<T: Text>(
    bytes: Bytes<T>,
    wanted: Option<&str>,
    others: bool,
    room: usize,
) -> Result<Opened> {
    let Ok(mut archive) = zip::ZipArchive::new(bytes) else {
        return Ok(Opened::Not);
    };
    let has = |name: &[u8]| {
        let mut names = archive.file_names_raw();
        names.any(|other| other.eq_ignore_ascii_case(name))
    };
    // A binary workbook (.xlsb) is the same archive with parts in another notation.
    let binary = !has(b"xl/workbook.xml");
    if binary && !has(b"xl/workbook.bin") {
        return Ok(Opened::Not);
    }
    if archive.len() > PARTS {
        return Ok(Opened::Refused(LARGE));
    }
    // A sheet is read cell by cell, and every other part as a whole. No part unpacks to
    // more than the archive says.
    let mut whole = 0u64;
    for n in 0..archive.len() {
        let Ok(part) = archive.by_index_raw(n) else {
            return Ok(Opened::Refused(DAMAGED));
        };
        if !part.name_raw().starts_with(b"xl/worksheets/") {
            whole = whole.saturating_add(part.size())
        }
    }
    if whole > room as u64 {
        return Ok(Opened::Refused(LARGE));
    }
    // The two readers are two types with the same functions.
    macro_rules! cells {
        ($book:expr, $format:expr) => {{
            let Ok(mut book) = $book else {
                return Ok(Opened::Refused(DAMAGED));
            };
            let sheets = sheets(book.sheets_metadata());
            chosen(sheets, wanted, others, $format, |name| {
                let Ok(mut reader) = book.worksheet_cells_reader(name) else {
                    return Ok(Err(DAMAGED));
                };
                let mut found = Found::new(room);
                loop {
                    let cell = match reader.next_cell() {
                        Ok(Some(cell)) => cell,
                        Ok(None) => break,
                        Err(_) => return Ok(Err(DAMAGED)),
                    };
                    if !found.take(cell.get_position(), cell.get_value())? {
                        return Ok(Err(LARGE));
                    }
                }
                drop(reader);
                found.text()
            })
        }};
    }
    if !binary {
        match spaces::preserve(&mut archive, room) {
            Ok(Some(marked)) => return cells!(Xlsx::new(marked), Format::Excel),
            Ok(None) => {}
            Err(why) => return Ok(Opened::Refused(why)),
        }
    }
    let mut bytes = archive.into_inner();
    bytes.at = 0;
    match binary {
        false => cells!(Xlsx::new(bytes), Format::Excel),
        true => cells!(Xlsb::new(bytes), Format::Xlsb),
    }
}

/// The same for a workbook of Excel before 2007.
fn binary<T: Text>(
    bytes: Bytes<T>,
    wanted: Option<&str>,
    others: bool,
    room: usize,
) -> Result<Opened> {
    // The crate reads every sheet when it opens the file. What it holds then is a few
    // times the file, and a cell for every place between the first and the last one of a
    // sheet, which it also copies when it gives a sheet.
    if bytes.size > (room / 16) as u64 {
        return Ok(Opened::Refused(LARGE));
    }
    let mut options = XlsOptions::default();
    options.max_cells = room / (2 * size_of::<Data>());
    let mut book = match Xls::new_with_options(bytes, options) {
        Ok(book) => book,
        Err(XlsError::Password) => return Ok(Opened::Refused(LOCKED)),
        Err(XlsError::CellLimitExceeded { .. }) => return Ok(Opened::Refused(LARGE)),
        // Other files are made in the same way: documents of Word, and a workbook of today
        // that has a password.
        Err(XlsError::Cfb(_)) => return Ok(Opened::Not),
        Err(_) => return Ok(Opened::Refused(DAMAGED)),
    };
    let sheets = sheets(book.sheets_metadata());
    chosen(sheets, wanted, others, Format::Xls, |name| {
        let Ok(range) = book.worksheet_range(name) else {
            return Ok(Err(DAMAGED));
        };
        let mut found = Found::new(room);
        for (row, column, value) in range.used_cells() {
            let place = (row as u32, column as u32);
            if !found.take(place, &borrowed(value))? {
                return Ok(Err(LARGE));
            }
        }
        found.text()
    })
}
fn borrowed(value: &Data) -> DataRef<'_> {
    match value {
        Data::Int(v) => DataRef::Int(*v),
        Data::Float(v) => DataRef::Float(*v),
        Data::String(v) => DataRef::SharedString(v),
        Data::Bool(v) => DataRef::Bool(*v),
        Data::DateTime(v) => DataRef::DateTime(*v),
        Data::DateTimeIso(v) => DataRef::DateTimeIso(v.clone()),
        Data::DurationIso(v) => DataRef::DurationIso(v.clone()),
        Data::Error(v) => DataRef::Error(v.clone()),
        Data::Empty => DataRef::Empty,
    }
}

/// The sheets of cells with their names, and whether they are not hidden.
fn sheets(all: &[calamine::Sheet]) -> Vec<(String, bool)> {
    let sheets = all.iter().filter(|sheet| sheet.typ == SheetType::WorkSheet);
    sheets
        .map(|sheet| (sheet.name.clone(), sheet.visible == SheetVisible::Visible))
        .collect()
}

/// Read the sheet that was asked for, and the others if they are wanted. `cells` gives a
/// sheet as text.
fn chosen(
    sheets: Vec<(String, bool)>,
    wanted: Option<&str>,
    others: bool,
    format: Format,
    mut cells: impl FnMut(&str) -> Result<Answer<Vec<u8>>>,
) -> Result<Opened> {
    let chosen = match wanted {
        _ if sheets.is_empty() => return Ok(Opened::Refused(NO_SHEET)),
        Some(name) => {
            let found = sheets.iter().position(|(other, _)| other == name);
            found.ok_or_else(|| unknown(name, &sheets))?
        }
        None => sheets.iter().position(|(_, shown)| *shown).unwrap_or(0),
    };
    let text = match cells(&sheets[chosen].0)? {
        Ok(text) => text,
        Err(why) => return Ok(Opened::Refused(why)),
    };
    let mut rest = BTreeMap::new();
    for (n, (name, _)) in sheets.iter().enumerate() {
        if others && n != chosen {
            let held = match cells(name)? {
                Ok(text) => Some(id(b'B', &text)),
                Err(why) if why == NO_CELLS => Some(id(b'B', &[])),
                Err(_) => None,
            };
            rest.insert(name.clone(), held);
        }
    }
    Ok(Opened::Book(Book {
        format,
        sheets: sheets.into_iter().map(|(name, _)| name).collect(),
        chosen,
        text,
        others: rest,
    }))
}
fn unknown(name: &str, sheets: &[(String, bool)]) -> Error {
    const MOST: usize = 20;
    let mut names: Vec<_> = sheets
        .iter()
        .take(MOST)
        .map(|s| crate::word(&s.0))
        .collect();
    if sheets.len() > MOST {
        names.push(format!("and {} more", sheets.len() - MOST))
    }
    Error::invalid(format!(
        "the workbook has no sheet {}. It has: {}",
        crate::word(name),
        names.join(", ")
    ))
    .named("unknown-sheet")
}

/// The cells of a sheet that have a value.
struct Found {
    /// The row and the column of each, and the length of its text.
    cells: Vec<(u32, u32, u32)>,
    texts: Vec<u8>,
    /// Whether they came row by row.
    sorted: bool,
    room: usize,
}

impl Found {
    fn new(room: usize) -> Self {
        Self {
            cells: Vec::new(),
            texts: Vec::new(),
            sorted: true,
            room,
        }
    }
    /// Take a cell. False if there are more than fit.
    fn take(&mut self, (row, column): (u32, u32), value: &DataRef<'_>) -> Result<bool> {
        let from = self.texts.len();
        write(value, &mut self.texts);
        let Ok(length) = u32::try_from(self.texts.len() - from) else {
            return Ok(false);
        };
        if length == 0 {
            return Ok(true);
        }
        let last = self.cells.last();
        self.sorted &= last.is_none_or(|last| (last.0, last.1) < (row, column));
        self.cells.push((row, column, length));
        if self.cells.len().is_multiple_of(4096) {
            crate::watch::check()?
        }
        let held = self.texts.len() + self.cells.len() * size_of::<(u32, u32, u32)>();
        Ok(held <= self.room)
    }
    /// The sheet as delimited text: a line for each row from the first to the last one
    /// that has a value, and in it the columns from the first to the last one that has a
    /// value.
    fn text(self) -> Result<Answer<Vec<u8>>> {
        let Self {
            cells: found,
            texts,
            sorted,
            room,
        } = self;
        let (Some(top), Some(bottom), Some(left), Some(right)) = (
            found.iter().map(|cell| cell.0).min(),
            found.iter().map(|cell| cell.0).max(),
            found.iter().map(|cell| cell.1).min(),
            found.iter().map(|cell| cell.1).max(),
        ) else {
            return Ok(Err(NO_CELLS));
        };
        let width = u64::from(right - left) + 1;
        // Every cell takes a byte, with a value or without.
        let grid = (u64::from(bottom - top) + 1).saturating_mul(width);
        if grid.saturating_add(texts.len() as u64) > room as u64 {
            return Ok(Err(LARGE));
        }
        let mut at = 0;
        let placed = found.iter().map(move |&(row, column, length)| {
            let from = at;
            at += length as usize;
            (row, column, from..at)
        });
        // A sheet lists its cells row by row. One that does not is put in order, and of two
        // values for one cell the later one counts.
        let placed: Box<dyn Iterator<Item = (u32, u32, Range<usize>)> + '_> = match sorted {
            true => Box::new(placed),
            false => {
                let mut all: Vec<_> = placed.collect();
                all.sort_by_key(|cell| (cell.0, cell.1));
                all.dedup_by(|later, first| {
                    let same = (later.0, later.1) == (first.0, first.1);
                    if same {
                        first.2 = later.2.clone()
                    }
                    same
                });
                Box::new(all.into_iter())
            }
        };
        let mut out = Vec::with_capacity(grid as usize + texts.len());
        // The row that is being written, and how many of its values are.
        let (mut row, mut done) = (top, 0);
        let commas = |done: u64| done.min(width - 1);
        let end = |done: &mut u64, out: &mut Vec<u8>| {
            out.resize(out.len() + (width - 1 - commas(*done)) as usize, b',');
            out.push(b'\n');
            *done = 0
        };
        for (n, (r, column, text)) in placed.enumerate() {
            while row < r {
                end(&mut done, &mut out);
                row += 1
            }
            let before = u64::from(column - left);
            out.resize(out.len() + (before - done) as usize, b',');
            field(&texts[text], &mut out);
            done = before + 1;
            if done < width {
                out.push(b',')
            }
            if n.is_multiple_of(4096) {
                crate::watch::check()?
            }
        }
        end(&mut done, &mut out);
        Ok(Ok(out))
    }
}

#[cfg(test)]
mod tests;
