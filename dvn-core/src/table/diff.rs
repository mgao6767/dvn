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
use super::{
    layout::{self, Column, Format, Kind, Layout, uint},
    show::{self, Both, Cell, Left, Mark, Shown, Table, VALUE},
    stata::Long,
};
pub(crate) use crate::Value;
use crate::{
    DiffOptions, Result, bad,
    diff::{Gap, Span},
    found::Held,
    guide::{self, Ask, Fields, Known, Notes},
    list::{Entry, Found, Kept, Pick},
    report::{self, About, Counts, Report, Summary},
    rows::{self, EXAMPLES, Step, Text, group},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

#[path = "ident.rs"]
pub(crate) mod ident;
#[path = "keyed.rs"]
mod keyed;

/// A number that is compared with a tolerance.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Number {
    Whole(i128),
    Real(f64),
}
impl Number {
    pub fn real(self) -> f64 {
        match self {
            Self::Whole(v) => v as f64,
            Self::Real(v) => v,
        }
    }
    /// How far apart two numbers are, and whether that is no more than `most`.
    fn apart(self, other: Self, most: f64) -> (f64, bool) {
        let integer = |number| match number {
            Self::Whole(v) => Some(v),
            Self::Real(v) if v.fract() == 0.0 && v >= i128::MIN as f64 && v < i128::MAX as f64 => {
                Some(v as i128)
            }
            _ => None,
        };
        if let (Some(a), Some(b)) = (integer(self), integer(other)) {
            let far = a.abs_diff(b);
            return (far as f64, far <= most as u128);
        }
        let (a, b) = (self.real(), other.real());
        let far = (a - b).abs();
        if !far.is_finite() {
            return (far, false);
        }
        // At the boundary, subtraction can put 1.01 just outside 0.01
        // of 1. Check the decimals there instead of widening the tolerance.
        let rounding = 2.0 * f64::EPSILON * a.abs().max(b.abs());
        if most > 0.0 && (far - most).abs() <= rounding {
            let written = |n| match n {
                Self::Whole(v) => v.to_string(),
                Self::Real(v) => v.to_string(),
            };
            if let Some(result) =
                decimals(written(self).as_bytes(), written(other).as_bytes(), most)
            {
                return result;
            }
        }
        (far, far <= most)
    }
}

/// Compare the written numbers before rounding the distance for display. In
/// particular, converting the two readings to doubles first can erase a change.
fn decimals(a: &[u8], b: &[u8], most: f64) -> Option<(f64, bool)> {
    use num_bigint::BigInt;
    let whole = |s: &[u8]| str::from_utf8(s).ok()?.parse::<i128>().ok();
    if let (Some(a), Some(b)) = (whole(a), whole(b)) {
        return Some(Number::Whole(a).apart(Number::Whole(b), most));
    }
    let read = |text: &[u8]| {
        let (negative, digits, power) = keyed::parts(text)?;
        if digits.is_empty() {
            return Some((BigInt::from(0), 0));
        }
        // An exponent in the input must not decide how much memory we use.
        if !(-1024..=1024).contains(&power) {
            return None;
        }
        let n = BigInt::parse_bytes(&digits, 10)?;
        Some((if negative { -n } else { n }, power))
    };
    let (a, x) = read(a)?;
    let (b, y) = read(b)?;
    let (limit, z) = read(most.to_string().as_bytes())?;
    let base = x.min(y).min(z);
    let scale = |n: BigInt, power| n * BigInt::from(10).pow((power - base) as u32);
    let (a, b) = (scale(a, x), scale(b, y));
    let distance = if a < b { b - a } else { a - b };
    let near = distance <= scale(limit, z);
    Some((format!("{distance}e{base}").parse().ok()?, near))
}

