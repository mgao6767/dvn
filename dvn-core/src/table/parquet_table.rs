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
    parquet_rows::{Cells, LIMIT, NESTED, NULL, READER, Rows, SMALL, WINDOW},
};
use crate::table::reader::{Coverage, Decode, Schema};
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
mod tests {
    use super::super::parquet_rows::tests::{
        Column, Data, PACKED_FILES, column, file, say, some, with, word,
    };
    use super::*;
    use parquet::basic::{Encoding, LogicalType};

    const ONE: (usize, usize) = (1, 1 << 25);
    fn texts(rows: usize) -> Column {
        column("name", Data::Bytes(some(rows, word))).of(LogicalType::String)
    }
    /// A number for each row, a text and a price.
    fn sample(rows: usize) -> Vec<Column> {
        let price = |n: usize| n as f64 / 4.0;
        vec![
            column("id", Data::Long((0..rows as i64).map(Some).collect())),
            texts(rows),
            column(
                "price",
                Data::Double((0..rows).map(price).map(Some).collect()),
            ),
        ]
    }
    fn change(c: &mut Column, edit: impl Fn(&mut Vec<Option<f64>>)) {
        match &mut c.data {
            Data::Double(v) => edit(v),
            _ => unreachable!(),
        }
    }
    /// Take these rows out of every column.
    fn without(columns: &[Column], gone: Range<usize>) -> Vec<Column> {
        fn cut<V: Clone>(v: &mut Vec<V>, gone: Range<usize>) {
            v.drain(gone);
        }
        let mut columns = columns.to_vec();
        for c in &mut columns {
            match &mut c.data {
                Data::Long(v) => cut(v, gone.clone()),
                Data::Bytes(v) => cut(v, gone.clone()),
                Data::Double(v) => cut(v, gone.clone()),
                _ => unreachable!(),
            }
        }
        columns
    }
    #[track_caller]
    fn check(old: &[u8], new: &[u8], expected: &str) {
        let said = say(old, new, ONE);
        assert!(said == expected, "{said}\ninstead of\n{expected}")
    }

