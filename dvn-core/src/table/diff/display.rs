use super::{
    super::show::{self, Both, Cell, Mark, Shown, Table},
    ASTRAY, Pair, Rows, Tables,
    columns::{called, full, name, place, plain},
    own,
};
use crate::{
    Result, Value, bad,
    found::Held,
    list::Entry,
    rows::{self, group},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// Some changes, and the numbers of their rows if they are known.
pub(super) type Batch = (Vec<Entry>, Option<Vec<u64>>);

/// Names of columns that could not be read, and why.
pub(super) type Unread = BTreeSet<(String, &'static str)>;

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
pub(super) enum Places {
    /// How many rows come before each one that the walker did not see.
    Rows(Vec<u64>),
    /// Where each one starts in the file.
    Bytes(Vec<u64>),
    /// The line of each one in the old and in the new version.
    Lines(Vec<(u64, u64)>),
}

impl Places {
    pub(super) fn part(&self, part: Range<usize>) -> Self {
        match self {
            Self::Rows(all) => Self::Rows(all[part].to_vec()),
            Self::Bytes(all) => Self::Bytes(all[part].to_vec()),
            Self::Lines(all) => Self::Lines(all[part].to_vec()),
        }
    }
}

/// All batches and workers use the same columns and traversal order.
pub(super) struct Projection {
    pub(super) columns: Vec<show::Column>,
    /// For each of them the place in `shared`, if it is compared.
    pairs: Vec<Option<usize>>,
    /// The columns by their places in the old and in the new version.
    order: (Vec<usize>, Vec<usize>),
}

impl Projection {
    pub(super) fn new(all: &[(show::Column, Option<usize>)], chosen: &[usize]) -> Self {
        let (columns, pairs): (Vec<_>, _) = chosen.iter().map(|&n| all[n]).unzip();
        Self {
            order: (show::order(&columns, false), show::order(&columns, true)),
            columns,
            pairs,
        }
    }
}

/// The rows that are listed, read again from both versions.
pub(super) struct Listed<'a, 't> {
    tables: &'a mut Tables<'t>,
    shown: &'a Projection,
    entries: &'a [Entry],
    places: Places,
    kept: show::Kept,
    /// The row that was loaded, and its numbers.
    at: (u64, u64),
    row: Both,
    mark: Mark,
    /// Whether an equal value was stored in another way.
    pub(super) stored: bool,
}

impl<'a, 't> Listed<'a, 't> {
    pub(super) fn new(
        tables: &'a mut Tables<'t>,
        shown: &'a Projection,
        entries: &'a [Entry],
        places: Places,
    ) -> Self {
        Self {
            tables,
            shown,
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
        let pair = &self.tables.columns.shared[self.shown.pairs[column]?];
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
        &self.shown.columns
    }
    fn name(&self, column: usize, most: usize) -> String {
        let names = called(
            &self.shown.columns[column],
            self.tables.old,
            self.tables.new,
        );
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
            let mut changed = (0..self.shown.columns.len()).filter_map(|c| self.changed(c));
            self.stored = changed.any(|pair| self.equal(pair))
        }
        Ok(mark)
    }
    fn endings(&self) -> Option<(&[u8], &[u8])> {
        if self.mark != Mark::Changed || !self.tables.columns.line_breaks {
            return None;
        }
        let was = super::super::csv::ending(&self.row.0);
        let now = super::super::csv::ending(&self.row.1);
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
            let of = self.shown.columns[column];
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
            true => (
                &mut *self.tables.new,
                &self.shown.order.1,
                self.at.1,
                &row.1,
            ),
            false => (
                &mut *self.tables.old,
                &self.shown.order.0,
                self.at.0,
                &row.0,
            ),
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
