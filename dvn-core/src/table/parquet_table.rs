//! The changed rows of two versions of a Parquet file, as a table.
//!
//! `parquet_rows` decodes the values. This module gives its rows to the walker in `diff`,
//! which knows nothing of columns that lie one after another. The columns that both
//! versions have are decoded for every row that may differ, and all others only for the
//! rows that are shown.
use super::{
    diff::{self, Answer, Number, Plan, Value},
    layout::{Column, Format, Kind},
    parquet::{Footer, Path},
    parquet_rows::{Cells, LIMIT, NESTED, READER, Rows, SMALL, WINDOW},
};
use crate::table::reader::{Coverage, Decode, NULL, Schema};
use crate::{Result, diff::Span, report::Report, rows::Text};
use std::borrow::Cow;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// Bytes of rows that are decoded ahead of the walker, and most rows of them.
const AHEAD: u64 = 8 << 20;
const BLOCK: u64 = 8 * WINDOW;

/// Opens the old version, or the new one if this is true.
pub(crate) type Opens<'a, T> = dyn Fn(bool) -> Result<T> + Sync + 'a;
/// What is to be said besides the rows, given how many of them differ.
pub(super) type Notes<'a> = dyn Fn(u64) -> Vec<String> + 'a;

/// Rows on their way to the walker. Every worker decodes some of the columns.
struct Ahead<'a, 'f, T> {
    workers: Vec<(Rows<'a, 'f, T>, Vec<u8>)>,
    /// The stretches of rows that the walker goes through.
    parts: Vec<Range<u64>>,
    /// The rows that are here.
    rows: Range<u64>,
    bytes: Vec<u8>,
}
impl<T: Text + Send> Ahead<'_, '_, T> {
    /// Give these rows if they are part of a long stretch. False if someone else has to
    /// read them, who then also finds out what is wrong with them.
    fn read(&mut self, wanted: &Range<u64>, width: usize, into: &mut Vec<u8>) -> Result<bool> {
        if self.workers.is_empty() {
            return Ok(false);
        }
        if wanted.start < self.rows.start || wanted.end > self.rows.end {
            let part = self.parts.partition_point(|part| part.end <= wanted.start);
            let part = match self.parts.get(part) {
                Some(part) if part.start <= wanted.start && wanted.end <= part.end => part,
                _ => return Ok(false),
            };
            if part.end - part.start < 2 * WINDOW || wanted.end - wanted.start < 2 {
                return Ok(false);
            }
            let most = (AHEAD / width as u64).min(BLOCK);
            let end = part.end.min(wanted.start + most).max(wanted.end);
            // The last of the rows before may be asked for again.
            let from = match self.rows.contains(&wanted.start) {
                true => self.rows.end,
                false => wanted.start,
            };
            let kept = (from - wanted.start) as usize * width;
            self.bytes.drain(..self.bytes.len() - kept);
            if !self.decode(from..end, width)? {
                (self.workers, self.bytes) = (Vec::new(), Vec::new());
                return Ok(false);
            }
            self.rows = wanted.start..end
        }
        let at = |row: u64| (row - self.rows.start) as usize * width;
        into.clear();
        into.extend_from_slice(&self.bytes[at(wanted.start)..at(wanted.end)]);
        Ok(true)
    }
    /// Append these rows to those that are here.
    fn decode(&mut self, rows: Range<u64>, width: usize) -> Result<bool> {
        let done: Vec<Result<Answer<()>>> = std::thread::scope(|scope| {
            let workers = self.workers.iter_mut();
            let watch = crate::watch::current();
            let running: Vec<_> = workers
                .map(|(worker, cells)| {
                    let rows = rows.clone();
                    let watch = watch.clone();
                    scope.spawn(move || crate::watch::within(watch, || worker.read(rows, cells)))
                })
                .collect();
            running
                .into_iter()
                .map(|t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                .collect()
        });
        for done in done {
            if done?.is_err() {
                return Ok(false);
            }
        }
        let from = self.bytes.len();
        self.bytes
            .resize(from + (rows.end - rows.start) as usize * width, 0);
        let mut start = 0;
        for (worker, cells) in &self.workers {
            let width_of = worker.width();
            let rows = self.bytes[from..].chunks_exact_mut(width);
            for (row, cells) in rows.zip(cells.chunks_exact(width_of)) {
                row[start..start + width_of].copy_from_slice(cells)
            }
            start += width_of
        }
        Ok(true)
    }
}

/// One version for the walker.
struct Side<'a, 'f, T> {
    rows: Rows<'a, 'f, T>,
    count: u64,
    width: usize,
    /// All columns of the file, and where each one is among those that are decoded.
    columns: Vec<Column>,
    places: Vec<Option<usize>>,
    cells: Vec<Option<Cells>>,
    ahead: Ahead<'a, 'f, T>,
    /// Why rows could not be read.
    why: Option<&'static str>,
    /// Columns that this version alone has and that could not be shown, with the reason.
    unread: BTreeSet<(usize, &'static str)>,
    notes: Option<&'a Notes<'a>>,
}
impl<'a, 'f, T: Text + Send> Side<'a, 'f, T> {
    /// `cells` are the columns that can be decoded, by their places in the footer.
    fn new(
        (footer, new): (&'a Footer<'f>, bool),
        open: &Opens<'_, T>,
        cells: Vec<Option<Cells>>,
        parts: Vec<Range<u64>>,
        (threads, room): (usize, usize),
    ) -> Result<Self> {
        let mut start = 0;
        let mut columns = Vec::with_capacity(cells.len());
        let mut places = Vec::with_capacity(cells.len());
        let mut decoded = 0;
        let all = cells.clone();
        for (path, cells) in footer.columns.iter().zip(&cells) {
            let width = cells.as_ref().map_or(0, Cells::width) as u32;
            columns.push(Column {
                name: named(path),
                start,
                width,
                kind: match cells {
                    Some(_) => Kind::Decoded,
                    None => Kind::Other,
                },
            });
            places.push(cells.is_some().then_some(decoded));
            decoded += usize::from(cells.is_some());
            start += width
        }
        let cells: Vec<Cells> = cells.into_iter().flatten().collect();
        // Pages are kept in an eighth of the memory for each version, and the workers have
        // a quarter.
        let most = room / 8;
        let shared: Vec<Cells> = cells.iter().filter(|c| c.width() != 0).cloned().collect();
        let count = threads.min(shared.len()).min(room / 4 / READER);
        let mut workers = Vec::new();
        if count > 1 && parts.iter().any(|part| part.end - part.start >= 2 * WINDOW) {
            for some in shared.chunks(shared.len().div_ceil(count)) {
                let room = (most / count, SMALL);
                let rows = Rows::new(footer, open(new)?, some.to_vec(), room);
                workers.push((rows, Vec::new()))
            }
        }
        Ok(Self {
            rows: Rows::new(footer, open(new)?, cells, (most, LIMIT)),
            count: footer.rows,
            width: start as usize,
            columns,
            places,
            cells: all,
            ahead: Ahead {
                workers,
                parts,
                rows: 0..0,
                bytes: Vec::new(),
            },
            why: None,
            unread: BTreeSet::new(),
            notes: None,
        })
    }
    fn text(&mut self, row: u64, column: usize, exact: bool) -> Result<String> {
        let Some(place) = self.places[column] else {
            return Ok(diff::SKIPPED.into());
        };
        Ok(match self.rows.show(row, place, exact)? {
            Ok(text) => text.unwrap_or_else(|| NULL.into()),
            Err(why) => {
                self.unread.insert((column, why));
                "(not readable)".into()
            }
        })
    }
}
impl<T: Text + Send> Schema for Side<'_, '_, T> {
    fn columns(&self) -> &[Column] {
        &self.columns
    }
    fn width(&self) -> usize {
        self.width
    }
    fn count(&self) -> u64 {
        self.count
    }
    fn coding(&self) -> (Format, bool) {
        (Format::Parquet, false)
    }
    fn holds(&self, column: usize) -> &'static str {
        self.cells[column].as_ref().map_or("nested", Cells::holds)
    }
    fn narrow(&self, column: usize) -> bool {
        self.cells[column].as_ref().is_some_and(Cells::narrow)
    }
}

impl<T: Text + Send> Decode for Side<'_, '_, T> {
    /// Cells of both versions are equal for equal values, whatever their types.
    fn value<'a>(&self, _: usize, cell: &'a [u8]) -> Cow<'a, [u8]> {
        cell.into()
    }
    fn amount(&self, column: usize, cell: &[u8]) -> Option<Number> {
        self.cells[column].as_ref()?.number(cell)
    }
    fn show(&mut self, row: u64, column: usize, _: &[u8]) -> Result<String> {
        self.text(row, column, false)
    }
    fn exact(&mut self, row: u64, column: usize, _: &[u8]) -> Result<String> {
        self.text(row, column, true)
    }
    fn full(&mut self, row: u64, column: usize, _: &[u8]) -> Result<Value> {
        let Some(place) = self.places[column] else {
            return Ok(Value::NotRead("nested"));
        };
        Ok(match self.rows.full(row, place)? {
            Ok(Some(value)) => Value::Text(value),
            Ok(None) => Value::Missing,
            Err(why) => Value::NotRead(why),
        })
    }
}