    #[test]
    fn changed_rows_are_listed() {
        let first = sample(1000);
        let old = file(&first, &[600, 400], false);
        let mut next = first.clone();
        change(&mut next[2], |v| {
            (v[4], v[5], v[700]) = (None, Some(-0.5), Some(1e9))
        });
        let Data::Bytes(v) = &mut next[1].data else {
            unreachable!()
        };
        // A null, the text that reads like it, and an empty one.
        (v[1], v[3], v[5]) = (None, Some(b"null".into()), Some(vec![]));
        check(
            &old,
            &file(&next, &[600, 400], true),
            "rows: 0 added, 0 removed, 5 changed; 1,000 rows, 3 columns\n\
             \x20 row  @@    id  name              price\n\
             \x20   2  ->     1  aword1->null      0.25\n\
             \x20   4  ->     3  null->\"null\"      0.75\n\
             \x20   5  ->     4  aaaaword16        1->null\n\
             \x20   6  ->     5  word25word25->\"\"  1.25->-0.5\n\
             \x20 701  ->   700  word51            175->1000000000\n\
             \x20 stored in another way, with the same values: id (2 of 2 row groups)\n",
        );
        // Rows that go from the second row group, and others that come at the end.
        let fewer = without(&first, 650..652);
        check(
            &old,
            &file(&fewer, &[600, 398], false),
            "rows: 0 added, 2 removed, 0 changed; 1,000 -> 998 rows, 3 columns\n\
             \x20 row  @@    id  name           price\n\
             \x20 651  ---  650  word30word30   162.5\n\
             \x20 652  ---  651                162.75\n",
        );
        check(
            &file(&fewer, &[600, 398], false),
            &old,
            "rows: 2 added, 0 removed, 0 changed; 998 -> 1,000 rows, 3 columns\n\
             \x20 row  @@    id  name           price\n\
             \x20 651  +++  650  word30word30   162.5\n\
             \x20 652  +++  651                162.75\n",
        );
        let more = file(&sample(1002), &[600, 402], false);
        check(
            &old,
            &more,
            "rows: 2 added, 0 removed, 0 changed; 1,000 -> 1,002 rows, 3 columns\n\
             \x20   row  @@     id  name             price\n\
             \x20 1,001  +++  1000  word16             250\n\
             \x20 1,002  +++  1001  aword25aword25  250.25\n",
        );
    }
    #[test]
    fn columns_come_go_and_move() {
        let first = sample(500);
        let old = file(&first, &[300, 200], false);
        let mut next = first.clone();
        change(&mut next[2], |v| v[8] = Some(3.0));
        let half = column(
            "half",
            Data::Double((0..500).map(|n| Some(n as f64 / 2.0)).collect()),
        );
        next.insert(1, half);
        check(
            &old,
            &file(&next, &[300, 200], false),
            "rows: 0 added, 0 removed, 1 changed; 500 rows, 4 columns; columns: half added\n\
             \x20      !         +++\n\
             \x20 row  @@   id  half  name                price\n\
             \x20   9  ->    8     4  aaaword64aaaword64  2->3\n",
        );
        next.swap(2, 3);
        next.remove(1);
        check(
            &old,
            &file(&next, &[300, 200], false),
            "rows: 0 added, 0 removed, 1 changed; 500 rows, 3 columns\n\
             \x20      !               :\n\
             \x20 row  @@   id  price  name\n\
             \x20   9  ->    8  2->3   aaaword64aaaword64\n",
        );
        next.pop();
        check(
            &old,
            &file(&next, &[300, 200], false),
            "rows: 0 added, 0 removed, 1 changed; 500 rows, 2 columns; columns: name removed\n\
             \x20      !        ---\n\
             \x20 row  @@   id  name                price\n\
             \x20   9  ->    8  aaaword64aaaword64  2->3\n",
        );
        // Another type, with the same values but for one.
        let mut next = first.clone();
        next[0].data = Data::Double((0..500).map(|n| Some(n as f64)).collect());
        change(&mut next[0], |v| v[9] = Some(9.5));
        check(
            &old,
            &file(&next, &[300, 200], false),
            "rows: 0 added, 0 removed, 1 changed; 500 rows, 3 columns\n\
             \x20 row  @@   id      name  price\n\
             \x20  10  ->   9->9.5         2.25\n\
             \x20 columns of another type: id\n",
        );
    }
    #[test]
    fn the_same_values_are_no_change() {
        let first = sample(500);
        let old = file(&first, &[300, 200], false);
        let mut next = first.clone();
        next[2].encoding = Some(Encoding::BYTE_STREAM_SPLIT);
        check(
            &old,
            &file(&next, &[300, 200], false),
            "rows: 0 added, 0 removed, 0 changed; 500 rows, 3 columns\n\
             \x20 stored in another way, with the same values: price (2 of 2 row groups)\n",
        );
        check(
            &old,
            &file(&first, &[100, 400], false),
            "rows: 0 added, 0 removed, 0 changed; 500 rows, 3 columns\n\
             \x20 no row differs, but they are in other row groups than before\n",
        );
        let packed = |n: usize| PACKED_FILES[n].1;
        check(
            packed(0),
            packed(1),
            "rows: 0 added, 0 removed, 0 changed; 60 rows, 2 columns\n\
             \x20 stored in another way, with the same values: n (2 of 2 row groups), s (2 of 2)\n",
        );
        check(
            packed(4),
            packed(1),
            "rows: 0 added, 0 removed, 0 changed; 60 rows, 2 columns\n\
             \x20 stored in another way, with the same values: n (2 of 2 row groups), s (2 of 2)\n",
        );
    }
    #[test]
    fn nested_columns_are_named() {
        let mut first = sample(500);
        let mut part = first[2].clone();
        (part.name, part.nested) = ("part", true);
        first.insert(1, part);
        let old = file(&first, &[300, 200], false);
        let mut next = first.clone();
        change(&mut next[3], |v| v[8] = Some(3.0));
        check(
            &old,
            &file(&next, &[300, 200], false),
            "rows: 0 added, 0 removed, 1 changed; 500 rows, 4 columns\n\
             \x20 row  @@   id  s.part      name                price\n\
             \x20   9  ->    8  {\"part\":2}  aaaword64aaaword64  2->3\n",
        );
        change(&mut next[1], |v| v[400] = Some(3.0));
        let said = say(&old, &file(&next, &[300, 200], false), ONE);
        assert!(said.contains("0 added, 0 removed, 2 changed"), "{said}");
        assert!(said.contains(r#"{"part":100}->{"part":3}"#), "{said}");
        check(
            &old,
            &file(&without(&first, 7..8), &[299, 200], false),
            "rows: 0 added, 1 removed, 0 changed; 500 -> 499 rows, 4 columns\n\
             \x20 row  @@   id  s.part         name      price\n\
             \x20   8  ---   7  {\"part\":1.75}  aaword49   1.75\n",
        );
        // A column that has the name of a member.
        let mut next = first.clone();
        (next[1].name, next[1].nested) = ("s.part", false);
        check(
            &old,
            &file(&next, &[300, 200], false),
            "rows: 500 (same); 4 columns\n\
             \x20 columns added: s.part\n\
             \x20 columns removed: s.part\n\
             \x20 changed rows are not listed: two columns have the same name\n",
        );
    }
    #[test]
    fn a_new_column_that_cannot_be_read_is_named() {
        let first = sample(500);
        let old = file(&first, &[300, 200], false);
        let mut next = first.clone();
        change(&mut next[2], |v| v[8] = Some(3.0));
        let mut more = first[2].clone();
        more.name = "more";
        next.push(more);
        let mut new = file(&next, &[300, 200], false);
        let at = with(&new, |footer| footer.chunk(0, 3).at.clone()).unwrap();
        new[at.start as usize..at.end as usize].fill(0xff);
        check(
            &old,
            &new,
            "rows: 0 added, 0 removed, 1 changed; 500 rows, 4 columns; columns: more added\n\
             \x20      !                                   +++\n\
             \x20 row  @@   id  name                price  more\n\
             \x20   9  ->    8  aaaword64aaaword64  2->3   (not readable)\n\
             \x20 not readable: more (a page is damaged, or stored in a way that dvn does not know)\n",
        );
        // A column of both versions that cannot be read leaves no table.
        let mut new = file(&next, &[299, 201], false);
        let at = with(&new, |footer| footer.chunk(1, 2).at.clone()).unwrap();
        new[at.start as usize..at.end as usize].fill(0xff);
        let said = say(&old, &new, ONE);
        assert!(
            said.starts_with("rows: 500 (same); 3 -> 4 columns\n"),
            "{said}"
        );
        assert!(said.contains("changed rows are not listed: a page is damaged"));
    }
    /// Many rows, so that several workers decode them.
    #[test]
    fn threads_make_no_difference() {
        let rows = 90_000;
        let first = sample(rows);
        let mut next = first.clone();
        change(&mut next[2], |v| (v[100], v[70_000]) = (Some(0.5), None));
        let next = without(&next, 40_000..40_003);
        let old = file(&first, &[rows], false);
        let new = file(&next, &[50_000, rows - 50_003], true);
        let one = say(&old, &new, ONE);
        assert!(
            one.starts_with("rows: 0 added, 3 removed, 2 changed; 90,000 -> 89,997 rows"),
            "{one}"
        );
        for limits in [(1, 1 << 30), (2, 1 << 30), (7, 1 << 30), (7, 1 << 28)] {
            assert_eq!(say(&old, &new, limits), one)
        }
        assert_eq!(one.lines().count(), 7, "{one}");
    }
    #[test]
    fn damaged_files_never_give_a_wrong_table() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize % n
        };
        let (mut told, mut refused) = (0, 0);
        for encoding in [
            None,
            Some(Encoding::DELTA_BYTE_ARRAY),
            Some(Encoding::DELTA_LENGTH_BYTE_ARRAY),
        ] {
            let mut columns = sample(2000);
            columns[1].encoding = encoding;
            let good = file(&columns, &[1200, 800], encoding.is_some());
            let other = file(&without(&columns, 5..6), &[1199, 800], false);
            for n in 0..300 {
                let mut new = good.clone();
                for _ in 0..=next(3) {
                    let at = 4 + next(good.len() - 4);
                    new[at] = match next(3) {
                        0 => 0xff,
                        1 => new[at] ^ 1 << next(8),
                        _ => next(256) as u8,
                    }
                }
                let said = say(if n % 2 == 0 { &good } else { &other }, &new, ONE);
                assert!(!said.contains("not readable"), "{said}");
                let table = said.contains(" changed; ");
                // A table counts all rows, or there is none.
                assert!(!table || said.contains(" 2,000 rows, 3 columns"), "{said}");
                told += usize::from(table);
                refused += usize::from(!table)
            }
        }
        assert!(told > 100 && refused > 100, "{told} {refused}")
    }
}
