//! A table of the rows that differ, for a person at a terminal.
//!
//! It follows the Tabular Diff Format of Frictionless Data: a column of tags says what
//! happened to each row, a row above the names says what happened to each column, and a
//! changed cell holds the old and the new value with an arrow between them.
//!
//! Nothing here holds all rows. They are gone through three times: to find the columns
//! that changed, to measure the columns that may fit, and to print.

mod render;
mod width;

use crate::{
    Result, Row, RowDiff, ShowItem, Value,
    diff::Span,
    found::{Each, Held, give},
    list::Entry,
    paint::{DIM, GREEN, PLAIN, Paint, RED, YELLOW},
};
use anstyle::Style;
use std::{collections::BTreeMap, io::Write, rc::Rc};
use width::Slot;

pub(crate) use crate::diff::Change as Mark;
pub(crate) use render::{print, print_full, print_json};

/// How wide the lines of a table may be, and whether they are coloured.
#[derive(Clone, Copy)]
pub(crate) struct Look {
    pub width: usize,
    pub color: bool,
}

impl Look {
    /// Text in a style, or as it is.
    pub fn paint(&self, style: Style, text: &str) -> String {
        Paint(self.color).style(style, text)
    }
    /// A line above or below the table.
    pub fn note(&self, out: &mut (impl Write + ?Sized), text: &str) -> Result<()> {
        Ok(writeln!(out, "  {}", self.paint(DIM, text))?)
    }
}

/// Where a column is in the old and in the new version. One of them has it at least.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Column {
    pub old: Option<usize>,
    pub new: Option<usize>,
    /// Whether it stands among other columns than before.
    pub moved: bool,
}

impl Column {
    fn tag(&self) -> (&'static str, Style) {
        match (self.old, self.new) {
            (None, _) => ("+++", GREEN),
            (_, None) => ("---", RED),
            _ if self.moved => (":", YELLOW),
            _ => ("", PLAIN),
        }
    }
    /// Whether the column itself came, went or moved.
    pub fn differs(&self) -> bool {
        self.moved || self.old.is_none() || self.new.is_none()
    }
}

/// All columns of two versions: those of the new one in its order, and each one that went
/// after the column that it followed. `shared` are the places of those that both have, in
/// the order of the old version.
pub(crate) fn columns(counts: (usize, usize), shared: &[(usize, usize)]) -> Vec<Column> {
    let steady = steady(shared);
    let mut new: Vec<Column> = (0..counts.1)
        .map(|n| Column {
            old: None,
            new: Some(n),
            moved: false,
        })
        .collect();
    for (&(i, j), steady) in shared.iter().zip(steady) {
        new[j].old = Some(i);
        new[j].moved = !steady
    }
    // Columns that went, by the column of the new version that they come after.
    let mut gone: BTreeMap<Option<usize>, Vec<Column>> = BTreeMap::new();
    let mut after = None;
    let mut places = shared.iter().peekable();
    for i in 0..counts.0 {
        match places.next_if(|place| place.0 == i) {
            Some(place) => after = Some(place.1),
            None => gone.entry(after).or_default().push(Column {
                old: Some(i),
                new: None,
                moved: false,
            }),
        }
    }
    let mut out = gone.remove(&None).unwrap_or_default();
    for (j, column) in new.into_iter().enumerate() {
        out.push(column);
        out.extend(gone.remove(&Some(j)).unwrap_or_default())
    }
    out
}

/// Which columns can be said to have stayed: as many as possible that follow each other as
/// before. The others moved.
fn steady(shared: &[(usize, usize)]) -> Vec<bool> {
    // The last column of the best run of each length, and what each column follows.
    let mut ends: Vec<usize> = Vec::new();
    let mut before = Vec::with_capacity(shared.len());
    for (n, place) in shared.iter().enumerate() {
        let len = ends.partition_point(|&end| shared[end].1 < place.1);
        before.push(len.checked_sub(1).map(|len| ends[len]));
        ends.truncate(ends.len().max(len));
        match ends.get_mut(len) {
            Some(end) => *end = n,
            None => ends.push(n),
        }
    }
    let mut found = vec![false; shared.len()];
    let mut next = ends.last().copied();
    while let Some(n) = next {
        found[n] = true;
        next = before[n]
    }
    found
}