impl<T: Text + Send> Coverage for Side<'_, '_, T> {
    fn notes(&self, rows: u64) -> Option<Vec<String>> {
        Some(self.notes.map_or(Vec::new(), |notes| notes(rows)))
    }
    fn unread(&self) -> Vec<(String, &'static str)> {
        let name = |&(column, why): &(usize, _)| (self.columns[column].name.clone(), why);
        self.unread.iter().map(name).collect()
    }
}

impl<T: Text + Send> diff::Rows for Side<'_, '_, T> {
    fn locate(
        &mut self,
        key: &mut super::lookup::Key<'_>,
        blocks: &mut super::lookup::Blocks,
    ) -> Result<()> {
        self.rows.locate(key, blocks, |i, row| {
            let name = &self.columns[i].name;
            let column = self.places[i].ok_or_else(|| super::lookup::unread(name, row, NESTED))?;
            Ok((column, name))
        })
    }
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        if self.ahead.read(&rows, self.width, into)? {
            return Ok(true);
        }
        let read = self.rows.read(rows, into)?;
        self.why = read.err();
        Ok(read.is_ok())
    }
    /// Rows are not in one place of the file. They have numbers instead.
    fn offset(&mut self, _: u64) -> Result<Option<u64>> {
        Ok(None)
    }
}
/// The name of a column in the table.
pub(super) fn named(path: &Path<'_>) -> String {
    let names: Vec<&[u8]> = path.iter().map(|node| node.name).collect();
    String::from_utf8_lossy(&names.join(&b'.')).into_owned()
}
/// Whether columns of different paths have the same name, as `a.b` and the member `b` of
/// `a` do. The walker finds columns by their names.
fn ambiguous(a: &Footer<'_>, b: &Footer<'_>) -> bool {
    let mut paths: BTreeMap<String, &Path<'_>> = BTreeMap::new();
    let mut all = a.columns.iter().chain(&b.columns);
    all.any(|path| {
        let known = *paths.entry(named(path)).or_insert(path);
        !known.iter().map(|n| n.name).eq(path.iter().map(|n| n.name))
    })
}

