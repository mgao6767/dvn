//! The rows of a Parquet file, decoded where they are asked for.
//!
//! The `parquet` crate decodes the values. This module finds the pages and unpacks them
//! itself, for two reasons. The bytes come from the store a piece at a time, and a page
//! states how much memory it wants: what it says is checked against `LIMIT`, and against
//! the bytes that are there, before anything is allocated or given to the crate.
//!
//! A nested column has a value for each member or list element. Its levels put those
//! values back into rows.

mod dictionary;
mod groups;
mod key;
mod nested;
mod pages;
mod read;
mod shape;
mod values;

use super::{
    diff::{Answer, Number},
    layout::plain,
    parquet::{Footer, Node},
};
use crate::{Result, rows::Text};
use dictionary::{Dictionary, Values};
use nested::Batch;
use pages::{Feed, guarded};
use parquet::{
    basic::{Repetition, Type as Physical},
    column::{page::Page, reader::ColumnReader},
    schema::types::{ColumnDescPtr, ColumnDescriptor, ColumnPath, Type},
};
use shape::Shape;
use std::{ops::Range, sync::Arc};
use values::{Kind, Raw, logical};
use zstd_safe::DCtx;

pub(super) use values::{NULL, clock, day_of};

/// Largest page that is read, stored and unpacked. A dictionary counts with what its values
/// take in memory. Most writers aim at 1 MiB.
pub(super) const LIMIT: u64 = 16 << 20;

/// The same where several threads read. What is larger is left to one reader.
pub(super) const SMALL: u64 = 4 << 20;

/// Most that a reader of one column takes in memory under `SMALL`: a dictionary with what
/// is noted about it, a page as it is stored and unpacked, its lengths, and some values.
pub(super) const READER: usize = 24 << 20;

/// Longest header of a page. It may hold the smallest and the largest value.
const HEAD: u64 = 1 << 20;

/// Most rows of one row group for each byte that a column takes there.
const DENSE: u64 = 1 << 20;

/// Most values decoded at a time, and the bytes they may take.
const STEP: usize = 4096;
const SPARE: usize = 4 << 20;

/// Most text that a page may unpack to where values repeat the start of others.
const REPEATED: usize = 1 << 30;

/// Rows of one window when a column is compared.
pub(super) const WINDOW: u64 = 1 << 14;

/// Most stretches of rows that are told apart.
const STRETCHES: usize = 1 << 16;
pub(super) const NESTED: &str = "lists and structures are not compared";
pub(super) const DAMAGED: &str = "a page is damaged, or stored in a way that dvn does not know";
pub(super) const LARGE: &str = "a page is larger than 16 MiB";
const PACKED: &str = "it is compressed in a way that dvn does not know";

/// A column to be read, and how its values become cells.
#[derive(Clone)]
pub(crate) struct Cells {
    /// Its place in the footer.
    column: usize,
    kind: Kind,
    /// Whether the other version has another type, so that values are converted first.
    loose: bool,
    /// Whether its values are only shown. Then it takes no part in a row.
    shown: bool,
    /// Whether cells of numbers tell how large they are.
    pub near: bool,
    optional: bool,
    shape: Option<Shape>,
    stored: Physical,
    /// Length of a value, if its type sets one.
    length: usize,
    say: ColumnDescPtr,
}

/// Say to the crate what a column holds.
fn say(stored: Physical, length: usize, definition: i16, repetition: i16) -> Answer<ColumnDescPtr> {
    let leaf = Type::primitive_type_builder("", stored)
        .with_length(length as i32)
        .with_repetition(match (definition, repetition) {
            (0, _) => Repetition::REQUIRED,
            (_, 0) => Repetition::OPTIONAL,
            _ => Repetition::REPEATED,
        })
        .build()
        .map_err(|_| DAMAGED)?;
    let path = ColumnPath::new(Vec::new());
    let say = ColumnDescriptor::new(Arc::new(leaf), definition, repetition, path);
    Ok(Arc::new(say))
}