/// One version of a table, as rows that take equally many bytes each. The walker compares
/// those bytes and never asks where they come from.
///
/// A source may count only the rows that can differ: the walker sees row numbers from 0 on
/// that have no gaps, reads only the rows of `Plan::parts`, and gets the numbers for a
/// person from the plan. What a cell shows need not be in its bytes: a source may put a hash
/// there and look up the text by the row.
pub(crate) trait Rows {
    /// Only these columns will be asked for. Their numbers stay the same.
    fn project(&mut self, _columns: &[usize]) {}
    /// Find the unique row. A source can scan its own representation
    /// instead of making a cell for every field of every row.
    fn locate(&mut self, key: &mut super::lookup::Key<'_>) -> Result<()> {
        key.scan(self)
    }
    fn columns(&self) -> &[Column];
    /// Bytes of a row. Every column is within them.
    fn width(&self) -> usize;
    /// Rows of the whole table.
    fn count(&self) -> u64;
    /// In a sparse grid, the implicit value and how many consecutive
    /// positions have no stored entry, from this row on.
    fn sparse(&self, _row: u64) -> Option<(&'static str, u64)> {
        None
    }
    /// If a column holds the names of groups, visit each distinct name
    /// and its rows in order, without expanding the groups.
    fn groups(&self, _column: usize, _visit: &mut dyn FnMut(&str, Range<u64>)) {}
    /// The format and whether numbers are big-endian. Where this, the kind and the width of
    /// a column agree in two versions, equal bytes are equal values unless they are references.
    fn coding(&self) -> (Format, bool);
    /// Whether the cell refers to a value elsewhere in this version alone.
    fn indirect(&self, _column: usize) -> bool {
        false
    }
    /// Whether different codes in the same layout can mean the same value.
    fn aliases(&self, _column: usize) -> bool {
        false
    }
    /// Replace what is in `into` by whole rows, one after another. False if they are not
    /// where they should be or their bytes make no sense.
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool>;
    /// Bytes that are equal for equal values, whatever the coding, kind and width.
    fn value(&self, column: usize, cell: &[u8]) -> Vec<u8>;
    /// The number in a cell of a column that holds numbers. None if it is missing.
    fn amount(&self, _column: usize, _cell: &[u8]) -> Option<Number> {
        None
    }
    /// A decimal as written, for which conversion to a double can lose digits.
    fn decimal<'a>(&self, _cell: &'a [u8]) -> Option<&'a [u8]> {
        None
    }
    /// A cell of this row as text for a person.
    fn show(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String>;
    /// The same in full, for a value that reads like another one.
    fn exact(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String>;
    /// The value for a program: all of it, exactly.
    fn full(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Value>;
    /// An exact comparison without formatting. None uses the full value.
    fn matches(&self, _field: &super::lookup::Field<'_>, _cell: &[u8]) -> Option<bool> {
        None
    }
    /// The value as it is written out, without what only the format puts around it, for a
    /// key that is read as a number. Nothing if it is missing or was not read.
    fn written(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(match self.full(row, column, cell)? {
            Value::Text(text) => Some(text),
            _ => None,
        })
    }
    /// What kind of values a column holds, for a program. Empty if nobody knows.
    fn holds(&self, column: usize) -> &'static str {
        match self.columns()[column].kind {
            Kind::Text => "text",
            Kind::Double | Kind::Float | Kind::Int => "number",
            Kind::Date => "date",
            Kind::DateTime | Kind::Millis => "datetime",
            Kind::Time => "time",
            Kind::Decoded | Kind::Other => "other",
        }
    }
    /// Where a row starts in the file. Only asked if the plan has no numbers.
    fn offset(&mut self, row: u64) -> Result<Option<u64>>;
    /// The number of the line on which a row starts, if the format has lines.
    fn line(&mut self, _row: u64) -> Result<Option<u64>> {
        Ok(None)
    }
    /// Whether to compare the line break after the cells of a text record.
    fn line_breaks(&self) -> bool {
        false
    }
    /// How many rows are listed at a time.
    fn batch(&self) -> usize {
        report::BATCH
    }
    /// Get ready to show these rows, which ascend, in these columns, in full or for a
    /// person. False if they cannot be read.
    fn ahead(&mut self, _rows: &[u64], _columns: &[usize], _full: bool) -> Result<bool> {
        Ok(true)
    }
    /// Whether a page that was compared marks rows as deleted.
    fn marked(&self) -> bool {
        false
    }
    /// Whether a column holds numbers of 32 bits, which are written with fewer digits than
    /// the same numbers have in 64 bits.
    fn narrow(&self, column: usize) -> bool {
        self.columns()[column].kind == Kind::Float
    }
    /// Whether the columns have names of their own. A sheet or a text without a row of
    /// names has only their numbers.
    fn named(&self) -> bool {
        true
    }
    /// Whether all parts of the file that hold data are represented.
    fn complete(&self) -> bool {
        true
    }
    /// What to say below the table about all that is not in it, given how many rows differ.
    /// None if it is what a table of fixed rows needs.
    fn notes(&self, _rows: u64) -> Option<Vec<String>> {
        None
    }
    /// Columns that could not be read where they were shown, and why.
    fn unread(&self) -> Vec<(String, &'static str)> {
        Vec::new()
    }
}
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
/// What was asked for, or the reason why there is none.
pub(crate) type Answer<T> = std::result::Result<T, &'static str>;
pub(crate) const ASTRAY: &str = "the rows are not where the header says";

/// A version whose rows are where arithmetic finds them.
pub(crate) struct Version<'a, T> {
    layout: &'a Layout,
    text: &'a mut T,
    marked: bool,
    long: Option<Box<Long>>,
}
impl<'a, T: Text> Version<'a, T> {
    fn new(layout: &'a Layout, text: &'a mut T) -> Self {
        Self {
            layout,
            text,
            marked: false,
            long: None,
        }
    }
    pub fn open(layout: &'a Layout, text: &'a mut T) -> Result<Self> {
        let mut version = Self::new(layout, text);
        version.long = Long::read(layout, version.text)?.map(Box::new);
        Ok(version)
    }
    fn cell<'b>(&'b self, column: usize, cell: &'b [u8]) -> &'b [u8] {
        if self.layout.columns[column].kind == Kind::Other
            && let Some(long) = &self.long
        {
            // Every reference was checked when the row was read.
            return long.get(cell).expect("a checked Stata reference");
        }
        cell
    }
    /// Whether every cell is within its row, and all rows are within the file.
    pub fn sound(&self) -> bool {
        let t = self.layout;
        let ends = |c: &Column| u64::from(c.start) + u64::from(c.width);
        let widths: u64 = t.columns.iter().map(|c| u64::from(c.width)).sum();
        t.rows != 0
            && t.row != 0
            && !t.columns.is_empty()
            && widths <= u64::from(t.row)
            && t.columns.iter().all(|c| ends(c) <= u64::from(t.row))
            && t.rows
                .checked_mul(u64::from(t.row))
                .is_some_and(|n| n <= t.size)
    }
    /// Note whether the page of this row marks rows as deleted. SAS leaves such rows where
    /// they are and sets a bit in the type of the page.
    fn marks(&mut self, row: u64) -> Result<()> {
        let t = self.layout;
        let page = match row.checked_sub(t.start_row) {
            Some(past) => past
                .checked_div(t.per_page.into())
                .and_then(|n| n.checked_mul(t.page.into())?.checked_add(t.start)),
            // The rows before the regular pages are on the page before those.
            None => t.start.checked_sub(t.page.into()),
        };
        let kind = page.and_then(|page| (page + u64::from(t.lead)).checked_sub(8));
        let Some(kind) = kind else {
            return Ok(());
        };
        if self.marked || t.format != Format::Sas || t.page == 0 || kind + 2 > t.size {
            return Ok(());
        }
        // Deleted rows that are known are left out, and nothing has to be said of them.
        if !t.gone.is_empty() {
            return Ok(());
        }
        let mut bytes = Vec::with_capacity(2);
        while bytes.len() < 2 {
            let part = self.text.after(kind + bytes.len() as u64, kind + 2)?;
            if part.is_empty() {
                return Ok(());
            }
            bytes.extend_from_slice(part)
        }
        self.marked = uint(t.big_endian, &bytes, 0, 2).is_some_and(|kind| kind & 0x80 != 0);
        Ok(())
    }
    /// The same for the pages at both ends of a stretch. The mark of such a page may have
    /// changed while its rows are outside the stretch.
    fn edges(&mut self, bytes: &Range<u64>) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        for at in [bytes.start, bytes.end - 1] {
            // Behind the rows of a page, where SAS notes which are deleted, this is the
            // first row of the next page. The one before it is on the page itself.
            let row = self.layout.row_at(at);
            self.marks(row.saturating_sub(1))?;
            if row < self.layout.rows {
                self.marks(row)?
            }
        }
        Ok(())
    }
    /// Where the first row starts and where the last one ends.
    fn rows(&self) -> Option<Range<u64>> {
        let first = self.layout.block(0, 1)?.offset;
        let last = self.layout.block(self.layout.rows - 1, 1)?.offset;
        Some(first..last + u64::from(self.layout.row))
    }
}
impl<T: Text> Rows for Version<'_, T> {
    fn columns(&self) -> &[Column] {
        match &self.long {
            Some(long) => &long.columns,
            None => &self.layout.columns,
        }
    }
    fn indirect(&self, column: usize) -> bool {
        self.long.is_some() && self.layout.columns[column].kind == Kind::Other
    }
    fn batch(&self) -> usize {
        self.long
            .as_ref()
            .map_or(report::BATCH, |long| long.batch.min(report::BATCH))
    }
    fn width(&self) -> usize {
        self.layout.row as usize
    }
    fn count(&self) -> u64 {
        self.layout.rows
    }
    fn coding(&self) -> (Format, bool) {
        (self.layout.format, self.layout.big_endian)
    }
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        let mut row = rows.start;
        while row < rows.end {
            let Some(block) = self.layout.block(row, rows.end - row) else {
                return Ok(false);
            };
            let n = block.rows.min(rows.end - row);
            let end = n
                .checked_mul(u64::from(self.layout.row))
                .and_then(|bytes| block.offset.checked_add(bytes))
                .filter(|&end| n != 0 && end <= self.layout.size);
            let Some(end) = end else {
                return Ok(false);
            };
            self.marks(row)?;
            let mut at = block.offset;
            while at < end {
                let part = self.text.after(at, end)?;
                if part.is_empty() {
                    return Ok(false);
                }
                into.extend_from_slice(part);
                at += part.len() as u64;
            }
            row += n;
        }
        if let Some(long) = &self.long {
            for column in self.layout.columns.iter().filter(|c| c.kind == Kind::Other) {
                let mut cells = into.chunks_exact(self.width());
                if cells.any(|row| long.get(&row[place(column)]).is_none()) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
    fn value(&self, column: usize, cell: &[u8]) -> Vec<u8> {
        self.layout
            .value(&self.columns()[column], self.cell(column, cell))
    }
    fn amount(&self, column: usize, cell: &[u8]) -> Option<Number> {
        let number = self.layout.number(&self.layout.columns[column], cell);
        number.map(Number::Real)
    }
    fn show(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<String> {
        Ok(self
            .layout
            .show(&self.columns()[column], self.cell(column, cell)))
    }
    fn exact(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<String> {
        Ok(self
            .layout
            .exact(&self.columns()[column], self.cell(column, cell)))
    }
    fn full(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<Value> {
        Ok(self
            .layout
            .full(&self.columns()[column], self.cell(column, cell)))
    }
    fn matches(&self, field: &super::lookup::Field<'_>, cell: &[u8]) -> Option<bool> {
        let n = field.column;
        field.fixed(self.layout, &self.columns()[n], self.cell(n, cell))
    }
    fn offset(&mut self, row: u64) -> Result<Option<u64>> {
        Ok(self.layout.block(row, 1).map(|block| block.offset))
    }
    fn marked(&self) -> bool {
        // The header knows of deleted rows before a page with some is read.
        self.marked || self.layout.deleted != 0
    }
}
/// One value of a changed cell, as text of any length.
fn full(from: &mut dyn Rows, row: u64, column: usize, cell: &[u8]) -> Result<String> {
    Ok(match plain(from, row, column, cell)? {
        value if value.is_empty() => "\"\"".into(),
        value => value,
    })
}
fn plain(from: &mut dyn Rows, row: u64, column: usize, cell: &[u8]) -> Result<String> {
    match from.columns()[column].kind {
        Kind::Other => Ok(SKIPPED.into()),
        _ => from.show(row, column, cell),
    }
}
pub(crate) fn place(column: &Column) -> Range<usize> {
    column.start as usize..column.start as usize + column.width as usize
}
fn name(column: &Column, most: usize) -> String {
    rows::show(column.name.as_bytes(), most)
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
/// The name of a column in full.
fn named(column: &show::Column, old: &dyn Rows, new: &dyn Rows) -> String {
    match *column {
        show::Column { new: Some(n), .. } => name(&new.columns()[n], usize::MAX),
        show::Column { old: n, .. } => {
            n.map_or(String::new(), |n| name(&old.columns()[n], usize::MAX))
        }
    }
}
/// The same under both names, if it has two.
fn called(column: &show::Column, old: &dyn Rows, new: &dyn Rows) -> report::Called {
    let now = named(column, old, new);
    let was = column.old.map(|n| name(&old.columns()[n], usize::MAX));
    report::Called {
        old: was.filter(|was| *was != now),
        name: Some(now),
    }
}
/// The places of columns with the same name in both versions, in the order of the old one,
/// and those that are `renamed`. A file should not use a name twice. If it does, the first
/// one goes with the first one, and so on.
pub(crate) fn matched<N: Ord>(
    old: &[N],
    new: &[N],
    renamed: &[(usize, usize)],
) -> Vec<(usize, usize)> {
    let list = |all: &[N], taken: BTreeSet<usize>| {
        let mut left: Vec<usize> = (0..all.len()).filter(|n| !taken.contains(n)).collect();
        left.sort_by(|&a, &b| all[a].cmp(&all[b]));
        left
    };
    let x = list(old, renamed.iter().map(|p| p.0).collect());
    let y = list(new, renamed.iter().map(|p| p.1).collect());
    let mut pairs = renamed.to_vec();
    let (mut i, mut j) = (0, 0);
    while let (Some(&a), Some(&b)) = (x.get(i), y.get(j)) {
        let order = old[a].cmp(&new[b]);
        if order.is_eq() {
            pairs.push((a, b))
        }
        i += usize::from(order.is_le());
        j += usize::from(order.is_ge())
    }
    pairs.sort_unstable();
    pairs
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
impl Columns {
    /// All columns to show, with the place in `shared` of those that are compared.
    fn all(&self, old: &dyn Rows, new: &dyn Rows) -> Vec<(show::Column, Option<usize>)> {
        let counts = (old.columns().len(), new.columns().len());
        let shared = self.shared.iter().enumerate();
        let compared: BTreeMap<usize, usize> = shared.map(|(n, pair)| (pair.new, n)).collect();
        let pair = |c: &show::Column| c.new.and_then(|new| compared.get(&new).copied());
        let all = show::columns(counts, &self.places);
        all.into_iter().map(|c| (c, pair(&c))).collect()
    }
    /// The changes to list.
    fn pick(&self, opts: &DiffOptions, old: &dyn Rows, new: &dyn Rows) -> Pick {
        if opts.changed_in.is_empty() {
            return Pick::new(opts, None);
        }
        let all = self.all(old, new);
        let names: Vec<_> = all.iter().map(|(c, _)| called(c, old, new)).collect();
        let within = Report::within(opts, &names);
        Pick::new(
            opts,
            within.map(|within| within.into_iter().filter_map(|c| all[c].1).collect()),
        )
    }
    /// Match columns by name, besides those that are `renamed`.
    fn find(old: &dyn Rows, new: &dyn Rows, renamed: Vec<(usize, usize)>) -> Self {
        let (all, others) = (old.columns(), new.columns());
        let names = |columns: &[Column]| columns.iter().map(|c| c.name.clone()).collect();
        let (was, now): (Vec<_>, Vec<_>) = (names(all), names(others));
        let places = matched(&was, &now, &renamed);
        let alike = old.coding() == new.coding();
        let mut found = Self {
            line_breaks: old.line_breaks() && new.line_breaks(),
            shared: Vec::new(),
            spans: Vec::new(),
            loose: Vec::new(),
            places,
            types: Vec::new(),
            widths: Vec::new(),
            skipped: Vec::new(),
            renamed,
            tolerance: None,
            numbers: false,
            still: alike && old.width() == new.width(),
        };
        for n in 0..found.places.len() {
            let (i, j) = found.places[n];
            let (a, b) = (&all[i], &others[j]);
            if a.kind != b.kind {
                found.types.push(j)
            } else if a.width != b.width && !old.holds(i).is_empty() {
                found.widths.push(j)
            }
            if a.kind == Kind::Other || b.kind == Kind::Other {
                found.skipped.push(j);
                continue;
            }
            let same = alike
                && a.width == b.width
                && a.kind == b.kind
                && !old.indirect(i)
                && !new.indirect(j);
            found.still &= same && a.start == b.start;
            // A layout does not tell whether a Stata date of four bytes is an integer.
            let stata = matches!(
                old.coding().0,
                Format::Stata | Format::StataOld | Format::StataEarly
            );
            let vague = stata && a.kind == Kind::Date && a.width == 4;
            let direct = same && !vague;
            let exact = direct && !old.aliases(i) && !new.aliases(j);
            if exact {
                let (x, y, n) = (a.start as usize, b.start as usize, a.width as usize);
                match found.spans.last_mut() {
                    Some(last) if last.0 + last.2 == x && last.1 + last.2 == y => last.2 += n,
                    _ => found.spans.push((x, y, n)),
                }
            } else {
                found.loose.push(found.shared.len())
            }
            found.shared.push(Pair {
                old: i,
                new: j,
                was: place(a),
                now: place(b),
                exact,
                direct,
                near: false,
            });
        }
        found
    }
    /// The places in `shared` of the columns by which rows are paired, or why they cannot
    /// be.
    fn keys(
        &self,
        opts: &DiffOptions,
        old: &dyn Rows,
        new: &dyn Rows,
    ) -> std::result::Result<Vec<usize>, String> {
        let all = self.all(old, new);
        let names: Vec<_> = all.iter().map(|(c, _)| called(c, old, new)).collect();
        let mut keys = Vec::new();
        for name in &opts.key {
            let c = match report::find(name, &names)[..] {
                [] => return Err(format!("the table has no column {name:?} for the key")),
                [c] => c,
                _ => return Err(report::several(name)),
            };
            let (column, pair) = all[c];
            match (pair, column.old, column.new) {
                (Some(pair), ..) if keys.contains(&pair) => {}
                (Some(pair), ..) => keys.push(pair),
                (_, None, _) => {
                    return Err(format!(
                        "the old version has no column {name:?} for the key"
                    ));
                }
                (_, _, None) => {
                    return Err(format!(
                        "the new version has no column {name:?} for the key"
                    ));
                }
                _ => {
                    return Err(format!(
                        "the values of the column {name:?} cannot be compared"
                    ));
                }
            }
        }
        Ok(keys)
    }
    /// Take numbers for equal that are no further apart than this, but not those of a key.
    fn loosen(&mut self, tolerance: f64, keys: &[usize], old: &dyn Rows, new: &dyn Rows) {
        self.tolerance = Some(tolerance);
        let number = |holds| matches!(holds, "number" | "");
        for (n, pair) in self.shared.iter_mut().enumerate() {
            pair.near =
                number(old.holds(pair.old)) && number(new.holds(pair.new)) && !keys.contains(&n)
        }
    }
}

/// The parts of both tables in which rows may differ. Between them, rows lie at the
/// same places within stretches of equal bytes.
fn suspects(old: &Layout, new: &Layout, ranges: &[Span]) -> Vec<Span> {
    let mut out = Vec::new();
    let mut push = |x: Range<u64>, y: Range<u64>| {
        if !x.is_empty() || !y.is_empty() {
            out.push((x, y))
        }
    };
    let end = (old.size..old.size, new.size..new.size);
    let (mut p, mut q) = (0, 0);
    let mut from = (0, 0);
    for (x, y) in ranges.iter().chain([&end]) {
        if let Some((u, v)) = same(old, new, from.0..x.start, from.1..y.start)
            && u.start >= p
            && v.start >= q
        {
            push(p..u.start, q..v.start);
            (p, q) = (u.end, v.end)
        }
        from = (x.end, y.end)
    }
    push(p..old.rows.max(p), q..new.rows.max(q));
    out
}
/// The rows within two stretches that hold the same bytes. None if there are none, or
/// if the rows are not at the same places in both, so that their bytes differ in
/// meaning.
fn same(old: &Layout, new: &Layout, x: Range<u64>, y: Range<u64>) -> Option<Span> {
    fn within(layout: &Layout, bytes: &Range<u64>) -> Range<u64> {
        let first = layout.row_at(bytes.start);
        let cut = layout.block(first, 1);
        let cut = cut.is_some_and(|block| block.offset < bytes.start);
        first + u64::from(cut)..layout.row_at(bytes.end).min(layout.rows)
    }
    if x.start > x.end || y.start > y.end || x.end - x.start != y.end - y.start {
        return None;
    }
    let (u, v) = (within(old, &x), within(new, &y));
    if u.is_empty() || v.is_empty() || u.end - u.start != v.end - v.start {
        return None;
    }
    let mut done = 0;
    while done < u.end - u.start {
        let left = u.end - u.start - done;
        let a = old.block(u.start + done, left)?;
        let b = new.block(v.start + done, left)?;
        let n = a.rows.min(b.rows);
        if n == 0 || a.offset.checked_sub(x.start)? != b.offset.checked_sub(y.start)? {
            return None;
        }
        done += n
    }
    Some((u, v))
}
/// Whether the files differ before their rows, and after them.
fn outside<T: Text>(old: &mut Version<'_, T>, new: &mut Version<'_, T>) -> Result<(bool, bool)> {
    let (Some(a), Some(b)) = (old.rows(), new.rows()) else {
        return Ok((true, true));
    };
    let ends = (old.layout.size, new.layout.size);
    let after = match (&old.long, &new.long) {
        (Some(old), Some(new)) => (old.end, new.end),
        _ => (a.end, b.end),
    };
    let mut differ = |x: Range<u64>, y: Range<u64>| differ(old.text, new.text, x, y);
    Ok((
        differ(0..a.start, 0..b.start)?,
        differ(after.0..ends.0, after.1..ends.1)?,
    ))
}
/// Whether two stretches hold other bytes.
pub(super) fn differ<T: Text>(
    old: &mut T,
    new: &mut T,
    x: Range<u64>,
    y: Range<u64>,
) -> Result<bool> {
    let len = x.end.saturating_sub(x.start);
    Ok(len != y.end.saturating_sub(y.start) || rows::lead(old, new, x, y)? != len)
}
/// Whether equal bytes at the same place in a row hold equal values in both versions.
pub(crate) fn still(old: &dyn Rows, new: &dyn Rows, opts: &DiffOptions) -> bool {
    let renamed = report::renames(opts, &names(old), &names(new));
    // If names are wrong, `compare` says so.
    Columns::find(old, new, renamed.unwrap_or_default()).still && opts.key.is_empty()
}
/// The names of all columns, as they are shown.
fn names(rows: &dyn Rows) -> Vec<String> {
    let columns = rows.columns().iter();
    columns.map(|c| name(c, usize::MAX)).collect()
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
    /// Hashes that are equal for rows with equal values in all shared columns.
    fn hashes(&self, window: &Window, new: bool) -> Vec<u64> {
        let columns = self.columns;
        let read = |pair: &Pair, row: &[u8]| {
            let value = match new {
                true => self.new.value(pair.new, &row[pair.now.clone()]),
                false => self.old.value(pair.old, &row[pair.was.clone()]),
            };
            rows::mix(&value)
        };
        let all = |row: &[u8]| {
            let join =
                |h: u64, next: u64| (h.rotate_left(23) ^ next).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let h = columns.spans.iter().fold(0, |h, &(x, y, n)| {
                let at = if new { y } else { x };
                join(h, rows::mix(&row[at..at + n]))
            });
            let loose = columns.loose.iter();
            loose.fold(h, |h, &k| join(h, read(&columns.shared[k], row)))
        };
        window.iter().map(all).collect()
    }
    /// Pair the rows of two windows by their values. Rows without an equal partner are
    /// paired by the columns that stayed the same, or with the row most like them. Also
    /// tells how many steps are settled, whatever comes after the windows.
    fn pair(&self, was: &Window, now: &Window, known: &mut Known) -> (Vec<Step>, usize) {
        let (a, b) = (self.hashes(was, false), self.hashes(now, true));
        let mut steps = Vec::with_capacity(a.len().max(b.len()));
        let mut sure = 0;
        // Equal hashes are a guess. The rows themselves decide.
        let one = |steps: &mut Vec<Step>, i: usize, j: usize| {
            steps.push(match self.equal(was.row(i), now.row(j)) {
                true => Step::Same(1),
                false => Step::Changed,
            })
        };
        let apart = |steps: &mut Vec<Step>, removed: usize, added: usize| {
            steps.extend(std::iter::repeat_n(Step::Removed, removed));
            steps.extend(std::iter::repeat_n(Step::Added, added))
        };
        between(&rows::pairs(&a, &b), (a.len(), b.len()), |part| {
            let (x, y) = match part {
                Part::Paired(i, j) => {
                    one(&mut steps, i, j);
                    sure = steps.len();
                    return;
                }
                Part::Gap(x, y) if x.is_empty() || y.is_empty() => {
                    return apart(&mut steps, x.len(), y.len());
                }
                Part::Gap(x, y) => (x, y),
            };
            let fields = |window: &Window, rows: Range<usize>, new: bool| {
                let most = rows.len() * self.columns.shared.len();
                let mut all = Fields::new(rows.len(), most);
                rows.for_each(|n| all.push(self.values_of(window.row(n), new)));
                all
            };
            let (a, b) = (fields(was, x.clone(), false), fields(now, y.clone(), true));
            let (mut i, mut j) = (0, 0);
            for pair in guide::partners(&a, &b, known) {
                apart(&mut steps, pair.old - i, pair.new - j);
                one(&mut steps, x.start + pair.old, y.start + pair.new);
                if pair.sure {
                    sure = steps.len()
                }
                (i, j) = (pair.old + 1, pair.new + 1)
            }
            apart(&mut steps, x.len() - i, y.len() - j)
        });
        (steps, sure)
    }
    /// Values that a list of steps reports. A row that came or went counts with all.
    fn cost(&self, was: &Window, now: &Window, steps: &[Step]) -> usize {
        let (mut i, mut j) = (0, 0);
        let mut cost = 0;
        for step in steps {
            let (old, new) = taken(step);
            cost += match step {
                Step::Same(_) => 0,
                Step::Changed => self.differing(was.row(i), now.row(j)),
                _ => self.columns.shared.len(),
            };
            i += old;
            j += new
        }
        cost
    }
    /// Hashes of all shared values of some rows.
    fn values(&self, window: &Window, new: bool) -> rows::Values {
        let shared = &self.columns.shared;
        let mut values = rows::Values::new(shared.len());
        for row in window.iter() {
            values.push(Some(self.values_of(row, new)))
        }
        values
    }
    fn values_of(&self, row: &[u8], new: bool) -> impl Iterator<Item = u64> {
        let shared = self.columns.shared.iter();
        shared.map(move |pair| match (pair.exact, new) {
            (true, true) => rows::mix(&row[pair.now.clone()]),
            (true, false) => rows::mix(&row[pair.was.clone()]),
            (false, true) => rows::mix(&self.new.value(pair.new, &row[pair.now.clone()])),
            (false, false) => rows::mix(&self.old.value(pair.old, &row[pair.was.clone()])),
        })
    }
    /// Note the rows of one version, up to `most` at a time. None if they cannot be read.
    fn note(
        &mut self,
        mut rows: Range<u64>,
        most: usize,
        new: bool,
        ask: &Ask,
    ) -> Result<Option<Notes>> {
        let side = if new { &self.new } else { &self.old };
        let mut window = Window::new(side.width());
        let mut notes = Notes::new(ask);
        let mut values = Vec::new();
        while !rows.is_empty() {
            let next = rows.start..rows.end.min(rows.start + most as u64);
            let side = if new { &mut self.new } else { &mut self.old };
            if !side.read(next.clone(), &mut window.bytes)? {
                return Ok(None);
            }
            for (at, row) in next.clone().zip(window.iter()) {
                values.clear();
                values.extend(self.values_of(row, new));
                notes.take(ask, at, &values)
            }
            rows.start = next.end
        }
        Ok(Some(notes))
    }
    /// Compare the rows of one part. If the versions lose each other, all rows that are left
    /// are searched for those that belong together. `by` are columns that told rows apart all
    /// over both versions, if they are known. False if they cannot be read.
    fn walk(
        &mut self,
        part: Span,
        (most, by): (usize, &[usize]),
        tally: &mut Tally<'_>,
    ) -> Result<bool> {
        let (x, y) = match self.pass(part, (most, true, by), tally)? {
            End::Lost(rest) => rest,
            end => return Ok(end == End::Done),
        };
        let mut sound = true;
        let steps = steps(most, (STRIDE / self.old.width().max(1)) as u64);
        let (cuts, by) = guide::cuts((&x, &y), self.columns.shared.len(), steps, |ask| {
            let mut read = |rows: &Range<u64>, new| -> Result<Notes> {
                let notes = self.note(rows.clone(), most, new, ask)?;
                sound &= notes.is_some();
                Ok(notes.unwrap_or_else(|| Notes::new(ask)))
            };
            Ok((read(&x, false)?, read(&y, true)?))
        })?;
        for part in guide::parts((x, y), cuts) {
            sound = sound && self.pass(part, (most, false, &by), tally)? == End::Done
        }
        Ok(sound)
    }
    /// Cut a long part into parts of about `stride` rows that can be compared side by
    /// side. A cut is a place where a few rows of both versions agree in all columns but the
    /// ones that changed, at most `reach` rows from where they should be. A cut that chance
    /// puts in the wrong place makes the report longer. It cannot make it wrong, because
    /// every part is compared in full. Returns what is left where no cut was found.
    fn cut(
        &mut self,
        (x, y): Span,
        (stride, reach): (u64, u64),
        push: &mut dyn FnMut(Span) -> Result<()>,
    ) -> Result<Option<Span>> {
        let mut was = Window::new(self.old.width());
        let mut now = Window::new(self.new.width());
        let (mut p, mut q) = (x.start, y.start);
        let mut target = p + stride;
        while target + stride / 2 < x.end && q < y.end {
            let few = target..x.end.min(target + NEEDLE);
            let found = match self.old.read(few, &mut was.bytes)? {
                true => self.resume((target - p, x.end - p), q..y.end, reach, &was, &mut now)?,
                // Whoever compares these rows finds out as well.
                false => None,
            };
            match found {
                Some(to) => {
                    push((p..target, q..to))?;
                    (p, q) = (target, to)
                }
                None => return Ok(Some((p..x.end, q..y.end))),
            }
            target += stride
        }
        let (old, new) = (x.end - p, y.end - q);
        if old != 0 && new != 0 && old.abs_diff(new) > stride {
            return Ok(Some((p..x.end, q..y.end)));
        }
        push((p..x.end, q..y.end))?;
        Ok(None)
    }
    /// Where in `y` the rows of `was` are, which come after `gone` of `all` old ones.
    fn resume(
        &mut self,
        (gone, all): (u64, u64),
        y: Range<u64>,
        reach: u64,
        was: &Window,
        now: &mut Window,
    ) -> Result<Option<u64>> {
        let left = y.end - y.start;
        // With as many rows on both sides they are most likely where they were.
        let still = left == all;
        if still {
            let at = y.start + gone;
            let rows = was.iter().count() as u64;
            if !self.new.read(at..at + rows, &mut now.bytes)? {
                return Ok(None);
            }
            if was.iter().zip(now.iter()).all(|(a, b)| self.equal(a, b)) {
                return Ok(Some(at));
            }
        }
        // Either nothing came or went since the last cut, or it did so evenly.
        let even = (u128::from(gone) * u128::from(left) / u128::from(all)) as u64;
        let old = self.values(was, false);
        for guess in [gone, even] {
            let at = y.start + guess;
            let lo = at.saturating_sub(reach).clamp(y.start, y.end);
            let hi = y.end.min(at + reach + NEEDLE);
            if lo < hi && self.new.read(lo..hi, &mut now.bytes)? {
                let expected = still.then_some((at - lo) as usize);
                if let Some(n) = rows::resume(&old, &self.values(now, true), expected) {
                    return Ok(Some(lo + n as u64));
                }
            }
            if even == gone {
                break;
            }
        }
        Ok(None)
    }
    /// The same, which gives up if `seek` is set and no row finds its partner nearby.
    fn pass(
        &mut self,
        (mut x, mut y): Span,
        (most, seek, by): (usize, bool, &[usize]),
        tally: &mut Tally<'_>,
    ) -> Result<End> {
        let mut was = Window::new(self.old.width());
        let mut now = Window::new(self.new.width());
        let mut known = Known::new(by);
        while !x.is_empty() || !y.is_empty() {
            // Array spans pair the same coordinates of the same variable.
            // A stored value on either side still needs the ordinary comparison.
            if self.columns.renamed.is_empty()
                && let Some((a, i)) = self.old.sparse(x.start)
                && let Some((b, j)) = self.new.sparse(y.start)
                && a == b
                && x.end - x.start == y.end - y.start
            {
                let skip = i.min(j).min(x.end - x.start);
                x.start += skip;
                y.start += skip;
                if x.is_empty() {
                    break;
                }
            }
            let next = |r: &Range<u64>| r.start..r.end.min(r.start + most as u64);
            let (u, v) = (next(&x), next(&y));
            if !self.old.read(u.clone(), &mut was.bytes)?
                || !self.new.read(v.clone(), &mut now.bytes)?
            {
                return Ok(End::Astray);
            }
            // Equal bytes need no list of steps when the rows still line
            // up and each sample has the same meaning in both versions.
            if self.columns.still
                && x.end - x.start == y.end - y.start
                && was.bytes.len() == (u.end - u.start) as usize * was.row
                && was.bytes == now.bytes
            {
                (x.start, y.start) = (u.end, v.end);
                continue;
            }
            let whole = u.end == x.end && v.end == y.end;
            // As many rows as before: they are compared in place, unless a row came and
            // another one went, which shows in how much differs.
            let mut settled = Vec::new();
            let mut changed = 0;
            if x.end - x.start == y.end - y.start {
                settled.extend(was.iter().zip(now.iter()).map(|(a, b)| {
                    let same = self.equal(a, b);
                    changed += usize::from(!same);
                    if same { Step::Same(1) } else { Step::Changed }
                }))
            }
            // Moving a signal changes the readings at both positions.
            let grid = matches!(
                self.old.coding().0,
                Format::Npy
                    | Format::Npz
                    | Format::Fits
                    | Format::Nifti
                    | Format::Mrc
                    | Format::Hdf5
                    | Format::Netcdf
                    | Format::Mat
            );
            if settled.is_empty() || changed > 1 && !grid {
                let (steps, sure) = self.pair(&was, &now, &mut known);
                let place = self.cost(&was, &now, &settled);
                // Rows that share less than half with what is in their place are others.
                let others = place * 2 > changed * self.columns.shared.len();
                let lost = sure == 0 && !whole && (settled.is_empty() || others);
                if seek && lost && u.end != x.end && v.end != y.end {
                    return Ok(End::Lost((x, y)));
                }
                // A row that both versions hold in full is the same row, as it is for lines
                // of text. So the way that leaves more rows as they were is the truer one,
                // even where rows in place share a value that many rows have.
                let same = |steps: &[Step]| -> usize {
                    let same = steps.iter().map(|step| match step {
                        Step::Same(rows) => *rows,
                        _ => 0,
                    });
                    same.sum()
                };
                let paired = self.cost(&was, &now, &steps);
                let truer = same(&steps) > same(&settled);
                if settled.is_empty() || paired < place || truer {
                    settled = steps;
                    if !whole {
                        let rows = (was.iter().count(), now.iter().count());
                        defer(&mut settled, sure, (x.end - x.start, y.end - y.start), rows)
                    }
                }
            }
            let (mut i, mut j) = (0, 0);
            for step in &settled {
                let (old, new) = taken(step);
                let place = (x.start + i as u64, y.start + j as u64);
                match step {
                    Step::Same(_) => {}
                    Step::Changed => self.changed(was.row(i), now.row(j), place, tally),
                    Step::Removed => {
                        tally.removed += 1;
                        tally.keep(Mark::Removed, place, |_| false)
                    }
                    Step::Added => {
                        tally.added += 1;
                        tally.keep(Mark::Added, place, |_| false)
                    }
                }
                i += old;
                j += new
            }
            if i + j == 0 {
                // Every round takes a row. Never loop on a mistake.
                return Ok(End::Astray);
            }
            x.start += i as u64;
            y.start += j as u64;
        }
        Ok(End::Done)
    }
    fn changed(&self, a: &[u8], b: &[u8], place: (u64, u64), tally: &mut Tally<'_>) {
        let (mut differs, mut near) = (false, false);
        for (n, pair) in self.columns.shared.iter().enumerate() {
            if self.agree(pair, a, b) {
                continue;
            }
            let apart = self.apart(pair, a, b);
            if let Some((far, _)) = apart {
                tally.largest[n] = tally.largest[n].max(far)
            }
            if apart.is_some_and(|(_, near)| near) {
                tally.within[n] += 1;
                near = true
            } else {
                tally.columns[n] += 1;
                differs = true
            }
        }
        if near && !differs {
            tally.alike += 1;
            return;
        }
        tally.changed += 1;
        if !differs && self.columns.line_breaks {
            tally.endings += 1;
            if !tally.pick.endings {
                return;
            }
        }
        let shared = &self.columns.shared;
        tally.keep(Mark::Changed, place, |n| !self.settled(&shared[n], a, b))
    }
    /// What is to be said besides the rows.
    fn notes(&self, tally: &Tally<'_>, outside: (bool, bool), mut same: bool) -> Vec<String> {
        // Rows that count as equal or stand elsewhere differ as well.
        let rows = tally.rows() + tally.alike + u64::from(tally.moved);
        let mut notes = Vec::new();
        let columns = self.columns;
        let new = self.new.columns();
        let title = |&(i, j): &(usize, usize)| {
            let (was, now) = (&self.old.columns()[i], &new[j]);
            format!("{}->{}", name(was, VALUE), name(now, VALUE))
        };
        let renamed: Vec<String> = columns.renamed.iter().map(title).collect();
        if !renamed.is_empty() {
            notes.push(format!("compared under two names: {}", renamed.join(", ")))
        }
        let list = |which: &[usize]| rows::listed(which.iter().map(|&n| new[n].name.as_bytes()));
        for (what, names) in [
            ("of another type", list(&columns.types)),
            ("of another width", list(&columns.widths)),
        ] {
            if let Some(names) = names {
                notes.push(format!("columns {what}: {names}"));
                same = false
            }
        }
        let own = match (self.new.notes(rows), self.old.notes(rows)) {
            (Some(new), Some(old)) => Some([new, old].concat()),
            _ => None,
        };
        notes.extend(own.iter().flatten().cloned());
        if let Some(names) = list(&columns.skipped).filter(|_| own.is_none()) {
            let s = if columns.skipped.len() == 1 { "" } else { "s" };
            // Value labels are kept there as well.
            let text = match outside.1 {
                true => ", and the part of the file that holds them differs",
                false => "",
            };
            notes.push(format!(
                "the long strings in column{s} {names} are not compared{text}"
            ))
        }
        let marks = tally.marked;
        let marked = match (self.old.marked() || marks.0, self.new.marked() || marks.1) {
            (true, true) => Some("both versions mark"),
            (true, false) => Some("the old version marks"),
            (false, true) => Some("the new version marks"),
            _ => None,
        };
        notes.extend(marked.map(|who| {
            format!("{who} rows as deleted, and diff does not tell those from the others")
        }));
        let plain = same && columns.skipped.is_empty() && marked.is_none();
        if rows == 0 && own.is_none() {
            // Labels, for example, are kept outside the rows.
            let text = match plain {
                true => "no row differs, but other parts of the file do",
                false => "all other values in the rows are unchanged",
            };
            notes.push(text.into())
        }
        if tally.moved {
            notes.push(match tally.rows() {
                0 => "no row differs, but they are in another order".into(),
                _ => "rows that both versions have are in another order".into(),
            })
        }
        if let Some(most) = columns.tolerance {
            notes.extend(self.nearness(tally, most))
        }
        if (outside.0 || outside.1) && !(rows == 0 && plain) {
            notes.push(
                "the file also differs outside its rows (labels, dates), which is not compared"
                    .into(),
            )
        }
        notes
    }
    /// What a tolerance made of the differences.
    fn nearness(&self, tally: &Tally<'_>, most: f64) -> Vec<String> {
        let mut notes = Vec::new();
        let new = self.new.columns();
        let called = |n: usize| name(&new[self.columns.shared[n].new], VALUE);
        if tally.within.iter().any(|&n| n != 0) {
            let columns = rows::frequent(&tally.within, called).join(", ");
            notes.push(format!("equal within the tolerance of {most}: {columns}"))
        }
        if tally.alike != 0 {
            let s = if tally.alike == 1 { " has" } else { "s have" };
            notes.push(format!(
                "{} row{s} no other difference and {} not counted as changed",
                group(tally.alike),
                if tally.alike == 1 { "is" } else { "are" }
            ))
        }
        let mut far: Vec<(usize, f64)> = tally.largest.iter().copied().enumerate().collect();
        far.retain(|(_, far)| *far > 0.0);
        far.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        if !far.is_empty() {
            // Three digits say how large it is. JSON has all of them.
            let short = |v: f64| format!("{v:.2e}").parse().unwrap_or(v);
            let more = far.len().saturating_sub(8);
            let mut all: Vec<String> = far
                .iter()
                .take(8)
                .map(|&(n, v)| format!("{} {}", called(n), layout::plain(short(v), v)))
                .collect();
            if more != 0 {
                all.push(format!("{} more columns", group(more as u64)))
            }
            notes.push(format!("largest difference of a value: {}", all.join(", ")))
        }
        notes
    }
    /// Say what was found. Nothing was written if the rows cannot be numbered.
    fn print(
        &mut self,
        (tally, mut kept): (Tally<'_>, Kept),
        (outside, numbers): ((bool, bool), &mut Numbers<'_>),
        crew: Option<&Crew<'_>>,
        report: &mut Report<'_>,
    ) -> Result<Answer<()>> {
        let opts = report.opts;
        let throughout = tally.added + tally.removed == 0
            && (tally.changed, tally.changed) == (self.old.count(), self.new.count())
            && rows::throughout(&tally.columns, tally.changed);
        // A few examples do if every row changed in the same columns.
        let condensed = throughout && opts.usual();
        let all = self.columns.all(self.old, self.new);
        let same = !all.iter().any(|(c, _)| c.differs());
        let columns = all.iter().map(|&(c, pair)| {
            let type_of = |rows: &dyn Rows, n: Option<usize>| {
                let holds = n.map(|n| rows.holds(n));
                holds.filter(|holds| !holds.is_empty())
            };
            let names = called(&c, self.old, self.new);
            let near = pair.filter(|&n| self.columns.shared[n].near);
            let about = About {
                name: names.name,
                old_name: names.old,
                types: (type_of(self.old, c.old), type_of(self.new, c.new)),
                changed: pair.map(|n| tally.columns[n]),
                within: near.map(|n| tally.within[n]),
                largest: near.map(|n| tally.largest[n]).filter(|v| v.is_finite()),
            };
            (c, about)
        });
        let columns: Vec<_> = columns.collect();
        let chosen = report.choose(&columns);
        let new = self.new.columns();
        let short = |n: usize| name(&new[self.columns.shared[n].new], VALUE);
        let changed_in = match (throughout, tally.changed) {
            (true, _) => Some(rows::everywhere(&tally.columns, tally.changed, short)),
            (_, 0) => None,
            _ => rows::changed_in(&tally.columns, short, tally.endings),
        };
        let only = |all: &[Column], shared: Vec<usize>| {
            let names = all.iter().enumerate().filter(|(n, _)| !shared.contains(n));
            rows::listed(names.map(|(_, c)| c.name.as_bytes()))
        };
        let places = &self.columns.places;
        let told = rows::came_and_went(
            only(new, places.iter().map(|p| p.1).collect()),
            only(self.old.columns(), places.iter().map(|p| p.0).collect()),
        );
        let counts = (self.old.count(), self.new.count());
        let summary = Summary {
            format: self.new.coding().0.name(),
            compared: "rows",
            told: format!(
                "rows: {} added, {} removed, {} changed; {} row{}, {} column{}{told}",
                group(tally.added),
                group(tally.removed),
                group(tally.changed),
                match counts.0 == counts.1 {
                    true => group(counts.1),
                    false => format!("{} -> {}", group(counts.0), group(counts.1)),
                },
                if counts == (1, 1) { "" } else { "s" },
                group(new.len() as u64),
                if new.len() == 1 { "" } else { "s" }
            ),
            counts: Some(Counts {
                added: tally.added,
                removed: tally.removed,
                changed: tally.changed,
            }),
            rows: Some(counts),
            changed_in,
            notes: {
                let mut notes = self.notes(&tally, outside, same);
                let alone = |new: bool| {
                    let place = |c: &show::Column| match new {
                        true => c.new.filter(|_| c.old.is_none()),
                        false => c.old.filter(|_| c.new.is_none()),
                    };
                    let mut found = all.iter().filter_map(|(c, _)| place(c));
                    found.next().filter(|_| found.next().is_none())
                };
                if let (Some(i), Some(j)) = (alone(false), alone(true))
                    && !opts.json
                {
                    let was = name(&self.old.columns()[i], usize::MAX);
                    let now = name(&new[j], usize::MAX);
                    notes.push(report::hint((&was, i), (&now, j)))
                }
                notes
            },
            columns,
        };
        let shown: Vec<_> = chosen.iter().map(|&c| all[c]).collect();
        let differ = shown.iter().any(|(c, _)| c.differs());
        let last = kept.list.last.take();
        let mut listed = report::Listed::new(&kept, rows::silent(opts, tally.endings));
        let count = kept.list.len();
        let matching = kept.matching;
        // The first numbers may show that the tables cannot be compared after all.
        let mut reading = kept.list.read()?;
        let batch = self.old.batch().min(self.new.batch());
        let batch = if condensed {
            batch.max(EXAMPLES)
        } else {
            batch
        };
        let mut next = |most: usize| -> Result<Answer<Batch>> {
            let mut entries = reading.next(batch)?;
            entries.truncate(most);
            let Some(last) = &last else {
                return Ok(Ok((entries, Some(Vec::new()))));
            };
            let last = if condensed {
                entries.last()
            } else {
                Some(last)
            };
            Ok(match last {
                Some(last) => numbers(&entries, last)?.map(|numbers| (entries, numbers)),
                None => Ok((entries, Some(Vec::new()))),
            })
        };
        let most = if condensed { EXAMPLES } else { usize::MAX };
        let mut batch = match next(most)? {
            Ok(batch) => Some(batch),
            Err(why) => return Ok(Err(why)),
        };
        report.begin(&summary, &chosen, (matching, count))?;
        let look = report.look;
        let written = report.form();
        let mut left = Left::default();
        let mut stored = false;
        let mut unread = Unread::default();
        // Without rows, the head of the table still says where the columns are.
        let moved = shown.iter().any(|(c, _)| c.moved);
        let mut first = differ && (tally.rows() == 0 || moved) && !opts.json && !opts.full;
        while let Some((entries, before)) = batch.take() {
            if entries.is_empty() && !first {
                break;
            }
            first = false;
            listed.add(&entries);
            let mut rows: Vec<u64> = entries
                .iter()
                .filter(|e| e.mark != Mark::Added)
                .map(|e| e.old.start)
                .collect();
            rows.sort_unstable();
            let wanted: Vec<usize> = shown.iter().filter_map(|(c, _)| c.old).collect();
            if !self.old.ahead(&rows, &wanted, opts.json)? {
                return Err(bad("a row cannot be read again"));
            }
            let (label, places) = match before {
                _ if self.new.coding().0.lines() => ("line", Places::Lines(self.lines(&entries)?)),
                Some(before) => ("row", Places::Rows(before)),
                None => ("byte", Places::Bytes(self.offsets(&entries)?)),
            };
            if !opts.json && !opts.full {
                let mut table = Listed::new(self, &shown, &entries, places);
                let some = show::print(&mut table, label, &look, report.out)?;
                stored |= table.stored;
                unread.extend(self.unread());
                left.values += some.values;
                left.columns = left.columns.max(some.columns)
            } else {
                let width = (self.old.width() + self.new.width()) as u64;
                let jobs = report::jobs(entries.len(), |_| width);
                let columns = self.columns;
                let part = |tables: &mut Tables<'_>, part: Range<usize>| {
                    let places = places.part(part.clone());
                    let mut table = Listed::new(tables, &shown, &entries[part], places);
                    let text = report::write(&mut table, label, (written, &look))?;
                    let stored = table.stored;
                    Ok::<_, crate::Error>((text, stored, tables.unread()))
                };
                let mut take = |(rows, some, names): (report::Made, bool, Unread)| {
                    stored |= some;
                    unread.extend(names);
                    report::put(report.out, rows)
                };
                match crew {
                    None => jobs
                        .into_iter()
                        .try_for_each(|job| take(part(self, job)?))?,
                    Some(crew) => crate::parallel::ordered(
                        crew.limits,
                        |job: &Range<usize>| {
                            let (a, b) = (&entries[job.start], &entries[job.end - 1]);
                            let hull = (a.old.start..b.old.end, a.new.start..b.new.end);
                            (crew.cost)(&hull) + 4 * width as usize * job.len()
                        },
                        |job| {
                            let mut done = None;
                            (crew.run)(&mut |old, new| {
                                let mut tables = Tables { old, new, columns };
                                done = Some(part(&mut tables, job.clone())?);
                                Ok(true)
                            })?;
                            done.ok_or_else(|| bad("rows were not read again"))
                        },
                        take,
                        |push| jobs.into_iter().try_for_each(push),
                    )?,
                }
            }
            if !condensed {
                batch = Some(next(most)?.map_err(bad)?)
            }
        }
        if stored && !opts.json {
            look.note(
                report.out,
                "values that read the same before and after an arrow are equal, but stored in another way",
            )?
        }
        if !opts.json {
            not_readable(unread, &mut |note| look.note(report.out, note))?
        }
        listed.more += count - listed.shown;
        listed.condensed = condensed;
        report.finish(tally.rows(), listed, left)?;
        Ok(Ok(()))
    }
    fn unread(&self) -> Unread {
        let both = [self.old.unread(), self.new.unread()];
        both.into_iter().flatten().collect()
    }
    /// The lines of the old and of the new row of each change.
    fn lines(&mut self, entries: &[Entry]) -> Result<Vec<(u64, u64)>> {
        let mut all = Vec::with_capacity(entries.len());
        for entry in entries {
            let line = |from: &mut dyn Rows, row: &Range<u64>| match row.is_empty() {
                true => Ok(0),
                false => {
                    let line = from.line(row.start)?;
                    line.ok_or_else(|| bad("a row cannot be read again"))
                }
            };
            all.push((line(self.old, &entry.old)?, line(self.new, &entry.new)?))
        }
        Ok(all)
    }
    fn offsets(&mut self, entries: &[Entry]) -> Result<Vec<u64>> {
        let offset = |entry: &Entry| {
            let from = match entry.mark {
                Mark::Removed => &mut *self.old,
                _ => &mut *self.new,
            };
            let offset = from.offset(own(entry))?;
            offset.ok_or_else(|| bad("a row cannot be read again"))
        };
        entries.iter().map(offset).collect()
    }
}

/// Some changes, and the numbers of their rows if they are known.
type Batch = (Vec<Entry>, Option<Vec<u64>>);
/// Names of columns that could not be read, and why.
type Unread = BTreeSet<(String, &'static str)>;
/// Say which columns could not be read, one reason to a line.
pub(crate) fn not_readable(unread: Unread, say: &mut dyn FnMut(&str) -> Result<()>) -> Result<()> {
    let mut reasons: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (name, why) in &unread {
        reasons.entry(why).or_default().push(name)
    }
    for (why, names) in reasons {
        let names = names.iter().map(|name| name.as_bytes());
        let names = rows::listed(names).unwrap_or_default();
        say(&format!("not readable: {names} ({why})"))?
    }
    Ok(())
}
/// Where rows are.
enum Places {
    /// How many rows come before each one that the walker did not see.
    Rows(Vec<u64>),
    /// Where each one starts in the file.
    Bytes(Vec<u64>),
    /// The line of each one in the old and in the new version.
    Lines(Vec<(u64, u64)>),
}
impl Places {
    fn part(&self, part: Range<usize>) -> Self {
        match self {
            Self::Rows(all) => Self::Rows(all[part].to_vec()),
            Self::Bytes(all) => Self::Bytes(all[part].to_vec()),
            Self::Lines(all) => Self::Lines(all[part].to_vec()),
        }
    }
}
/// The rows that are listed, read again from both versions.
struct Listed<'a, 't> {
    tables: &'a mut Tables<'t>,
    columns: Vec<show::Column>,
    /// For each of them the place in `shared`, if it is compared.
    pairs: Vec<Option<usize>>,
    /// The columns by their places in the old and in the new version.
    order: (Vec<usize>, Vec<usize>),
    entries: &'a [Entry],
    places: Places,
    kept: show::Kept,
    /// The row that was loaded, and its numbers.
    at: (u64, u64),
    row: Both,
    mark: Mark,
    /// Whether an equal value was stored in another way.
    stored: bool,
}
impl<'a, 't> Listed<'a, 't> {
    fn new(
        tables: &'a mut Tables<'t>,
        columns: &[(show::Column, Option<usize>)],
        entries: &'a [Entry],
        places: Places,
    ) -> Self {
        let (columns, pairs): (Vec<_>, _) = columns.iter().copied().unzip();
        Self {
            tables,
            order: (show::order(&columns, false), show::order(&columns, true)),
            columns,
            pairs,
            entries,
            places,
            kept: show::Kept::default(),
            at: (0, 0),
            row: Both::default(),
            mark: Mark::Changed,
            stored: false,
        }
    }
    /// The column of a changed row, if its bytes differ.
    fn changed(&self, column: usize) -> Option<&Pair> {
        let pair = &self.tables.columns.shared[self.pairs[column]?];
        let differs = self.mark == Mark::Changed;
        (differs && !self.tables.settled(pair, &self.row.0, &self.row.1)).then_some(pair)
    }
    /// Whether the values are equal where the bytes differ.
    fn equal(&self, pair: &Pair) -> bool {
        self.tables.alike(pair, &self.row.0, &self.row.1)
    }
}
impl Table for Listed<'_, '_> {
    fn columns(&self) -> &[show::Column] {
        &self.columns
    }
    fn name(&self, column: usize, most: usize) -> String {
        let names = called(&self.columns[column], self.tables.old, self.tables.new);
        let now = names.name.unwrap_or_default();
        let name = names.old.map_or(now.clone(), |was| format!("{was}->{now}"));
        rows::show(name.as_bytes(), most)
    }
    fn rows(&self) -> usize {
        self.entries.len()
    }
    fn number(&self, row: usize) -> Option<u64> {
        Some(self.entries[row].n)
    }
    fn place(&self, row: usize) -> String {
        group(match &self.places {
            Places::Rows(before) => own(&self.entries[row]) + before[row] + 1,
            Places::Bytes(at) => at[row],
            Places::Lines(lines) => match self.entries[row].mark {
                Mark::Removed => lines[row].0,
                _ => lines[row].1,
            },
        })
    }
    fn places(&self, row: usize) -> (Option<u64>, Option<u64>) {
        let entry = &self.entries[row];
        let (old, new) = match &self.places {
            Places::Rows(before) => {
                let before = before[row] + 1;
                (entry.old.start + before, entry.new.start + before)
            }
            Places::Lines(lines) => lines[row],
            Places::Bytes(_) => return (None, None),
        };
        (
            (entry.mark != Mark::Added).then_some(old),
            (entry.mark != Mark::Removed).then_some(new),
        )
    }
    fn load(&mut self, row: usize) -> Result<Mark> {
        let entry = &self.entries[row];
        let (mark, old, new) = (entry.mark, entry.old.start, entry.new.start);
        let tables = &mut *self.tables;
        self.row = self.kept.get(row, |was, now| {
            let read = (mark == Mark::Added || tables.old.read(old..old + 1, was)?)
                && (mark == Mark::Removed || tables.new.read(new..new + 1, now)?);
            read.then_some(())
                .ok_or_else(|| bad("a row cannot be read again"))
        })?;
        self.mark = mark;
        self.at = (old, new);
        if !self.stored && mark == Mark::Changed {
            let mut changed = (0..self.columns.len()).filter_map(|c| self.changed(c));
            self.stored = changed.any(|pair| self.equal(pair))
        }
        Ok(mark)
    }
    fn endings(&self) -> Option<(&[u8], &[u8])> {
        if self.mark != Mark::Changed || !self.tables.columns.line_breaks {
            return None;
        }
        let was = super::csv::ending(&self.row.0);
        let now = super::csv::ending(&self.row.1);
        (was != now).then_some((was, now))
    }
    fn aligned(&self) -> bool {
        true
    }
    fn whole(&self, _: usize) -> Shown {
        (Cell::Value(String::new()), false)
    }
    fn differs(&self, column: usize) -> bool {
        self.changed(column).is_some()
    }
    fn cell(&mut self, column: usize, most: usize) -> Result<Option<Shown>> {
        let row = self.row.clone();
        let (a, b) = (&row.0, &row.1);
        let at = self.at;
        let short = |text: &str| rows::show(text.as_bytes(), most);
        let longer = |text: &str| rows::longer(text.as_bytes(), most);
        let Some(pair) = self.changed(column) else {
            let of = self.columns[column];
            let now = of.new.filter(|_| self.mark != Mark::Removed);
            let was = of.old.filter(|_| self.mark != Mark::Added);
            let (from, at, row, n) = match (now, was) {
                (Some(n), _) => (&mut *self.tables.new, at.1, b, n),
                (_, Some(n)) => (&mut *self.tables.old, at.0, a, n),
                _ => return Ok(None),
            };
            let cell = &row[place(&from.columns()[n])];
            let text = plain(from, at, n, cell)?;
            return Ok(Some((Cell::Value(short(&text)), longer(&text))));
        };
        let equal = self.equal(pair);
        let ((i, x), (j, y)) = (
            (pair.old, &a[pair.was.clone()]),
            (pair.new, &b[pair.now.clone()]),
        );
        let (old, new) = (&mut *self.tables.old, &mut *self.tables.new);
        let (mut was, mut now) = (full(old, at.0, i, x)?, full(new, at.1, j, y)?);
        if equal {
            let long = longer(&was) || longer(&now);
            return Ok(Some((Cell::Changed(short(&was), short(&now)), long)));
        }
        // Two values may read the same.
        if was == now {
            was = old.exact(at.0, i, x)?;
            now = new.exact(at.1, j, y)?
        }
        let long = longer(&was) || longer(&now);
        let (was, now) = rows::differing(was.as_bytes(), now.as_bytes(), most);
        Ok(Some((Cell::Changed(was, now), long)))
    }
    fn values(&mut self, new: bool, each: &mut dyn FnMut(Held<'_>)) -> Result<()> {
        let row = self.row.clone();
        let (from, order, at, row) = match new {
            true => (&mut *self.tables.new, &self.order.1, self.at.1, &row.1),
            false => (&mut *self.tables.old, &self.order.0, self.at.0, &row.0),
        };
        for &column in order {
            let cell = &row[place(&from.columns()[column])];
            each(from.full(at, column, cell)?.held())
        }
        Ok(())
    }
}

/// Instead of a value that diff leaves out.
pub(crate) const SKIPPED: &str = "(not compared)";
/// Some rows of one table, as they are.
pub(crate) struct Sheet<'a> {
    from: &'a mut dyn Rows,
    columns: Vec<show::Column>,
    order: Vec<usize>,
    rows: Range<u64>,
    /// The row that was loaded.
    at: u64,
    row: Vec<u8>,
}
impl<'a> Sheet<'a> {
    /// `columns` are the places of the columns to show.
    pub fn new(from: &'a mut dyn Rows, columns: &[usize], rows: Range<u64>) -> Self {
        let both = |&n: &usize| show::Column {
            old: Some(n),
            new: Some(n),
            moved: false,
        };
        Self {
            from,
            columns: columns.iter().map(both).collect(),
            order: columns.to_vec(),
            rows,
            at: u64::MAX,
            row: Vec::new(),
        }
    }
}
impl Table for Sheet<'_> {
    fn columns(&self) -> &[show::Column] {
        &self.columns
    }
    fn name(&self, column: usize, most: usize) -> String {
        name(&self.from.columns()[self.order[column]], most)
    }
    fn rows(&self) -> usize {
        (self.rows.end - self.rows.start) as usize
    }
    fn number(&self, _: usize) -> Option<u64> {
        None
    }
    fn place(&self, row: usize) -> String {
        group(self.rows.start + row as u64 + 1)
    }
    fn places(&self, row: usize) -> (Option<u64>, Option<u64>) {
        (None, Some(self.rows.start + row as u64 + 1))
    }
    fn load(&mut self, row: usize) -> Result<Mark> {
        let at = self.rows.start + row as u64;
        if at != self.at {
            if !self.from.read(at..at + 1, &mut self.row)? {
                return Err(bad(format!("row {} cannot be read: {ASTRAY}", at + 1)));
            }
            self.at = at
        }
        Ok(Mark::Added)
    }
    fn aligned(&self) -> bool {
        true
    }
    fn whole(&self, _: usize) -> Shown {
        (Cell::Value(String::new()), false)
    }
    fn differs(&self, _: usize) -> bool {
        false
    }
    fn cell(&mut self, column: usize, most: usize) -> Result<Option<Shown>> {
        let n = self.order[column];
        let cell = &self.row[place(&self.from.columns()[n])];
        let mut text = plain(self.from, self.at, n, cell)?;
        if text == SKIPPED && matches!(self.from.full(self.at, n, cell)?, Value::NotRead(_)) {
            text = "(not shown)".into()
        }
        let short = rows::show(text.as_bytes(), most);
        Ok(Some((
            Cell::Value(short),
            rows::longer(text.as_bytes(), most),
        )))
    }
    fn values(&mut self, _: bool, each: &mut dyn FnMut(Held<'_>)) -> Result<()> {
        for &column in &self.order {
            let cell = &self.row[place(&self.from.columns()[column])];
            each(self.from.full(self.at, column, cell)?.held())
        }
        Ok(())
    }
}

/// Rows of one version, one after another.
struct Window {
    bytes: Vec<u8>,
    row: usize,
}
impl Window {
    fn new(row: usize) -> Self {
        Self {
            bytes: Vec::new(),
            row,
        }
    }
    fn iter(&self) -> impl Iterator<Item = &[u8]> {
        self.bytes.chunks_exact(self.row)
    }
    fn row(&self, i: usize) -> &[u8] {
        &self.bytes[i * self.row..][..self.row]
    }
}
/// Old and new rows that a step takes.
fn taken(step: &Step) -> (usize, usize) {
    match *step {
        Step::Same(n) => (n, n),
        Step::Changed => (1, 1),
        Step::Removed => (1, 0),
        Step::Added => (0, 1),
    }
}
enum Part {
    Paired(usize, usize),
    Gap(Range<usize>, Range<usize>),
}
/// Go through the gaps between two lists and through the pairs around them, in order.
fn between(gaps: &[Gap], ends: (usize, usize), mut each: impl FnMut(Part)) {
    let (mut i, mut j) = (0, 0);
    let end = (ends.0..ends.0, ends.1..ends.1);
    for (x, y) in gaps.iter().chain([&end]) {
        (i..x.start).for_each(|k| each(Part::Paired(k, j + k - i)));
        each(Part::Gap(x.clone(), y.clone()));
        (i, j) = (x.end, y.end)
    }
}
/// Leave the rows after the last sure pair for the next windows, which may hold their
/// partners. `left` is how many rows either side has from here to the end of the part, and
/// `rows` how many of them are in the windows.
fn defer(steps: &mut Vec<Step>, sure: usize, left: (u64, u64), rows: (usize, usize)) {
    let only = |step, n| std::iter::repeat_n(step, n).collect();
    if sure != 0 {
        steps.truncate(sure)
    } else if left.0 / 2 > left.1 {
        // If one side has far more left, the other one lacks its next rows.
        *steps = only(Step::Removed, rows.0)
    } else if left.1 / 2 > left.0 {
        *steps = only(Step::Added, rows.1)
    } else if !steps.contains(&Step::Changed) {
        // The longer side holds rows that the other one lacks, most likely these. The
        // shorter side keeps its rows for what comes after them.
        steps.retain(|s| match s {
            Step::Removed => left.0 >= left.1,
            _ => left.1 >= left.0,
        })
    }
}
/// How the comparison of a part ended.
#[derive(PartialEq)]
enum End {
    Done,
    /// Rows are not where they should be.
    Astray,
    /// None of these rows has a partner nearby.
    Lost(Span),
}
/// How far apart cuts may be, given the rows of a window and of an ordinary part.
fn steps(most: usize, stride: u64) -> guide::Steps {
    guide::Steps {
        jump: (most as u64 / 4).max(1),
        stride: stride.max(2 * NEEDLE),
    }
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
impl<'a> Tally<'a> {
    fn new(columns: usize, pick: &'a Pick) -> Self {
        Self {
            added: 0,
            removed: 0,
            changed: 0,
            endings: 0,
            columns: vec![0; columns],
            within: vec![0; columns],
            largest: vec![0.0; columns],
            alike: 0,
            moved: false,
            pick,
            found: Found::default(),
            marked: (false, false),
        }
    }
    fn rows(&self) -> u64 {
        self.added + self.removed + self.changed
    }
    /// Add what was found in the part that comes next.
    fn join(&mut self, part: Self, kept: &mut Kept) -> Result<()> {
        kept.join(part.found, self.pick, self.rows(), 0)?;
        self.added += part.added;
        self.removed += part.removed;
        self.changed += part.changed;
        self.endings += part.endings;
        for (all, n) in self.columns.iter_mut().zip(part.columns) {
            *all += n
        }
        for (all, n) in self.within.iter_mut().zip(part.within) {
            *all += n
        }
        for (all, n) in self.largest.iter_mut().zip(part.largest) {
            *all = all.max(n)
        }
        self.alike += part.alike;
        self.moved |= part.moved;
        self.marked.0 |= part.marked.0;
        self.marked.1 |= part.marked.1;
        Ok(())
    }
    /// Keep a row that was just counted, if it is to be listed. `differs` tells whether it
    /// changed in a shared column.
    fn keep(&mut self, mark: Mark, (old, new): (u64, u64), differs: impl Fn(usize) -> bool) {
        if self.pick.takes(mark, |&n| differs(n)) {
            let entry = Entry {
                n: self.rows(),
                mark,
                old: old..old + u64::from(mark != Mark::Added),
                new: new..new + u64::from(mark != Mark::Removed),
                net: 0,
            };
            self.found.take(self.pick, entry)
        }
    }
}

/// Bytes that are noted about each row of a window while rows are paired.
const NOTES: usize = 160;
/// Most rows of one window. The search for pairs may note up to 128 numbers per row.
const ROWS: usize = 1 << 14;
/// Bytes of a part that is compared on its own, and how far from where they are expected
/// its first rows are looked for.
const STRIDE: usize = 8 << 20;
const REACH: usize = 256 << 10;
/// Rows that are looked for to find a cut.
const NEEDLE: u64 = 24;

/// Whether both versions have rows.
pub(crate) fn filled(old: &dyn Rows, new: &dyn Rows) -> Answer<()> {
    match (old.count(), new.count()) {
        (0, 0) => Err("neither version has rows"),
        (0, _) => Err("the old version has no rows"),
        (_, 0) => Err("the new version has no rows"),
        _ => Ok(()),
    }
}
/// From the start of the first of these parts to the end of the last one.
fn hull(parts: &[Span]) -> Span {
    match (parts.first(), parts.last()) {
        (Some(a), Some(b)) => (a.0.start..b.0.end, a.1.start..b.1.end),
        _ => (0..0, 0..0),
    }
}
/// Compare two versions whose columns are within their rows, and describe what changed.
pub(crate) fn compare(
    old: &mut dyn Rows,
    new: &mut dyn Rows,
    plan: Plan<'_>,
    memory: usize,
    crew: Option<&Crew<'_>>,
    report: &mut Report<'_>,
) -> Result<Answer<()>> {
    let opts = report.opts;
    let (was, now) = (names(old), names(new));
    let refuse = |report: &mut Report<'_>, columns: &Columns, why| {
        let all = columns.all(old, new);
        let all: Vec<_> = all.iter().map(|(c, _)| called(c, old, new)).collect();
        report.refuse(&all, (&was, &now), why);
        Ok(Err(ASTRAY))
    };
    let renamed = match report::renames(opts, &was, &now) {
        Ok(renamed) => renamed,
        Err(why) => return refuse(report, &Columns::find(old, new, Vec::new()), why),
    };
    let mut columns = Columns::find(old, new, renamed);
    let keys = match columns.keys(opts, old, new) {
        Ok(keys) => keys,
        Err(why) => return refuse(report, &columns, why),
    };
    if let Some(tolerance) = opts.tolerance {
        columns.loosen(tolerance, &keys, old, new)
    }
    columns.numbers = opts.key_numbers;
    let columns = &columns;
    let row = old.width().max(new.width());
    let most = (memory / 2 / row.saturating_add(NOTES)).min(ROWS);
    if columns.shared.is_empty() {
        return Ok(Err("the versions share no column that can be compared"));
    }
    if most == 0 {
        return Ok(Err("the rows are too long"));
    }
    if !keys.is_empty() {
        return keyed::compare((old, new), (columns, &keys), (plan, most), crew, report);
    }
    let pick = &columns.pick(report.opts, old, new);
    let mut tables = Tables { old, new, columns };
    let mut tally = Tally::new(columns.shared.len(), pick);
    let mut kept = Kept::default();
    let mut sound = true;
    let Some(crew) = crew else {
        for part in plan.parts {
            // A variable that came or went may have billions of implicit
            // rows. Their count and positions are known without reading them.
            if part.0.is_empty() && tables.new.sparse(part.1.start).is_some() {
                tally.added += kept.unpaired(pick, tally.rows(), Mark::Added, part.1)?;
                continue;
            }
            if part.1.is_empty() && tables.old.sparse(part.0.start).is_some() {
                tally.removed += kept.unpaired(pick, tally.rows(), Mark::Removed, part.0)?;
                continue;
            }
            let mut found = Tally::new(columns.shared.len(), pick);
            if !tables.walk(part, (most, &[]), &mut found)? {
                return Ok(Err(ASTRAY));
            }
            tally.join(found, &mut kept)?
        }
        return tables.print((tally, kept), (plan.outside, plan.numbers), None, report);
    };
    // The parts are the same for every number of threads, and so is what is found.
    let stride = ((STRIDE / row) as u64).max(2 * NEEDLE);
    let reach = ((REACH / row) as u64).max(NEEDLE);
    let mut parts = plan.parts.into_iter();
    // Parts that were found by looking at all rows of a long one.
    let mut known = Vec::new();
    let mut by = Vec::new();
    loop {
        let mut lost = None;
        crate::parallel::ordered(
            crew.limits,
            |parts: &Vec<Span>| {
                let all = hull(parts);
                let rows = (all.0.end - all.0.start).max(all.1.end - all.1.start);
                let window = rows.min(most as u64) as usize * (row + NOTES);
                // Only where both sides are longer than a window, all of them may be searched.
                let least = (all.0.end - all.0.start).min(all.1.end - all.1.start);
                let search = if least > most as u64 {
                    guide::MEMORY
                } else {
                    0
                };
                (crew.cost)(&all) + 2 * window + search
            },
            |parts: Vec<Span>| {
                let mut tally = Tally::new(columns.shared.len(), pick);
                let sound = (crew.run)(&mut |old, new| {
                    let mut tables = Tables { old, new, columns };
                    let mut sound = true;
                    for part in &parts {
                        sound = sound && tables.walk(part.clone(), (most, &by), &mut tally)?
                    }
                    tally.marked = (tables.old.marked(), tables.new.marked());
                    Ok(sound)
                })?;
                Ok((sound, tally))
            },
            |(good, part)| {
                sound &= good;
                tally.join(part, &mut kept)
            },
            |push| {
                // Neighbouring parts mostly lie in the same chunks, so one worker takes them.
                let mut near: Vec<Span> = Vec::new();
                let mut add = |part: Span| {
                    near.push(part);
                    let all = hull(&near);
                    let long = |r: Range<u64>| r.end - r.start > stride;
                    if near.len() > 1 && (long(all.0) || long(all.1)) {
                        let last = near.pop();
                        push(std::mem::replace(&mut near, last.into_iter().collect()))?
                    }
                    Ok(())
                };
                for part in known.drain(..) {
                    add(part)?
                }
                for part in parts.by_ref() {
                    lost = tables.cut(part, (stride, reach), &mut add)?;
                    if lost.is_some() {
                        break;
                    }
                }
                match near.is_empty() {
                    true => Ok(()),
                    false => push(near),
                }
            },
        )?;
        let Some((x, y)) = lost.filter(|_| sound) else {
            break;
        };
        let (cuts, found) =
            guide::cuts((&x, &y), columns.shared.len(), steps(most, stride), |ask| {
                let mut notes = (Notes::new(ask), Notes::new(ask));
                crate::parallel::ordered(
                    crew.limits,
                    |(rows, second): &(Range<u64>, bool)| {
                        let len = (rows.end - rows.start).min(most as u64) as usize;
                        let span = match second {
                            true => (0..0, rows.clone()),
                            false => (rows.clone(), 0..0),
                        };
                        (crew.cost)(&span) + len * row + ask.cost()
                    },
                    |(rows, second): (Range<u64>, bool)| {
                        let mut found = None;
                        (crew.run)(&mut |old, new| {
                            let mut tables = Tables { old, new, columns };
                            found = tables.note(rows.clone(), most, second, ask)?;
                            Ok(found.is_some())
                        })?;
                        Ok((found, second))
                    },
                    |(found, second)| {
                        sound &= found.is_some();
                        if let Some(found) = found {
                            if second { &mut notes.1 } else { &mut notes.0 }.join(found)
                        }
                        Ok(())
                    },
                    |push| {
                        for (range, second) in [(&x, false), (&y, true)] {
                            for at in range.clone().step_by(stride as usize / 2) {
                                push((at..range.end.min(at + stride / 2), second))?
                            }
                        }
                        Ok(())
                    },
                )?;
                Ok(notes)
            })?;
        if !found.is_empty() {
            by = found
        }
        known = guide::parts((x, y), cuts).collect()
    }
    if !sound {
        return Ok(Err(ASTRAY));
    }
    tables.print(
        (tally, kept),
        (plan.outside, plan.numbers),
        Some(crew),
        report,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{Id, id};

    /// Bytes in pieces of 100, of which it counts what was read.
    struct Mem(Vec<u8>, usize);
    impl Text for Mem {
        fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
            let stop = (at / 100 * 100 + 100).min(end) as usize;
            self.1 += stop - at as usize;
            Ok(&self.0[at as usize..stop])
        }
        fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
            unreachable!()
        }
        fn piece(&self, at: u64) -> (Id, u64, u64) {
            let from = at / 100 * 100;
            let stop = (from + 100).min(self.0.len() as u64);
            let name = id(b'B', &self.0[from as usize..stop as usize]);
            (name, at - from, stop - at)
        }
    }
    type Rows = Vec<Vec<String>>;
    /// A file with these columns, given as name and width. A name in capitals is text,
    /// any other one a number.
    fn file(columns: &[(&str, u32)], rows: &Rows, header: usize, paged: bool) -> (Layout, Mem) {
        let mut start = 0;
        let columns: Vec<Column> = columns
            .iter()
            .map(|&(name, width)| {
                start += width;
                Column {
                    name: name.into(),
                    start: start - width,
                    width,
                    kind: match name.starts_with(char::is_uppercase) {
                        true => Kind::Text,
                        false => Kind::Int,
                    },
                }
            })
            .collect();
        let (lead, per) = if paged { (9, 5) } else { (0, 0) };
        let page = if paged { lead + per * start + 3 } else { 0 };
        let mut bytes = vec![b'h'; header];
        for (n, row) in rows.iter().enumerate() {
            if paged && n % per as usize == 0 {
                bytes.resize(header + n / per as usize * page as usize, b'e');
                // The type of a page of rows in a SAS file, and what else is there.
                bytes.extend(b"p\0\x01leader")
            }
            for (column, value) in columns.iter().zip(row) {
                let width = column.width as usize;
                if column.kind == Kind::Int {
                    let n: i64 = value.parse().unwrap();
                    bytes.extend(&n.to_le_bytes()[..width])
                } else {
                    bytes.extend(format!("{value:\0<width$}").bytes())
                }
            }
        }
        let layout = Layout {
            format: Format::Stata,
            size: bytes.len() as u64,
            big_endian: false,
            columns,
            row: start,
            rows: rows.len() as u64,
            start: header as u64,
            start_row: 0,
            page,
            lead,
            per_page: per,
            early: Vec::new(),
            deleted: 0,
            gone: [].into(),
            runs: [].into(),
        };
        (layout, Mem(bytes, 0))
    }
    /// The line of the file, and what is below it.
    fn told(
        old: &mut (Layout, Mem),
        new: &mut (Layout, Mem),
        ranges: &[Span],
        limit: usize,
        memory: usize,
    ) -> Option<(String, String)> {
        let (done, line, out) = report::tests::told(limit as u64, 120, |report| {
            let (old, new) = ((&old.0, &mut old.1), (&new.0, &mut new.1));
            describe(old, new, ranges, memory, None, report).unwrap()
        });
        assert!(done.is_ok() || (line.is_empty() && out.is_empty()));
        done.ok().map(|()| (line, out))
    }
    /// The one range outside which two files agree.
    fn range(old: &Mem, new: &Mem) -> Span {
        let (a, b) = (&old.0, &new.0);
        let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
        let most = a.len().min(b.len()) - start;
        let same = a.iter().rev().zip(b.iter().rev());
        let end = same.take(most).take_while(|(x, y)| x == y).count();
        (
            start as u64..(a.len() - end) as u64,
            start as u64..(b.len() - end) as u64,
        )
    }
    const COLUMNS: [(&str, u32); 4] = [("id", 4), ("Name", 6), ("price", 4), ("note", 2)];
    fn table(rows: usize) -> Rows {
        let row = |n: usize| [n, n * 7 % 13, n * 31 % 1000, n % 5];
        (0..rows)
            .map(|n| row(n).iter().map(|v| v.to_string()).collect())
            .collect()
    }
    fn both(
        a: (&[(&str, u32)], &Rows),
        b: (&[(&str, u32)], &Rows),
        limit: usize,
    ) -> (String, String) {
        let mut found = Vec::new();
        for paged in [false, true] {
            let (mut old, mut new) = (file(a.0, a.1, 40, paged), file(b.0, b.1, 40, paged));
            let near = range(&old.1, &new.1);
            let whole = (0..old.0.size, 0..new.0.size);
            for range in [near, whole] {
                found.push(told(&mut old, &mut new, &[range], limit, 1 << 20).unwrap())
            }
        }
        assert!(found.iter().all(|f| *f == found[0]), "{found:#?}");
        found.swap_remove(0)
    }

    /// Parts that are compared side by side find what one pass over all rows finds.
    #[test]
    fn long_parts_are_cut_where_rows_agree() {
        const COLUMNS: [(&str, u32); 4] = [("id", 4), ("Name", 6), ("day", 4), ("price", 4)];
        const TURNED: [(&str, u32); 4] = [("price", 8), ("day", 4), ("Name", 6), ("id", 4)];
        let row = |n: usize| [n, n % 13, n * n % 9973, n * 31 % 1000];
        let text = |row: [usize; 4]| row.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        let old: Rows = (0..3000).map(|n| text(row(n))).collect();
        let dearer = |n: usize| {
            let [id, name, day, price] = row(n);
            [id, name, day, price + 5]
        };
        let mut same: Rows = (0..3000).map(|n| text(dearer(n))).collect();
        let straight = same.clone();
        same.remove(2100);
        same.insert(500, text([99999, 3, 88888, 7]));
        let mut fewer = same.clone();
        fewer.remove(900);
        let turned = |rows: &Rows| -> Rows {
            let turn = |row: &Vec<String>| row.iter().rev().cloned().collect();
            rows.iter().map(turn).collect()
        };
        let cases = [
            (&COLUMNS, straight, (0, 0, 3000)),
            (&COLUMNS, same.clone(), (1, 1, 2999)),
            (&COLUMNS, fewer.clone(), (1, 2, 2998)),
            (&TURNED, turned(&same), (1, 1, 2999)),
            (&TURNED, turned(&fewer), (1, 2, 2998)),
        ];
        for (columns, new, expected) in cases {
            let (mut a, mut b) = (
                file(&COLUMNS, &old, 40, true),
                file(columns, &new, 40, true),
            );
            let (mut old, mut new) = (Version::new(&a.0, &mut a.1), Version::new(&b.0, &mut b.1));
            let columns = &Columns::find(&old, &new, Vec::new());
            let whole = (0..a.0.rows, 0..b.0.rows);
            let mut tables = Tables {
                old: &mut old,
                new: &mut new,
                columns,
            };
            let mut parts = Vec::new();
            let mut push = |part: Span| {
                parts.push(part);
                Ok(())
            };
            let rest = tables.cut(whole.clone(), (150, 60), &mut push).unwrap();
            parts.extend(rest);
            assert!(parts.len() > 10, "{}", parts.len());
            let mut at = (0, 0);
            let opts = DiffOptions {
                limit: Some(5000),
                ..DiffOptions::default()
            };
            let pick = &Pick::new(&opts, None);
            let mut kept = Kept::default();
            let mut all = Tally::new(columns.shared.len(), pick);
            for part in parts {
                assert_eq!((part.0.start, part.1.start), at);
                at = (part.0.end, part.1.end);
                let mut tally = Tally::new(columns.shared.len(), pick);
                assert!(tables.walk(part, (512, &[]), &mut tally).unwrap());
                all.join(tally, &mut kept).unwrap()
            }
            assert_eq!(at, (whole.0.end, whole.1.end));
            assert_eq!((all.added, all.removed, all.changed), expected);
            let mut once = Tally::new(columns.shared.len(), pick);
            assert!(tables.walk(whole, (512, &[]), &mut once).unwrap());
            assert_eq!((once.added, once.removed, once.changed), expected);
            assert_eq!(all.columns, once.columns);
            let mut whole = Kept::default();
            let mut joined = Tally::new(columns.shared.len(), pick);
            joined.join(once, &mut whole).unwrap();
            assert_eq!(kept.matching, whole.matching);
            let entries = |kept: Kept| kept.list.read().unwrap().next(5000).unwrap();
            let (parts, whole) = (entries(kept), entries(whole));
            assert!(parts.iter().map(|e| e.n).eq(1..=parts.len() as u64));
            assert!(parts == whole)
        }
    }
    #[test]
    fn changed_cells_are_named_by_row_and_column() {
        let old = table(1200);
        let mut new = old.clone();
        new[7][2] = "5".into();
        new[1100][1] = "other".into();
        new[1100][3] = "9".into();
        let (line, below) = both((&COLUMNS, &old), (&COLUMNS, &new), 100);
        assert_eq!(
            line,
            "rows: 0 added, 0 removed, 2 changed; 1,200 rows, 4 columns"
        );
        assert_eq!(
            below,
            "    row  @@     id  Name      price   note\n\
             \x20     8  ->      7  10        217->5  2\n\
             \x20 1,101  ->   1100  4->other  100     0->9\n"
        );
        // Only the rows within the ranges are read, and once more to be shown.
        let (mut a, mut b) = (
            file(&COLUMNS, &old, 40, false),
            file(&COLUMNS, &new, 40, false),
        );
        let at = |row: u64| 40 + 16 * row..40 + 16 * row + 16;
        let ranges = [(at(7), at(7)), (at(1100), at(1100))];
        let again = told(&mut a, &mut b, &ranges, 100, 1 << 20).unwrap();
        assert_eq!(again, (line, below));
        assert_eq!((a.1.1, b.1.1), (64, 64));
    }
    #[test]
    fn rows_that_came_and_went_do_not_unsettle_the_others() {
        let old = table(1000);
        let mut new = old.clone();
        new.insert(300, ["7777", "new", "1", "2"].map(String::from).to_vec());
        let (line, below) = both((&COLUMNS, &old), (&COLUMNS, &new), 100);
        assert!(line.starts_with("rows: 1 added, 0 removed, 0 changed; 1,000 -> 1,001 rows"));
        assert_eq!(
            below,
            "  row  @@     id  Name  price  note\n  301  +++  7777  new       1     2\n"
        );
        let (line, below) = both((&COLUMNS, &new), (&COLUMNS, &old), 100);
        assert!(line.starts_with("rows: 0 added, 1 removed, 0 changed; 1,001 -> 1,000 rows"));
        assert_eq!(
            below,
            "  row  @@     id  Name  price  note\n  301  ---  7777  new       1     2\n"
        );
        // As many rows as before, but not the same ones, and a cell changed as well.
        new.remove(600);
        new[800][2] = "-1".into();
        let (line, below) = both((&COLUMNS, &old), (&COLUMNS, &new), 100);
        assert!(line.starts_with("rows: 1 added, 1 removed, 1 changed; "));
        let marks: Vec<&str> = below.lines().map(|l| l[..10].trim()).collect();
        assert_eq!(
            marks,
            ["row  @@", "301  +++", "600  ---", "801  ->"],
            "{below}"
        );
        // A block of rows longer than a window, and another column in every row.
        let mut new = table(1000);
        let more =
            (0..500).map(|n| vec![(5000 + n).to_string(), "b".into(), "0".into(), "0".into()]);
        new.splice(400..400, more);
        for row in &mut new {
            row.push("3".into())
        }
        let wider = [&COLUMNS[..], &[("w", 1)]].concat();
        for memory in [30_000, 1 << 20] {
            let mut a = file(&COLUMNS, &old, 40, true);
            let mut b = file(&wider, &new, 60, true);
            let ranges = [(0..a.0.size, 0..b.0.size)];
            let (line, _) = told(&mut a, &mut b, &ranges, 5, memory).unwrap();
            assert!(
                line.starts_with("rows: 500 added, 0 removed, 0 changed;"),
                "{line}"
            );
        }
    }
    #[test]
    fn columns_are_matched_by_name() {
        let old = table(700);
        let pick = |rows: &Rows, order: &[usize]| -> Rows {
            let row = |r: &Vec<String>| order.iter().map(|&n| r[n].clone()).collect();
            rows.iter().map(row).collect()
        };
        let named = |order: &[usize]| -> Vec<_> { order.iter().map(|&n| COLUMNS[n]).collect() };
        let nothing = "rows: 0 added, 0 removed, 0 changed; 700 rows, ";
        // Added, removed, and in another order.
        let order = [0, 1, 3];
        let (few, fewer) = (named(&order), pick(&old, &order));
        let names = "  row  @@   id  Name  price  note\n";
        let (line, below) = both((&few, &fewer), (&COLUMNS, &old), 100);
        assert_eq!(line, format!("{nothing}4 columns; columns: price added"));
        let rest = "  all other values in the rows are unchanged\n";
        assert_eq!(below, format!("       !{:14}+++\n{names}{rest}", ""));
        let (line, below) = both((&COLUMNS, &old), (&few, &fewer), 100);
        assert_eq!(line, format!("{nothing}3 columns; columns: price removed"));
        assert_eq!(below, format!("       !{:14}---\n{names}{rest}", ""));
        let order = [2, 0, 3, 1];
        let (other, mut moved) = (named(&order), pick(&old, &order));
        let (line, below) = both((&COLUMNS, &old), (&other, &moved), 100);
        assert_eq!(line, format!("{nothing}4 columns"));
        assert_eq!(
            below,
            format!(
                "       !{0:11}:{0:9}:\n  row  @@   price  id  note  Name\n{rest}",
                ""
            )
        );
        moved[9][0] = "-3".into();
        let (_, below) = both((&COLUMNS, &old), (&other, &moved), 100);
        assert_eq!(
            below,
            format!(
                "       !{0:14}:{0:11}:\n  row  @@   price    id  note  Name\n   10  ->   279->-3   9     4    11\n",
                ""
            )
        );
        // Another width, where the values read the same or do not.
        let mut wide = COLUMNS;
        wide[1].1 = 9;
        wide[3].1 = 1;
        let mut new = old.clone();
        new[2][1] = "longer it".into();
        let (_, below) = both((&COLUMNS, &old), (&wide, &new), 100);
        assert_eq!(
            below,
            "  row  @@   id  Name          price  note\n    3  ->    2  1->longer it     62     2\n  columns of another width: Name, note\n"
        );
        // Two columns of the same shape that traded names hold other values, though hardly
        // a byte of the file changed.
        let (a, b) = ([("a", 2), ("b", 2)], [("b", 2), ("a", 2)]);
        let rows: Rows = (0..9).map(|n| vec![n.to_string(), "4".into()]).collect();
        let mut old = file(&a, &rows, 40, false);
        let mut new = file(&b, &rows, 40, false);
        let (line, _) = told(&mut old, &mut new, &[(0..9, 0..9)], 100, 1 << 20).unwrap();
        assert!(
            line.starts_with("rows: 0 added, 0 removed, 8 changed;"),
            "{line}"
        );
        // Nothing in common.
        let mut new = file(&[("c", 2), ("d", 2)], &rows, 40, false);
        assert!(told(&mut old, &mut new, &[(0..9, 0..9)], 100, 1 << 20).is_none());
    }
    #[test]
    fn bytes_that_moved_are_no_change() {
        let rows = table(500);
        for paged in [false, true] {
            // Only the header grew.
            let mut old = file(&COLUMNS, &rows, 40, paged);
            let mut new = file(&COLUMNS, &rows, 57, paged);
            let (line, below) = told(&mut old, &mut new, &[(0..40, 0..57)], 100, 1 << 20).unwrap();
            assert!(line.starts_with("rows: 0 added, 0 removed, 0 changed; 500 rows"));
            assert_eq!(below, "  no row differs, but other parts of the file do\n");
            assert_eq!((old.1.1, new.1.1), (0, 0), "no row is read for this");
        }
        // Equal bytes that belong to other columns are no equal rows.
        let rows: Rows = (0..60)
            .map(|_| ["1", "2"].map(String::from).to_vec())
            .collect();
        let columns = [("a", 1), ("b", 1)];
        let mut old = file(&columns, &rows, 40, false);
        let mut new = file(&columns, &rows, 40, false);
        new.0.start -= 1;
        let (line, _) = told(&mut old, &mut new, &[(0..1, 0..1)], 100, 1 << 20).unwrap();
        assert!(
            line.starts_with("rows: 0 added, 0 removed, 60 changed;"),
            "{line}"
        );
    }
    #[test]
    fn long_lists_are_cut_and_say_so() {
        let old = table(3000);
        let mut new = old.clone();
        for row in new.iter_mut().step_by(2) {
            row[2] = "-7".into()
        }
        let (line, below) = both((&COLUMNS, &old), (&COLUMNS, &new), 2);
        assert!(line.starts_with("rows: 0 added, 0 removed, 1,500 changed;"));
        assert_eq!(
            below,
            "  row  @@   id  Name  price   note\n\
             \x20   1  ->    0     0  0->-7      0\n\
             \x20   3  ->    2     1  62->-7     2\n  \
             changed in: price (1,500)\n  \
             changes 1 to 2 of 1,500. Next: --changes 3:4\n"
        );
        for row in &mut new {
            row[2] = "-7".into()
        }
        let (_, below) = both((&COLUMNS, &old), (&COLUMNS, &new), 100);
        assert_eq!(
            below,
            "  row  @@   id  Name  price    note\n\
             \x20   1  ->    0     0  0->-7       0\n\
             \x20   2  ->    1     7  31->-7      1\n\
             \x20   3  ->    2     1  62->-7      2\n\
             \x20   4  ->    3     8  93->-7      3\n\
             \x20   5  ->    4     2  124->-7     4\n  \
             column price changed in all 3,000 rows\n  \
             changes 1 to 5 of 3,000. Next: --changes 6:105\n"
        );
    }
    #[test]
    fn nothing_moves_the_cursor_and_nonsense_is_refused() {
        let columns = [("id", 4), ("N\x1b[2J\n", 6)];
        let rows = |text: &str| -> Rows { vec![vec!["1".into(), text.into()]] };
        let (_, below) = both((&columns, &rows("a")), (&columns, &rows("\x1b[2J\n")), 9);
        assert_eq!(
            below,
            "  row  @@   id  N\\u{1b}[2J\\n\n    1  ->    1  a->\\u{1b}[2J\\n\n"
        );
        let (_, below) = both((&[("id", 4)], &rows("a")), (&columns, &rows("a")), 9);
        assert!(
            !below.contains('\x1b') && below.contains("  +++\n  row  @@   id  N\\u{1b}[2J\\n\n")
        );

        // Layouts that disagree with the file or with themselves.
        let good = table(20);
        let check = |spoil: &dyn Fn(&mut Layout), memory: usize| {
            let mut old = file(&COLUMNS, &good, 40, false);
            let mut new = file(&COLUMNS, &table(19), 40, false);
            spoil(&mut new.0);
            let ranges = [(0..old.0.size, 0..new.1.0.len() as u64)];
            told(&mut old, &mut new, &ranges, 9, memory).is_none()
        };
        assert!(!check(&|_| {}, 1 << 20));
        assert!(check(&|t| t.rows = 0, 1 << 20));
        assert!(check(&|t| t.rows = u64::MAX, 1 << 20));
        assert!(check(&|t| t.start += 1, 1 << 20));
        assert!(check(&|t| t.columns[3].start = 15, 1 << 20));
        assert!(check(&|t| t.columns[3].width = u32::MAX, 1 << 20));
        assert!(check(&|t| t.columns.clear(), 1 << 20));
        assert!(check(&|_| {}, 100), "not even one row fits");
    }
    #[test]
    fn values_that_read_alike_are_not_taken_for_equal() {
        // Bytes that are no UTF-8, in a column of the same and of another width.
        for width in [4, 6] {
            let rows: Rows = vec![vec!["1".into(), "nXe".into()]];
            let mut old = file(&[("id", 4), ("N", 4)], &rows, 40, false);
            let mut new = file(&[("id", 4), ("N", width)], &rows, 40, false);
            (old.1.0[45], new.1.0[45]) = (0xe9, 0xe8);
            let ranges = [range(&old.1, &new.1)];
            let (line, below) = told(&mut old, &mut new, &ranges, 9, 1 << 20).unwrap();
            assert!(line.starts_with("rows: 0 added, 0 removed, 1 changed;"));
            assert!(below.contains("n\\xe9e->n\\xe8e\n"), "{below}");
        }
        // Text that only differs in the blanks at its end, and equal text before other bytes.
        let one = |text: &str| vec![vec!["1".to_string(), text.to_string()]];
        let columns = [("id", 4), ("N", 60)];
        let (_, below) = both((&columns, &one("a")), (&columns, &one("a ")), 9);
        assert_eq!(below, "  row  @@   id  N\n    1  ->    1  \"a\"->\"a \"\n");
        let (_, below) = both((&columns, &one("a\0x")), (&columns, &one("a\0y")), 9);
        assert_eq!(
            below,
            "  row  @@   id  N\n    1  ->    1  a->a\n  values that read the same before and after an arrow are equal, but stored in another way\n"
        );
        let long = "x".repeat(55);
        let texts = (one(&format!("{long}1")), one(&format!("{long}2")));
        let (_, below) = both((&columns, &texts.0), (&columns, &texts.1), 9);
        assert_eq!(
            below,
            "  row  @@   id  N\n    1  ->    1  …xxxxxxxxxxxxxxxx1->…xxxxxxxxxxxxxxxx2\n  1 value shortened: --full\n"
        );
    }
    #[test]
    fn columns_of_another_type_are_compared_by_value() {
        let mut rows = table(50);
        let mut old = file(&COLUMNS, &rows, 40, false);
        rows[8][2] = "77".into();
        // The same numbers as doubles.
        let mut wide = COLUMNS;
        wide[2].1 = 8;
        let mut new = file(&wide, &rows, 40, false);
        new.0.columns[2].kind = Kind::Double;
        for (n, row) in rows.iter().enumerate() {
            let value: f64 = row[2].parse().unwrap();
            new.1.0[40 + 20 * n + 10..][..8].copy_from_slice(&value.to_le_bytes());
        }
        let ranges = [range(&old.1, &new.1)];
        let (line, below) = told(&mut old, &mut new, &ranges, 9, 1 << 20).unwrap();
        assert!(
            line.starts_with("rows: 0 added, 0 removed, 1 changed;"),
            "{line}"
        );
        assert_eq!(
            below,
            "  row  @@   id  Name  price    note\n    9  ->    8     4  248->77     3\n  columns of another type: price\n"
        );
    }
    #[test]
    fn long_strings_are_left_out_and_named() {
        let columns = [("id", 4), ("text", 8), ("price", 4)];
        let row = |id: usize, text: usize| [id, text, 5].map(|n| n.to_string()).to_vec();
        let rows: Rows = (0..30).map(|n| row(n, n)).collect();
        // A row comes in, and all references after it change.
        let mut more: Rows = (0..31).map(|n| row(n - usize::from(n > 9), n)).collect();
        more[9][0] = "99".into();
        let make = |rows: &Rows, end: &[u8]| {
            let mut made = file(&columns, rows, 40, false);
            made.0.columns[1].kind = Kind::Other;
            made.1.0.extend(end);
            made.0.size = made.1.0.len() as u64;
            made
        };
        let say = |new: &mut (Layout, Mem)| {
            let mut old = make(&rows, b"one");
            let ranges = [range(&old.1, &new.1)];
            told(&mut old, new, &ranges, 9, 1 << 20).unwrap()
        };
        let (line, below) = say(&mut make(&more, b"one"));
        assert!(
            line.starts_with("rows: 1 added, 0 removed, 0 changed;"),
            "{line}"
        );
        let skipped = "  the long strings in column text are not compared";
        assert_eq!(
            below,
            format!(
                "  row  @@   id  text            price\n   10  +++  99  (not compared)      5\n{skipped}\n"
            )
        );
        let outside =
            "  the file also differs outside its rows (labels, dates), which is not compared\n";
        let (_, below) = say(&mut make(&rows, b"two"));
        assert_eq!(
            below,
            format!(
                "{skipped}, and the part of the file that holds them differs\n  \
                 all other values in the rows are unchanged\n{outside}"
            )
        );
        // Not silent about it where rows changed as well.
        let mut edit = rows.clone();
        edit[3][2] = "6".into();
        let (_, below) = say(&mut make(&edit, b"two"));
        assert!(below.contains("holds them differs\n") && below.contains(outside));
        assert!(
            below.contains("\n    4  ->    3  (not compared)  5->6\n"),
            "{below}"
        );
    }
    #[test]
    fn rows_marked_as_deleted_are_mentioned() {
        let rows = table(40);
        let make = |marks: &[usize]| {
            let mut made = file(&COLUMNS, &rows, 40, true);
            made.0.format = Format::Sas;
            let page = made.0.page as usize;
            for mark in marks {
                made.1.0[40 + mark * page + 1] = 0x80
            }
            made
        };
        let note = "rows as deleted, and diff does not tell those from the others\n";
        for (old, new, who) in [
            (&[][..], &[3][..], "the new version marks"),
            (&[7], &[], "the old version marks"),
            (&[0], &[0, 1], "both versions mark"),
        ] {
            let (mut a, mut b) = (make(old), make(new));
            // Even if nothing but the mark is within the range.
            let mut near = range(&a.1, &b.1);
            if old == [0] {
                near = (0..near.0.end, 0..near.1.end)
            }
            let (line, below) = told(&mut a, &mut b, &[near], 9, 1 << 20).unwrap();
            assert!(line.starts_with("rows: 0 added, 0 removed, 0 changed;"));
            assert!(below.starts_with(&format!("  {who} {note}")), "{below}");
            assert!(!below.contains("no row differs"), "{below}");
        }
        // Another row of a marked page: only the bytes behind the rows of the page change.
        // The last page has nothing behind its rows here, so it is one before.
        for mark in [3, 6] {
            let (mut a, mut b) = (make(&[mark]), make(&[mark]));
            let tail = 40 + (mark + 1) * a.0.page as usize - 1;
            b.1.0[tail] ^= 1;
            let near = tail as u64..tail as u64 + 1;
            let ranges = [(near.clone(), near)];
            let (_, below) = told(&mut a, &mut b, &ranges, 9, 1 << 20).unwrap();
            assert!(
                below.starts_with(&format!("  both versions mark {note}")),
                "{below}"
            );
        }
        let (mut a, mut b) = (make(&[]), make(&[]));
        b.1.0[40 + 5] ^= 1;
        let near = range(&a.1, &b.1);
        let (_, below) = told(&mut a, &mut b, &[near], 9, 1 << 20).unwrap();
        assert!(!below.contains("deleted"), "{below}");
    }
}