/// A cell. Its text is escaped and short.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Cell {
    Value(String),
    Changed(String, String),
}

impl Cell {
    fn texts(&self) -> impl Iterator<Item = &str> {
        let (one, two) = match self {
            Cell::Value(text) => (text, None),
            Cell::Changed(was, now) => (was, Some(now)),
        };
        std::iter::once(one).chain(two).map(|text| text.as_str())
    }
}

/// A cell, and whether some of it is missing.
pub(crate) type Shown = (Cell, bool);

/// The rows to show. Everything about a row is asked after it was loaded.
pub(crate) trait Table {
    fn columns(&self) -> &[Column];
    /// The name of a column, or its number, in at most this many characters.
    fn name(&self, column: usize, most: usize) -> String;
    fn rows(&self) -> usize;
    /// The number of a change. None if the rows are no changes.
    fn number(&self, row: usize) -> Option<u64>;
    /// Where a row is.
    fn place(&self, row: usize) -> String;
    /// Where it is in the old and in the new version, as a number from 1.
    fn places(&self, row: usize) -> (Option<u64>, Option<u64>);
    fn load(&mut self, row: usize) -> Result<Mark>;
    /// Whether the row has the columns of the table. If not, it is shown as one text.
    fn aligned(&self) -> bool;
    /// The text of such a row, of about `most` characters.
    fn whole(&self, most: usize) -> Shown;
    /// Whether a changed row differs in a column that both versions have.
    fn differs(&self, column: usize) -> bool;
    /// A cell with values of at most this many characters. None if the version that the row
    /// is from lacks the column.
    fn cell(&mut self, column: usize, most: usize) -> Result<Option<Shown>>;
    /// Tell the exact values that the row has in the old version or, if true, in the new
    /// one.
    fn values(&mut self, new: bool, each: &mut dyn FnMut(Held<'_>)) -> Result<()>;
    /// How the lines of a changed row end, if not in the same way.
    fn endings(&self) -> Option<(&[u8], &[u8])> {
        None
    }
}

/// Characters of one value that are shown.
pub(crate) const VALUE: usize = 48;

/// The places of the columns in one version, in its order.
pub(crate) fn order(columns: &[Column], new: bool) -> Vec<usize> {
    let place = |c: &Column| if new { c.new } else { c.old };
    let mut all: Vec<usize> = columns.iter().filter_map(place).collect();
    all.sort_unstable();
    all
}

/// An old and a new row.
pub(crate) type Both = Rc<(Vec<u8>, Vec<u8>)>;

/// The bytes of the first rows shown, so that few rows are read more than once.
pub(crate) struct Kept {
    rows: Vec<Both>,
    room: usize,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            room: 8 << 20,
        }
    }
}

impl Kept {
    /// Read the rows of these changes side by side, as many as are kept. Those that are at
    /// most `near` apart in both versions are read together. `cost` is the memory for reading
    /// such a stretch, besides the rows themselves, and `bytes` tells how long they are.
    pub fn ahead(
        limits: (usize, usize),
        (entries, near): (&[Entry], u64),
        bytes: impl Fn(&Entry) -> u64,
        cost: impl Fn(&Span) -> usize,
        read: impl Fn(&[Entry]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> + Sync,
    ) -> Result<Self> {
        let mut kept = Self::default();
        let mut room = kept.room as u64;
        let fits = entries.iter().take_while(|entry| {
            let left = room.checked_sub(bytes(entry));
            room = left.unwrap_or(0);
            left.is_some()
        });
        let entries = &entries[..fits.count()];
        let close = |a: &Entry, b: &Entry| {
            b.old.start.saturating_sub(a.old.end) <= near
                && b.new.start.saturating_sub(a.new.end) <= near
        };
        crate::parallel::ordered(
            limits,
            |part: &&[Entry]| {
                let (a, b) = (&part[0], &part[part.len() - 1]);
                let size: u64 = part.iter().map(&bytes).sum();
                cost(&(a.old.start..b.old.end, a.new.start..b.new.end)) + size as usize
            },
            read,
            |rows| {
                rows.into_iter().for_each(|row| kept.put(Rc::new(row)));
                Ok(())
            },
            |push| entries.chunk_by(close).try_for_each(push),
        )?;
        Ok(kept)
    }
    fn put(&mut self, row: Both) {
        let len = row.0.len() + row.1.len();
        if len <= self.room {
            self.room -= len;
            self.rows.push(row)
        }
    }
    pub fn get(
        &mut self,
        n: usize,
        read: impl FnOnce(&mut Vec<u8>, &mut Vec<u8>) -> Result<()>,
    ) -> Result<Both> {
        if let Some(row) = self.rows.get(n) {
            return Ok(row.clone());
        }
        let mut row = (Vec::new(), Vec::new());
        read(&mut row.0, &mut row.1)?;
        let row = Rc::new(row);
        if n == self.rows.len() {
            self.put(row.clone())
        }
        Ok(row)
    }
}
struct Plan {
    /// Widths of the columns for numbers, places and tags, and what is left for the others.
    /// Rows that are no changes have neither numbers nor tags.
    number: Option<usize>,
    place: usize,
    tag: usize,
    room: usize,
    slots: Vec<Slot>,
    /// The arrow of each row.
    arrows: Vec<u8>,
    /// Columns that are not shown, and how many of them have changes.
    hidden: (usize, usize),
}

/// What a table leaves out.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct Left {
    /// Columns that are not shown, and how many of them have changes.
    pub columns: (usize, usize),
    /// Values of which only a part is shown.
    pub values: u64,
}