impl Cells {
    /// A null byte, which is 0 for a null, and the value or its hash.
    pub fn width(&self) -> usize {
        match self.shape.is_some() || self.loose || self.kind.wide() {
            _ if self.shown => 0,
            true => 33,
            false => 9,
        }
    }
    /// The number in a cell.
    pub fn number(&self, cell: &[u8]) -> Option<Number> {
        if !self.near || self.holds() != "number" || cell.first() != Some(&1) {
            return None;
        }
        let eight: [u8; 8] = *cell.last_chunk()?;
        Some(match self.kind {
            Kind::Int if self.width() == 9 => Number::Whole(i64::from_le_bytes(eight).into()),
            Kind::Unsigned if self.width() == 9 => Number::Whole(u64::from_le_bytes(eight).into()),
            _ => Number::Real(f64::from_le_bytes(eight)),
        })
    }
    /// Whether it holds numbers of 32 bits.
    pub fn narrow(&self) -> bool {
        self.shape.is_none() && self.kind == Kind::Single
    }
    /// What kind of values it holds, for a program.
    pub fn holds(&self) -> &'static str {
        if self.shape.is_some() {
            return "nested";
        }
        match self.kind {
            Kind::Bool => "boolean",
            Kind::Int | Kind::Unsigned | Kind::Half | Kind::Single | Kind::Double => "number",
            Kind::Decimal { .. } => "number",
            Kind::Date => "date",
            Kind::Time(_) => "time",
            Kind::Stamp(..) | Kind::OldStamp => "datetime",
            Kind::Interval => "interval",
            Kind::Uuid => "uuid",
            Kind::Text => "text",
            Kind::Bytes => "bytes",
        }
    }
    /// A column of one version whose values are only shown.
    pub fn shown(footer: &Footer<'_>, column: usize) -> Answer<Self> {
        let mut cells = Self::of(footer, column)?;
        cells.shown = true;
        Ok(cells)
    }
    fn of(footer: &Footer<'_>, column: usize) -> Answer<Self> {
        let path = &footer.columns[column];
        let node = path.last().ok_or(DAMAGED)?;
        let kind = Kind::of(node).ok_or(NESTED)?;
        let shape = Shape::of(path)?;
        let definition = path
            .iter()
            .filter(|n| matches!(n.says[2], Some(1 | 2)))
            .count() as i16;
        let repeated = path.iter().filter(|n| n.says[2] == Some(2)).count() as i16;
        let [stored, length, ..] = node.says;
        let (stored, length) = match stored {
            Some(0) => (Physical::BOOLEAN, 0),
            Some(1) => (Physical::INT32, 4),
            Some(2) => (Physical::INT64, 8),
            Some(3) => (Physical::INT96, 12),
            Some(4) => (Physical::FLOAT, 4),
            Some(5) => (Physical::DOUBLE, 8),
            Some(6) => (Physical::BYTE_ARRAY, 0),
            Some(7) => match length.and_then(|n| u64::try_from(n).ok()) {
                Some(n @ 1..=LIMIT) => (Physical::FIXED_LEN_BYTE_ARRAY, n as usize),
                _ => return Err(DAMAGED),
            },
            _ => return Err(DAMAGED),
        };
        Ok(Self {
            column,
            kind,
            loose: false,
            shown: false,
            near: false,
            optional: definition != 0,
            shape,
            stored,
            length,
            say: say(stored, length, definition, repeated)?,
        })
    }
    /// The same column of two versions, by its places. Equal values of both give equal
    /// cells, and other values give others.
    pub fn both(old: (&Footer<'_>, usize), new: (&Footer<'_>, usize)) -> Answer<(Self, Self)> {
        let (mut a, mut b) = (Self::of(old.0, old.1)?, Self::of(new.0, new.1)?);
        let loose = !a.kind.alike(b.kind) || a.shape != b.shape;
        (a.loose, b.loose) = (loose, loose);
        Ok((a, b))
    }
}

/// What a page says about itself.
#[derive(Clone)]
struct Head {
    kind: i64,
    /// Bytes it takes unpacked and in the file.
    size: u64,
    stored: u64,
    values: u64,
    encoding: i64,
    /// In the second version of pages: nulls, and the bytes that tell where they are, which
    /// are never compressed. Those that tell about lists come first.
    second: Option<(u64, u64, u64)>,
    levels: (i64, i64),
    rows: Option<u64>,
    packed: bool,
}

/// A page that is being decoded.
struct Open {
    reader: ColumnReader,
    feed: Feed,
    page: Page,
    dictionary: Option<Dictionary>,
    rows: Range<u64>,
    /// The next row that the reader gives.
    row: u64,
    step: usize,
    /// Values so far, or None once some were skipped.
    seen: Option<usize>,
    /// Values that the page must hold, if its length tells.
    count: Option<usize>,
    text: usize,
}

/// Where the reading of one column is.
struct Place {
    group: usize,
    /// Where the next page starts, and where the column ends in this row group.
    at: u64,
    end: u64,
    /// The rows of the page that was reached, and that page with where its values start.
    rows: Range<u64>,
    page: Option<(Head, u64)>,
    dictionary: Option<(Head, u64)>,
    open: Option<Open>,
    batch: Option<Batch>,
}

