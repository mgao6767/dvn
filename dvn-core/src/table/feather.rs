//! The rows of Feather files, for `diff` and `show`.
//!
//! A Feather file of version 2 is an Arrow file: batches of rows, each with its columns one
//! after another, and at the end a list of where the batches are. The Arrow crates unpack a
//! batch and check it. What they are not asked is how much a file may claim: before a batch
//! is unpacked, the sizes that it declares are held against the memory that dvn may use and
//! against the number of its rows.
//!
//! The walker gets rows of cells of a fixed width: a number, a moment, or a text if it is
//! short and else its digest. A long text is read from its batch when it is shown.

mod batch;
mod key;
mod values;

use super::{
    diff::{self, Answer, Number, Plan, Rows, Value},
    layout::{Column, Format, Kind as Shown},
    r_stream::answer,
    reader::{Coverage, Decode, Schema},
};
use crate::{
    Result,
    report::Report,
    rows::{self, Text, group},
};
use arrow_array::RecordBatch;
use arrow_ipc::{Block, reader::FileDecoder};
use std::borrow::Cow;
use std::{collections::BTreeSet, ops::Range};
use values::{Item, Kind, each, written};

const DAMAGED: &str = "the file is damaged, or written in a way that dvn does not know";
const CUT: &str = "the file ends too early";
const LARGE: &str = "a batch of its rows needs more memory than dvn may use";
const LONG: &str = "its list of batches or its columns are more than dvn reads";
const FOREIGN: &str = "it was written on a machine that orders bytes the other way";
const MAGIC: &[u8] = b"ARROW1";

/// Whether a file starts as an Arrow file does.
pub(crate) fn starts(head: &[u8]) -> bool {
    head.starts_with(b"ARROW1\0\0")
}

/// The most bytes of the list at the end of a file, and of what describes one batch.
const MOST: u64 = 64 << 20;

/// A column of a file.
struct Field {
    kind: Kind,
    /// What Arrow calls its type.
    says: String,
}

/// A batch: where it is, the rows of the file before it, and its rows.
struct Part {
    block: Block,
    first: u64,
    rows: u64,
}

/// The batch that was unpacked last for some purpose.
type Held = Option<(usize, RecordBatch)>;

/// One version for the walker.
struct Side<T> {
    text: T,
    size: u64,
    /// The most bytes that a batch may unpack to.
    room: usize,
    decoder: Option<FileDecoder>,
    /// Original column numbers in the batches we ask Arrow to decode.
    projection: Vec<usize>,
    fields: Vec<Field>,
    columns: Vec<Column>,
    width: usize,
    parts: Vec<Part>,
    rows: u64,
    /// For the rows that are compared, and for the values that are shown.
    held: Held,
    seen: Held,
    /// Why rows could not be read.
    why: Option<&'static str>,
    /// Columns that could not be read where they were shown, with the reason.
    unread: BTreeSet<(usize, &'static str)>,
    /// What to say below the table, apart from what follows from the number of rows. Only
    /// the new version says it.
    notes: Option<Vec<String>>,
    /// Whether all columns of both versions are compared, in their order.
    plain: bool,
}

/// Where the cell of a column is in a row, and its width.
fn place(column: &Column) -> (usize, usize) {
    (column.start as usize, column.width as usize)
}

impl<T: Text> Schema for Side<T> {
    fn columns(&self) -> &[Column] {
        &self.columns
    }
    fn width(&self) -> usize {
        self.width
    }
    fn count(&self) -> u64 {
        self.rows
    }
    fn coding(&self) -> (Format, bool) {
        (Format::Feather, false)
    }
    fn holds(&self, column: usize) -> &'static str {
        self.fields[column].kind.holds()
    }
    fn narrow(&self, column: usize) -> bool {
        self.fields[column].says == "Float32"
    }
}