/// All that is known about a row, with its exact values as V.
struct Exact<V> {
    number: Option<u64>,
    mark: Mark,
    old: Option<(u64, V)>,
    new: Option<(u64, V)>,
    irregular: bool,
    differs: Vec<usize>,
    line_break: Option<(Vec<u8>, Vec<u8>)>,
}
fn exact<T: Table, V: PartialEq>(
    table: &mut T,
    n: usize,
    values: &impl Fn(&mut T, bool) -> Result<V>,
) -> Result<Exact<V>> {
    let columns = table.columns().len();
    let mark = table.load(n)?;
    let (old, new) = table.places(n);
    let mut side = |place: Option<u64>, new| {
        place
            .map(|place| Ok::<_, crate::Error>((place, values(table, new)?)))
            .transpose()
    };
    let (old, new) = (side(old, false)?, side(new, true)?);
    let aligned = table.aligned();
    let irregular = !aligned && columns != 0;
    let line_break = table.endings().map(|(a, b)| (a.to_vec(), b.to_vec()));
    let differs = match mark {
        Mark::Changed if aligned => (0..columns).filter(|&c| table.differs(c)).collect(),
        // The whole line is the only column.
        Mark::Changed if !irregular => {
            let same = old.as_ref().map(|o| &o.1) == new.as_ref().map(|n| &n.1);
            match line_break.is_some() && same {
                true => vec![],
                false => vec![0],
            }
        }
        _ => vec![],
    };
    Ok(Exact {
        number: table.number(n),
        mark,
        old,
        new,
        irregular,
        differs,
        line_break,
    })
}
fn kept<T: Table>(table: &mut T, new: bool) -> Result<Vec<Value>> {
    let mut all = Vec::new();
    table.values(new, &mut |value| all.push(value.keep()))?;
    Ok(all)
}

/// Changes as data.
pub(crate) fn changes<T: Table>(table: &mut T) -> Result<Vec<RowDiff>> {
    let side =
        |side: Option<(u64, Vec<Value>)>| side.map(|(number, values)| Row { number, values });
    let mut all = Vec::with_capacity(table.rows());
    for n in 0..table.rows() {
        let row = exact(table, n, &kept)?;
        all.push(RowDiff {
            n: row.number.unwrap_or(0),
            change: row.mark,
            old: side(row.old),
            new: side(row.new),
            differs: row.differs,
            irregular: row.irregular,
            line_break: row.line_break,
        })
    }
    Ok(all)
}

/// Rows of one file as data, one after another.
pub(crate) fn each_row<T: Table>(table: &mut T, each: &mut Each<'_, ShowItem>) -> Result<()> {
    for n in 0..table.rows() {
        let row = exact(table, n, &kept)?;
        if let Some((number, values)) = row.new {
            let irregular = row.irregular;
            let row = Row { number, values };
            give(each, ShowItem::Row { row, irregular })?
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