/// As `diff::describe`, for the columns in `pairs`, which both versions have, and the rows
/// in `parts`, which hold all that may differ. `notes` come below the table.
pub(super) fn describe<T: Text + Send>(
    (a, b): (&Footer<'_>, &Footer<'_>),
    open: &Opens<'_, T>,
    (pairs, parts): (&[(usize, usize)], Vec<Span>),
    notes: &Notes<'_>,
    (limits, memory): ((usize, usize), usize),
    report: &mut Report<'_>,
) -> Result<Answer<()>> {
    if ambiguous(a, b) {
        return Ok(Err("two columns have the same name"));
    }
    let mut cells = (vec![None; a.columns.len()], vec![None; b.columns.len()]);
    let mut alone = (vec![true; a.columns.len()], vec![true; b.columns.len()]);
    for &(i, j) in pairs {
        (alone.0[i], alone.1[j]) = (false, false);
        match Cells::both((a, i), (b, j)) {
            Ok((mut x, mut y)) => {
                let near = report.opts.tolerance.is_some();
                (x.near, y.near) = (near, near);
                (cells.0[i], cells.1[j]) = (Some(x), Some(y))
            }
            Err(why) if why == NESTED => {}
            Err(why) => return Ok(Err(why)),
        }
    }
    for (footer, cells, alone) in [(a, &mut cells.0, alone.0), (b, &mut cells.1, alone.1)] {
        for (n, _) in alone.iter().enumerate().filter(|(_, alone)| **alone) {
            cells[n] = Cells::shown(footer, n).ok()
        }
    }
    let (x, y) = parts.iter().cloned().unzip();
    let mut old = Side::new((a, false), open, cells.0, x, limits)?;
    let mut new = Side::new((b, true), open, cells.1, y, limits)?;
    new.notes = Some(notes);
    if let Err(why) = diff::filled(&old, &new) {
        return Ok(Err(why));
    }
    let plan = Plan {
        parts,
        outside: (false, false),
        numbers: &mut diff::counted,
    };
    let told = diff::compare(&mut old, &mut new, plan, memory, None, report)?;
    Ok(told.map_err(|why| old.why.or(new.why).unwrap_or(why)))
}

/// Do a job with the rows of one file.
pub(super) fn single<T: Text + Send>(
    footer: &Footer<'_>,
    open: &Opens<'_, T>,
    limits: (usize, usize),
    job: &mut dyn FnMut(&mut dyn diff::Rows) -> Result<()>,
) -> Result<()> {
    let cells = (0..footer.columns.len()).map(|n| Cells::shown(footer, n).ok());
    job(&mut Side::new(
        (footer, true),
        open,
        cells.collect(),
        Vec::new(),
        limits,
    )?)
}

#[cfg(test)]
mod tests;