impl<T: Text> Decode for Side<T> {
    /// Only a missing value looks another way among texts than among numbers.
    fn value<'a>(&self, _: usize, cell: &'a [u8]) -> Cow<'a, [u8]> {
        match Item::read(cell) {
            Item::Missing => Cow::Borrowed(&[]),
            _ => cell.into(),
        }
    }
    fn amount(&self, _: usize, cell: &[u8]) -> Option<Number> {
        match Item::read(cell) {
            Item::Real(v) => Some(Number::Real(v)),
            Item::Long(v) => Some(Number::Whole(v.into())),
            Item::Big(v) => Some(Number::Whole(v.into())),
            _ => None,
        }
    }
    fn show(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        self.shown((row, column), cell, false)
    }
    fn exact(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        self.shown((row, column), cell, true)
    }
    fn full(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Value> {
        if self.fields[column].kind == Kind::Other {
            return Ok(Value::NotRead("nested"));
        }
        let single = self.fields[column].says == "Float32";
        let value = self.with((row, column), cell, |kind, item| match item {
            Item::Text(text) => Value::Text(text.to_vec()),
            item => match written(kind, item, false, single) {
                Some(text) => Value::Text(text.into_bytes()),
                None => Value::Missing,
            },
        })?;
        Ok(value.unwrap_or_else(Value::NotRead))
    }
}

impl<T: Text> Coverage for Side<T> {
    fn notes(&self, rows: u64) -> Option<Vec<String>> {
        let Some(mut notes) = self.notes.clone() else {
            return Some(Vec::new());
        };
        if rows == 0 {
            notes.push(match self.plain && notes.is_empty() {
                true => "no value differs, only how the file was written".into(),
                false => "all other values in the rows are unchanged".into(),
            })
        }
        Some(notes)
    }
    fn unread(&self) -> Vec<(String, &'static str)> {
        let name = |&(column, why): &(usize, _)| (self.columns[column].name.clone(), why);
        self.unread.iter().map(name).collect()
    }
}

impl<T: Text> Rows for Side<T> {
    fn project(&mut self, columns: &[usize]) {
        let mut wanted = columns.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        if wanted == self.projection || wanted.is_empty() {
            return;
        }
        self.projection = wanted;
        self.decoder = self
            .decoder
            .take()
            .map(|d| d.with_projection(self.projection.clone()));
        self.held = None;
        self.seen = None;
        self.width = 0;
        for (i, column) in self.columns.iter_mut().enumerate() {
            column.start = self.width as u32;
            column.width = if self.projection.binary_search(&i).is_ok() {
                self.fields[i].kind.width() as u32
            } else {
                0
            };
            self.width += column.width as usize;
        }
    }
    fn locate(
        &mut self,
        key: &mut super::lookup::Key<'_>,
        _: &mut super::lookup::Blocks,
    ) -> Result<()> {
        self.search(key)
    }
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        match answer(self.load(rows, into))? {
            Ok(()) => Ok(true),
            Err(why) => {
                self.why = Some(why);
                Ok(false)
            }
        }
    }
    /// A row is in as many places as there are columns.
    fn offset(&mut self, _: u64) -> Result<Option<u64>> {
        Ok(None)
    }
}

/// What is said below the table about the columns that both versions have.
fn notes<T>(a: &Side<T>, b: &Side<T>, pairs: &[(usize, usize)]) -> Vec<String> {
    let mut notes = Vec::new();
    let mut say = |what: &str, names: Vec<String>| {
        if !names.is_empty() {
            let more = names.len().saturating_sub(12);
            let mut text = names[..names.len() - more].join(", ");
            if more != 0 {
                text.push_str(&format!(" and {} more", group(more as u64)))
            }
            notes.push(format!("{what}: {text}"))
        }
    };
    let both = || pairs.iter().map(|&(i, j)| (&a.fields[i], &b.fields[j], j));
    let name = |j: usize| rows::show(b.columns[j].name.as_bytes(), 48);
    let types = both().filter(|(x, y, _)| x.says != y.says);
    say(
        "columns of another type",
        types
            .map(|(x, y, j)| {
                let says = |f: &Field| rows::show(f.says.as_bytes(), 48);
                format!("{} ({} -> {})", name(j), says(x), says(y))
            })
            .collect(),
    );
    let nested = both().filter(|(x, y, _)| x.kind == Kind::Other || y.kind == Kind::Other);
    say(
        "nested columns are not compared",
        nested.map(|(_, _, j)| name(j)).collect(),
    );
    notes
}
type Opens<'a, T> = dyn Fn(bool) -> Result<T> + Sync + 'a;

