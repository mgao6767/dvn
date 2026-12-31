//! The changed rows and columns of two versions of a table with fixed rows.
//!
//! Columns are matched by name. If all of them are where they were, only the rows within
//! the stretches that differ are read. Otherwise equal bytes say nothing about equal
//! values, and every row is compared by the columns that both versions have.
//!
//! With `DiffOptions::key`, rows are not paired by their order but by the values of some
//! columns, in `keyed`.
//!
//! Whatever is not compared is named: long strings, rows marked as deleted, and what the
//! file holds outside its rows.

mod columns;
mod compare;
mod decoded;
mod display;
#[path = "ident.rs"]
pub(crate) mod ident;
mod keyed;
mod listing;
mod partition;
mod summary;
mod tally;
mod values;
mod version;
mod walk;

use super::{
    layout::{Column, Format, Layout},
    show::Mark,
    stata::Long,
};
use crate::{
    Result,
    diff::Span,
    list::{Entry, Found, Pick},
    report::Report,
    rows::Text,
};
use columns::{outside, suspects};
use std::ops::Range;
use values::decimals;

pub(crate) use super::reader::{Answer, Number, Rows};
pub(crate) use crate::Value;
pub(super) use columns::differ;
pub(crate) use columns::{matched, place, still};
pub(crate) use compare::{compare, filled};
pub(super) use decoded::{Comparison, all_rows, compare_decoded, open_pair};
pub(crate) use display::{SKIPPED, Sheet, not_readable};
pub(super) use summary::{column_list, note_columns};

/// What the rows themselves do not tell the walker.
pub(crate) struct Plan<'a> {
    /// The rows that may differ, old and new, in order. All others are equal.
    pub parts: Vec<Span>,
    /// Whether the files differ before their rows, and after them.
    pub outside: (bool, bool),
    /// Tells the numbers of rows that are listed.
    pub numbers: &'a mut Numbers<'a>,
}

/// How many rows come before each of these that the walker did not see. The second one is
/// the last that will be asked for. None if it takes too long to count them, and then the
/// list says where the rows start in the file.
pub(crate) type Numbers<'a> = dyn FnMut(&[Entry], &Entry) -> Result<Answer<Option<Vec<u64>>>> + 'a;

/// The answer where a source counts all rows from the first one on.
pub(crate) fn counted(entries: &[Entry], _: &Entry) -> Result<Answer<Option<Vec<u64>>>> {
    Ok(Ok(Some(vec![0; entries.len()])))
}

/// The number that a listed row has in the version that it is from.
pub(crate) fn own(entry: &Entry) -> u64 {
    match entry.mark {
        Mark::Removed => entry.old.start,
        _ => entry.new.start,
    }
}

/// Report what changed. `ranges` are the stretches, old and new, in which the two versions
/// may differ. Outside them they are equal. Returns why the tables cannot be compared if
/// that is so, and then nothing was written.
pub(crate) fn describe<T: Text>(
    old: (&Layout, &mut T),
    new: (&Layout, &mut T),
    ranges: &[Span],
    memory: usize,
    readers: Option<&Readers<'_, T>>,
    report: &mut Report<'_>,
) -> Result<Answer<()>> {
    let (mut old, mut new) = (Version::open(old.0, old.1)?, Version::open(new.0, new.1)?);
    if let Err(why) = filled(&old, &new) {
        return Ok(Err(why));
    }
    if !old.sound() || !new.sound() {
        return Ok(Err(ASTRAY));
    }
    // A worker opening another view would need its own index of the long strings.
    let indexed = old.long.is_some() || new.long.is_some();
    let readers = readers.filter(|_| !indexed);
    let memory = if indexed { memory / 2 } else { memory };
    // With deleted rows left out, a row is not where its number puts it in the other
    // version, so equal bytes at a place are not equal rows of a number.
    let apart = !old.layout.gone.is_empty() || !new.layout.gone.is_empty();
    let parts = match !apart && report.opts.key.is_empty() && still(&old, &new, report.opts) {
        true => {
            for (x, y) in ranges {
                old.edges(x)?;
                new.edges(y)?
            }
            suspects(old.layout, new.layout, ranges)
        }
        false => vec![(0..old.layout.rows, 0..new.layout.rows)],
    };
    let plan = Plan {
        parts,
        outside: outside(&mut old, &mut new)?,
        numbers: &mut counted,
    };
    let Some(readers) = readers else {
        return compare(&mut old, &mut new, plan, memory, None, report);
    };
    let (a, b) = (old.layout, new.layout);
    let bytes = |layout: &Layout, rows: &Range<u64>| {
        let start = |row| Some(layout.block(row, 1)?.offset);
        match (start(rows.start), rows.end.checked_sub(1).and_then(start)) {
            (Some(from), Some(last)) if !rows.is_empty() && from <= last => {
                from..last + u64::from(layout.row)
            }
            _ => 0..0,
        }
    };
    let crew = Crew {
        limits: readers.limits,
        cost: &|(x, y)| (readers.cost)(&(bytes(a, x), bytes(b, y))),
        run: &|job| {
            let (mut x, mut y) = (readers.open)()?;
            job(&mut Version::new(a, &mut x), &mut Version::new(b, &mut y))
        },
    };
    compare(&mut old, &mut new, plan, memory, Some(&crew), report)
}

/// How several workers read both versions, each for itself.
pub(crate) struct Readers<'a, T> {
    /// Workers, and the bytes they may have on their way.
    pub limits: (usize, usize),
    /// Other views of the old and the new version.
    pub open: &'a (dyn Fn() -> Result<(T, T)> + Sync),
    /// Memory for reading these stretches of bytes, old and new.
    pub cost: &'a dyn Fn(&Span) -> usize,
}
type Job<'a> = dyn FnMut(&mut dyn Rows, &mut dyn Rows) -> Result<bool> + 'a;