/// The rows of one version. Each is a run of cells of fixed widths, so that two rows with
/// equal bytes have equal values.
pub(super) struct Rows<'a, 'f, T> {
    footer: &'a Footer<'f>,
    text: T,
    columns: Vec<Cells>,
    /// The first row of each row group, and the number of rows.
    starts: Vec<u64>,
    places: Vec<Option<Place>>,
    /// Bytes of unpacked pages that are kept for the next rows, and how many may be.
    held: usize,
    most: usize,
    /// Largest page that is read.
    limit: u64,
    levels: Vec<i16>,
    zstd: Option<DCtx<'static>>,
}
impl<'a, 'f, T: Text> Rows<'a, 'f, T> {
    /// Bytes of a row.
    pub fn width(&self) -> usize {
        self.columns.iter().map(Cells::width).sum()
    }
    /// A value for a person, or None if it is null. `exact` is for one that reads like
    /// another value.
    pub fn show(&mut self, row: u64, column: usize, exact: bool) -> Result<Answer<Option<String>>> {
        let mut values = Values::new(self.columns[column].stored);
        let before = self.size(column);
        if let Err(why) = self.next(column, row, 1, &mut values)? {
            return Ok(Err(why));
        }
        let kind = self.columns[column].kind;
        let mut text = None;
        if let Some(batch) = self.batch(column) {
            text = batch.cell(row).map(str::to_owned)
        } else {
            values.each(&self.levels, |_, raw| text = Some(raw.show(kind, exact)));
        }
        self.settle(column, before);
        Ok(Ok(text))
    }
    /// A value for a program: all of it, exactly.
    pub fn full(&mut self, row: u64, column: usize) -> Result<Answer<Option<Vec<u8>>>> {
        let mut values = Values::new(self.columns[column].stored);
        let before = self.size(column);
        if let Err(why) = self.next(column, row, 1, &mut values)? {
            return Ok(Err(why));
        }
        let kind = self.columns[column].kind;
        let mut found = self
            .batch(column)
            .and_then(|b| b.cell(row))
            .map(|s| s.as_bytes().to_vec());
        values.each(&self.levels, |_, raw| {
            found = Some(match kind {
                Kind::Text | Kind::Bytes => raw.bytes().to_vec(),
                _ => raw.show(kind, false).into_bytes(),
            })
        });
        self.settle(column, before);
        Ok(Ok(found))
    }
    /// `most` is how many bytes of unpacked pages may be kept from one call to the next, and
    /// `limit` how many a page may have.
    pub fn new(
        footer: &'a Footer<'f>,
        text: T,
        columns: Vec<Cells>,
        (most, limit): (usize, u64),
    ) -> Self {
        let mut starts = vec![0];
        for rows in &footer.groups {
            starts.push(starts[starts.len() - 1] + rows)
        }
        Self {
            footer,
            text,
            places: columns.iter().map(|_| None).collect(),
            columns,
            starts,
            held: 0,
            most,
            limit,
            levels: Vec::new(),
            zstd: None,
        }
    }
}

/// Stretches of rows in their order. If there are too many, near ones become one.
#[derive(Default)]
pub(super) struct Stretches {
    pub rows: Vec<Range<u64>>,
    /// So many rows between two stretches do not keep them apart.
    gap: u64,
}

impl Stretches {
    pub fn with(gap: u64) -> Self {
        let rows = Vec::new();
        Self { rows, gap }
    }
    fn push(&mut self, rows: Range<u64>) {
        match self.rows.last_mut() {
            Some(last) if rows.start <= last.end + self.gap => last.end = last.end.max(rows.end),
            _ => self.rows.push(rows),
        }
        if self.rows.len() > STRETCHES {
            self.gap = 2 * self.gap + 1;
            for rows in std::mem::take(&mut self.rows) {
                self.push(rows)
            }
        }
    }
    /// The rows of both.
    pub fn join(self, other: Self) -> Self {
        let mut all = [self.rows, other.rows].concat();
        all.sort_unstable_by_key(|rows| rows.start);
        let mut out = Self {
            rows: Vec::new(),
            gap: self.gap.max(other.gap),
        };
        all.into_iter().for_each(|rows| out.push(rows));
        out
    }
}

/// What became of the values of a column.
pub(super) struct Found {
    /// In how many rows it holds another value.
    pub changed: u64,
    /// Where those are, with the same numbers in both versions.
    pub rows: Stretches,
}

/// Compare the values of one column, given by its places, in some row groups. Up to the last
/// of them, the row groups of both versions must have the same numbers of rows.
pub(super) fn compare<T: Text>(
    old: (&Footer<'_>, T, usize),
    new: (&Footer<'_>, T, usize),
    groups: impl Iterator<Item = usize>,
    limit: u64,
) -> Result<Answer<Found>> {
    let (a, b) = match Cells::both((old.0, old.2), (new.0, new.2)) {
        Ok(both) => both,
        Err(why) => return Ok(Err(why)),
    };
    let width = a.width();
    let room = (usize::MAX, limit);
    let mut old = Rows::new(old.0, old.1, vec![a], room);
    let mut new = Rows::new(new.0, new.1, vec![b], room);
    let mut found = Found {
        changed: 0,
        rows: Stretches::default(),
    };
    let (mut was, mut now) = (Vec::new(), Vec::new());
    for group in groups {
        let rows = old.starts[group]..old.starts[group + 1];
        debug_assert_eq!(rows, new.starts[group]..new.starts[group + 1]);
        let mut row = rows.start;
        while row < rows.end {
            let next = row..rows.end.min(row + WINDOW);
            for (rows, into) in [(&mut old, &mut was), (&mut new, &mut now)] {
                if let Err(why) = rows.read(next.clone(), into)? {
                    return Ok(Err(why));
                }
            }
            if was != now {
                let cells = was.chunks_exact(width).zip(now.chunks_exact(width));
                for (n, (a, b)) in cells.enumerate() {
                    if a != b {
                        found.changed += 1;
                        found.rows.push(row + n as u64..row + n as u64 + 1)
                    }
                }
            }
            row = next.end
        }
    }
    Ok(Ok(found))
}

#[cfg(test)]
pub(super) mod tests;