/// Report what changed between two files, as `super::diff::describe` does. `memory` is for
/// windows of rows, and `room` for the batches. Returns why they cannot be compared if that
/// is so, and then nothing was written.
pub(crate) fn describe<T: Text + Send>(
    sizes: (u64, u64),
    open: &Opens<'_, T>,
    ((threads, room), memory): ((usize, usize), usize),
    report: &mut Report<'_>,
) -> Result<std::result::Result<(), String>> {
    let mut sides = crate::parallel::map(threads, &[false, true], |&new| {
        let size = if new { sizes.1 } else { sizes.0 };
        answer(Side::open(size, open(new)?, room / 2))
    })
    .into_iter();
    let mut next = |which| -> Result<std::result::Result<Side<T>, String>> {
        let side = sides.next().transpose()?.unwrap_or(Err(DAMAGED));
        let told =
            |why| format!("the {which} version is a Feather file that cannot be read: {why}");
        Ok(side.map_err(told))
    };
    let (mut old, mut new) = match (next("old")?, next("new")?) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(why), _) | (_, Err(why)) => return Ok(Err(why)),
    };
    let names = |side: &Side<T>| -> Vec<String> {
        let names = side.columns.iter().map(|c| crate::visible(&c.name));
        names.collect()
    };
    let (was, now) = (names(&old), names(&new));
    let renamed = match crate::report::renames(report.opts, &was, &now) {
        Ok(renamed) => renamed,
        Err(why) => return Ok(Err(why)),
    };
    let shared = diff::matched(&was, &now, &renamed);
    // A column that cannot be read in one version has no cells in the other either.
    for &(i, j) in &shared {
        if old.fields[i].kind == Kind::Other || new.fields[j].kind == Kind::Other {
            for (side, n) in [(&mut old, i), (&mut new, j)] {
                side.fields[n].kind = Kind::Other;
                side.columns[n].kind = Shown::Other
            }
        }
    }
    for side in [&mut old, &mut new] {
        side.width = 0;
        for (column, field) in side.columns.iter_mut().zip(&side.fields) {
            (column.start, column.width) = (side.width as u32, field.kind.width() as u32);
            side.width += field.kind.width()
        }
    }
    new.notes = Some(notes(&old, &new, &shared));
    new.plain = shared.len() == was.len()
        && shared.len() == now.len()
        && shared.is_sorted_by_key(|(_, j)| j);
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

/// Do a job with the rows of one file. `room` is the memory for its batches.
pub(crate) fn single<T: Text + Send>(
    size: u64,
    open: &Opens<'_, T>,
    room: usize,
    job: &mut dyn FnMut(&mut dyn Rows) -> Result<()>,
) -> Result<Answer<()>> {
    match answer(Side::open(size, open(true)?, room))? {
        Ok(mut side) => job(&mut side).map(Ok),
        Err(why) => Ok(Err(why)),
    }
}

#[cfg(test)]
mod tests {
    use super::values::NUMBER;
    use super::*;

    #[test]
    fn a_number_in_a_batch_matches_the_same_keys_as_its_cell() {
        for v in [-0.0, 0.0, -15.0, 0.1, 1e-9, 1e20, f64::INFINITY, f64::NAN] {
            for single in [true, false] {
                let mut cell = [0; NUMBER];
                let item = Item::Real(v);
                item.put(&mut cell);
                let value = written(Kind::Number, Item::read(&cell), false, single).unwrap();
                for text in ["0", "-0", "00", "-15", "NaN", "1e20", &value] {
                    let field = super::super::lookup::Field::new(0, text.as_bytes());
                    assert_eq!(item.matches(&field, Kind::Number, single), value == text);
                }
            }
        }
    }
}