/// The same for sources of rows, whatever they are.
pub(crate) struct Crew<'a> {
    pub limits: (usize, usize),
    /// Memory for reading these rows, old and new.
    pub cost: &'a dyn Fn(&Span) -> usize,
    /// Do a job with a view of its own of both versions.
    pub run: &'a (dyn Fn(&mut Job<'_>) -> Result<bool> + Sync),
}

pub(crate) const ASTRAY: &str = "the rows are not where the header says";

/// A version whose rows are where arithmetic finds them.
pub(crate) struct Version<'a, T> {
    layout: &'a Layout,
    text: &'a mut T,
    marked: bool,
    long: Option<Box<Long>>,
}

/// A column that both versions have.
struct Pair {
    old: usize,
    new: usize,
    /// Where it is in an old and in a new row.
    was: Range<usize>,
    now: Range<usize>,
    /// Whether the bytes are compared. Otherwise, as after a change of the width or the
    /// type, they are decoded first.
    exact: bool,
    /// Whether equal bytes are enough even if unequal ones need decoding.
    direct: bool,
    /// Whether it holds numbers that count as equal within the tolerance.
    near: bool,
}
struct Columns {
    line_breaks: bool,
    /// In the order of the old version.
    shared: Vec<Pair>,
    /// Exact columns that are next to each other in both versions, as one: where they
    /// start in an old and in a new row, and their bytes.
    spans: Vec<(usize, usize, usize)>,
    /// Places in `shared` of the columns that are not exact.
    loose: Vec<usize>,
    /// Where all columns are that have the same name in both versions, whether or not they
    /// can be compared, in the order of the old one.
    places: Vec<(usize, usize)>,
    /// Columns of both versions, by their place in the new one, that changed their type or
    /// only their width.
    types: Vec<usize>,
    widths: Vec<usize>,
    /// Shared columns whose long strings could not be read in one or both versions.
    skipped: Vec<usize>,
    /// Those of `places` that have two names.
    renamed: Vec<(usize, usize)>,
    /// How far apart equal numbers may be.
    tolerance: Option<f64>,
    /// Whether the values of a key that are numbers are the same key however they are
    /// written.
    numbers: bool,
    /// Whether every shared column is where it was, in rows of the same length. Only then
    /// do equal bytes at the same place in a row hold equal values.
    still: bool,
}

/// Two versions and the columns by which their rows are compared.
struct Tables<'a> {
    old: &'a mut dyn Rows,
    new: &'a mut dyn Rows,
    columns: &'a Columns,
}
impl Tables<'_> {
    fn agree(&self, pair: &Pair, a: &[u8], b: &[u8]) -> bool {
        pair.direct && a[pair.was.clone()] == b[pair.now.clone()]
            || !pair.exact && self.alike(pair, a, b)
    }
    /// Whether the values of a column are equal, however they are stored.
    fn alike(&self, pair: &Pair, a: &[u8], b: &[u8]) -> bool {
        self.old.value(pair.old, &a[pair.was.clone()])
            == self.new.value(pair.new, &b[pair.now.clone()])
    }
    /// How far apart two numbers are, and whether they count as equal. None for other
    /// values, and if there is no tolerance.
    fn apart(&self, pair: &Pair, a: &[u8], b: &[u8]) -> Option<(f64, bool)> {
        let most = self.columns.tolerance.filter(|_| pair.near)?;
        let (a, b) = (&a[pair.was.clone()], &b[pair.now.clone()]);
        if let Some(written) = self.old.decimal(a) {
            return decimals(written, self.new.decimal(b)?, most);
        }
        let was = self.old.amount(pair.old, a)?;
        let now = self.new.amount(pair.new, b)?;
        Some(was.apart(now, most))
    }
    /// Whether the values of a column count as equal. Which rows belong together does not
    /// depend on this.
    fn settled(&self, pair: &Pair, a: &[u8], b: &[u8]) -> bool {
        self.agree(pair, a, b) || self.apart(pair, a, b).is_some_and(|(_, near)| near)
    }
    fn equal(&self, a: &[u8], b: &[u8]) -> bool {
        let columns = self.columns;
        let mut spans = columns.spans.iter();
        (!columns.line_breaks || a.last() == b.last())
            && spans.all(|&(x, y, n)| a[x..x + n] == b[y..y + n])
            && columns
                .loose
                .iter()
                .all(|&k| self.agree(&columns.shared[k], a, b))
    }
    /// How many shared columns differ.
    fn differing(&self, a: &[u8], b: &[u8]) -> usize {
        if self.equal(a, b) {
            return 0;
        }
        let shared = &self.columns.shared;
        shared.iter().filter(|pair| !self.agree(pair, a, b)).count()
    }
}

/// Rows of one version, one after another.
struct Window {
    bytes: Vec<u8>,
    row: usize,
}
struct Tally<'a> {
    added: u64,
    removed: u64,
    changed: u64,
    /// Changed rows of which only the line break differs.
    endings: u64,
    /// Changed rows by shared column.
    columns: Vec<u64>,
    /// With a tolerance, by shared column: values that differ within it, and the largest
    /// difference of all.
    within: Vec<u64>,
    largest: Vec<f64>,
    /// Rows that differ only within the tolerance.
    alike: u64,
    /// Whether rows that belong together follow each other in another order.
    moved: bool,
    pick: &'a Pick,
    /// The rows to list.
    found: Found,
    /// Whether a page of the old and of the new version marks rows as deleted.
    marked: (bool, bool),
}

#[cfg(test)]
mod tests;
