//! The rows of R data frames, for `diff` and `show`.
use super::{
    diff::{self, Answer, Number, Plan, Value},
    layout::{Column, Format, Kind as Shown, plain},
    parquet_rows::{clock, day_of},
    r::{self, Active, Frame, Kind, ROWS},
    r_stream::{Step, Stop, answer},
};
use crate::table::reader::{Coverage, Decode, Schema};
use crate::{
    Result,
    diff::Span,
    report::Report,
    rows::{self, Text, group},
};
use std::borrow::Cow;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Mutex,
};

type Opens<'a, T> = dyn Fn(bool) -> Result<T> + Sync + 'a;
/// What is to be said besides the rows, given how many of them differ.
type Notes<'a> = dyn Fn(u64) -> Vec<String> + 'a;
/// What stands for a missing value, as in R.
const NA: &str = "NA";
/// Bytes of single cells that are kept because they are often asked for twice.
const KEPT: usize = 4 << 20;
/// Fewer rows than this are read by one worker.
const FEW: u64 = 2048;

/// Some of the columns, and where they are being read.
struct Worker<T> {
    text: T,
    columns: Vec<(usize, Option<Active>)>,
    /// Their cells, row by row.
    cells: Vec<u8>,
}
impl<T: Text> Worker<T> {
    fn width(&self, frame: &Frame) -> usize {
        let columns = self.columns.iter();
        columns.map(|(n, _)| frame.columns[*n].width()).sum()
    }
    fn read(&mut self, frame: &Frame, rows: Range<u64>) -> Step<()> {
        let row = self.width(frame);
        self.cells.clear();
        self.cells.resize((rows.end - rows.start) as usize * row, 0);
        let mut start = 0;
        for (n, active) in &mut self.columns {
            let column = &frame.columns[*n];
            let width = column.width();
            let cells = &mut self.cells;
            column.cells(active, &mut self.text, rows.clone(), |n, cell, _| {
                let at = n * row + start;
                cells[at..at + width].copy_from_slice(cell)
            })?;
            start += width
        }
        Ok(())
    }
}
/// A cell, and its text if that is not in it.
type Cell = (Vec<u8>, Option<Vec<u8>>);
/// One version for the walker.
struct Side<'a, T> {
    frame: &'a Frame,
    columns: Vec<Column>,
    width: usize,
    /// They have all columns that are compared.
    workers: Vec<Mutex<Worker<T>>>,
    /// The rows that were read last.
    held: Range<u64>,
    bytes: Vec<u8>,
    /// Reads single cells of any column.
    single: Worker<T>,
    known: BTreeMap<(usize, u64), Cell>,
    size: usize,
    /// Why rows could not be read.
    why: Option<&'static str>,
    /// Columns that could not be read where they were shown, with the reason.
    unread: BTreeSet<(usize, &'static str)>,
    notes: Option<&'a Notes<'a>>,
}
impl<'a, T: Text + Send> Side<'a, T> {
    /// `compared` are the places of the columns whose cells are in the rows.
    fn new(
        (frame, new): (&'a Frame, bool),
        open: &Opens<'_, T>,
        compared: &BTreeSet<usize>,
        threads: usize,
    ) -> Result<Self> {
        let mut width = 0;
        let columns = frame.columns.iter().enumerate().map(|(n, c)| {
            let start = width;
            if compared.contains(&n) {
                width += c.width()
            }
            Column {
                name: rows::spelled(&c.name),
                start: start as u32,
                width: (width - start) as u32,
                kind: match c.kind {
                    Kind::Nested => Shown::Other,
                    _ => Shown::Decoded,
                },
            }
        });
        let columns = columns.collect();
        let all: Vec<usize> = compared
            .iter()
            .copied()
            .filter(|&n| frame.columns[n].width() != 0)
            .collect();
        let mut workers = Vec::new();
        for some in all.chunks(all.len().div_ceil(threads.max(1)).max(1)) {
            workers.push(Mutex::new(Worker {
                text: open(new)?,
                columns: some.iter().map(|&n| (n, None)).collect(),
                cells: Vec::new(),
            }))
        }
        Ok(Self {
            frame,
            columns,
            width,
            workers,
            held: 0..0,
            bytes: Vec::new(),
            single: Worker {
                text: open(new)?,
                columns: (0..frame.columns.len()).map(|n| (n, None)).collect(),
                cells: Vec::new(),
            },
            known: BTreeMap::new(),
            size: 0,
            why: None,
            unread: BTreeSet::new(),
            notes: None,
        })
    }
    /// Add these rows to those that are held.
    fn load(&mut self, rows: Range<u64>) -> Step<()> {
        let few = rows.end - rows.start < FEW;
        let threads = if few { 1 } else { self.workers.len() };
        let frame = self.frame;
        let read = |worker: &Mutex<Worker<T>>| {
            let mut worker = worker.lock().unwrap();
            worker.read(frame, rows.clone())
        };
        for told in crate::parallel::map(threads, &self.workers, read) {
            told?
        }
        let from = self.bytes.len();
        let count = (rows.end - rows.start) as usize;
        self.bytes.resize(from + count * self.width, 0);
        let mut start = 0;
        for worker in &mut self.workers {
            let worker = worker.get_mut().unwrap();
            let width = worker.width(frame);
            let rows = self.bytes[from..].chunks_exact_mut(self.width);
            for (row, cells) in rows.zip(worker.cells.chunks_exact(width)) {
                row[start..start + width].copy_from_slice(cells)
            }
            start += width
        }
        Ok(())
    }
    fn hold(&mut self, rows: Range<u64>) -> Step<()> {
        if self.width == 0 || rows.start >= self.held.start && rows.end <= self.held.end {
            return Ok(());
        }
        // Rows in order go on where the last ones ended.
        let kept = match self.held.contains(&rows.start) {
            true => self.held.end - rows.start,
            false => 0,
        };
        let gone = self.bytes.len() - kept as usize * self.width;
        self.bytes.drain(..gone);
        let from = rows.start + kept;
        self.held = 0..0;
        let read = self.load(from..rows.end);
        match read {
            Ok(()) => self.held = rows,
            Err(_) => self.bytes.clear(),
        }
        read
    }
    /// One cell with its text, read from the file.
    fn fetch(&mut self, row: u64, column: usize) -> Step<Cell> {
        if let Some(cell) = self.known.get(&(column, row)) {
            return Ok(cell.clone());
        }
        let mut found = None;
        let active = &mut self.single.columns[column].1;
        let text = &mut self.single.text;
        self.frame.columns[column].cells(active, text, row..row + 1, |_, cell, text| {
            let long = matches!(r::value(cell), r::Value::Elsewhere);
            let text = text.filter(|_| long).map(<[u8]>::to_vec);
            found = Some((cell.to_vec(), text))
        })?;
        let cell = found.ok_or(Stop::Why(super::r_stream::DAMAGED))?;
        if self.size > KEPT {
            self.known.clear();
            self.size = 0
        }
        self.size += 128 + cell.1.as_ref().map_or(0, Vec::len);
        self.known.insert((column, row), cell.clone());
        Ok(cell)
    }
    /// Do something with a value. A cell of a column that is not compared is empty.
    fn with<R>(
        &mut self,
        (row, column): (u64, usize),
        cell: &[u8],
        f: impl FnOnce(Kind, r::Value<'_>) -> R,
    ) -> Result<Answer<R>> {
        let kind = self.frame.columns[column].kind;
        match r::value(cell) {
            r::Value::Elsewhere => {}
            value => return Ok(Ok(f(kind, value))),
        }
        let found = answer(self.fetch(row, column))?;
        if let Err(why) = found {
            self.unread.insert((column, why));
        }
        Ok(found.map(|(cell, text)| match text {
            Some(text) => f(kind, r::Value::Text(&text)),
            None => f(kind, r::value(&cell)),
        }))
    }
    fn text(&mut self, at: (u64, usize), cell: &[u8], exact: bool) -> Result<String> {
        if self.frame.columns[at.1].kind == Kind::Nested {
            return Ok(diff::SKIPPED.into());
        }
        let text = self.with(at, cell, |kind, value| match value {
            r::Value::Text(text) if exact => format!("\"{}\"", rows::spelled(text)),
            r::Value::Text(text) => match rows::show(text, usize::MAX) {
                text if text == NA => format!("\"{text}\""),
                text => text,
            },
            value => written(kind, value, exact).unwrap_or_else(|| NA.into()),
        })?;
        Ok(text.unwrap_or_else(|_| "(not readable)".into()))
    }
}
/// A number, date or time as text. None if it is missing.
fn written(kind: Kind, value: r::Value<'_>, exact: bool) -> Option<String> {
    let v = match value {
        r::Value::Real(v) => v,
        r::Value::Long(v) => return Some(v.to_string()),
        _ => return None,
    };
    let number = || match v {
        v if v.is_nan() => "NaN".into(),
        f64::INFINITY => "Inf".into(),
        f64::NEG_INFINITY => "-Inf".into(),
        v => plain(v, v),
    };
    Some(match kind {
        _ if exact => number(),
        Kind::Logical => (v != 0.0).to_string(),
        Kind::Date if v.fract() == 0.0 && v.abs() < 1e9 => day_of(v as i128).unwrap_or_else(number),
        Kind::Stamp => stamp(v).unwrap_or_else(number),
        _ => number(),
    })
}
/// Seconds since 1970, if microseconds tell all about them.
fn stamp(v: f64) -> Option<String> {
    const DAY: i128 = 86_400_000_000;
    let micros = (v * 1e6).round();
    if micros.abs() >= 1e18 || micros / 1e6 != v {
        return None;
    }
    let micros = micros as i128;
    let day = day_of(micros.div_euclid(DAY))?;
    Some(format!("{day} {}Z", clock(micros.rem_euclid(DAY) * 1000)))
}
impl<T: Text + Send> Schema for Side<'_, T> {
    fn columns(&self) -> &[Column] {
        &self.columns
    }
    fn width(&self) -> usize {
        self.width
    }
    fn count(&self) -> u64 {
        self.frame.rows
    }
    fn coding(&self) -> (Format, bool) {
        (Format::Rds, false)
    }
    fn holds(&self, column: usize) -> &'static str {
        self.frame.columns[column].holds()
    }
}

impl<T: Text + Send> Decode for Side<'_, T> {
    /// Only a missing value looks another way among texts than among numbers.
    fn value<'a>(&self, _: usize, cell: &'a [u8]) -> Cow<'a, [u8]> {
        match r::value(cell) {
            r::Value::Missing => Cow::Borrowed(&[]),
            _ => cell.into(),
        }
    }
    fn amount(&self, _: usize, cell: &[u8]) -> Option<Number> {
        match r::value(cell) {
            r::Value::Real(v) => Some(Number::Real(v)),
            r::Value::Long(v) => Some(Number::Whole(v.into())),
            _ => None,
        }
    }
    fn show(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        self.text((row, column), cell, false)
    }
    fn exact(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        self.text((row, column), cell, true)
    }
    fn full(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Value> {
        if self.frame.columns[column].kind == Kind::Nested {
            return Ok(Value::NotRead("nested"));
        }
        let value = self.with((row, column), cell, |kind, value| match value {
            r::Value::Text(text) => Value::Text(text.to_vec()),
            value => match written(kind, value, false) {
                Some(text) => Value::Text(text.into_bytes()),
                None => Value::Missing,
            },
        })?;
        Ok(value.unwrap_or_else(Value::NotRead))
    }
}

impl<T: Text + Send> Coverage for Side<'_, T> {
    fn notes(&self, rows: u64) -> Option<Vec<String>> {
        Some(self.notes.map_or(Vec::new(), |notes| notes(rows)))
    }
    fn unread(&self) -> Vec<(String, &'static str)> {
        let name = |&(column, why): &(usize, _)| (self.columns[column].name.clone(), why);
        self.unread.iter().map(name).collect()
    }
}

impl<T: Text + Send> diff::Rows for Side<'_, T> {
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        if let Err(why) = answer(self.hold(rows.clone()))? {
            self.why = Some(why);
            return Ok(false);
        }
        if self.width != 0 {
            let place = |row: u64| (row - self.held.start) as usize * self.width;
            into.extend_from_slice(&self.bytes[place(rows.start)..place(rows.end)])
        }
        Ok(true)
    }
    /// A row is in as many places as there are columns.
    fn offset(&mut self, _: u64) -> Result<Option<u64>> {
        Ok(None)
    }
}

/// The rows that may differ. Blocks of rows with equal digests in all compared columns are
/// left out as long as rows with the same number stand beside each other.
fn suspects(a: &Frame, b: &Frame, pairs: &[(usize, usize)]) -> Vec<Span> {
    let equal = |block: u64| {
        let mut pairs = pairs.iter();
        pairs.all(|&(i, j)| a.columns[i].agrees(&b.columns[j], block as usize))
    };
    if a.rows != b.rows {
        let whole = a.rows.min(b.rows) / ROWS;
        let same = (0..whole).take_while(|&block| equal(block)).count() as u64;
        return vec![(same * ROWS..a.rows, same * ROWS..b.rows)];
    }
    let mut parts: Vec<Span> = Vec::new();
    for block in 0..a.rows.div_ceil(ROWS) {
        if equal(block) {
            continue;
        }
        let rows = block * ROWS..a.rows.min((block + 1) * ROWS);
        match parts.last_mut() {
            Some(last) if last.0.end == rows.start => {
                (last.0.end, last.1.end) = (rows.end, rows.end)
            }
            _ => parts.push((rows.clone(), rows)),
        }
    }
    parts
}
/// What is said below the table, in which `rows` rows differ.
fn notes(a: &Frame, b: &Frame, pairs: &[(usize, usize)], rows: u64) -> Vec<String> {
    let mut notes = Vec::new();
    let both = || pairs.iter().map(|&(i, j)| (&a.columns[i], &b.columns[j]));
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
    let name = |c: &r::Column| rows::show(&c.name, 48);
    let types = both().filter(|(x, y)| x.says() != y.says());
    say(
        "columns of another type",
        types
            .map(|(x, y)| {
                let says = |c: &r::Column| rows::show(c.says().as_bytes(), 48);
                format!("{} ({} -> {})", name(y), says(x), says(y))
            })
            .collect(),
    );
    let levels = both().filter(|(x, y)| x.levels_differ(y));
    say(
        "factors with other levels",
        levels.map(|(_, y)| name(y)).collect(),
    );
    let other = both().filter(|(x, y)| x.others != y.others);
    say(
        "columns with other attributes",
        other
            .map(|(x, y)| {
                let all: BTreeSet<_> = x.others.keys().chain(y.others.keys()).collect();
                let which = all
                    .into_iter()
                    .filter(|&k| x.others.get(k) != y.others.get(k));
                let which: Vec<_> = which.map(|k| rows::show(k.as_bytes(), 48)).collect();
                format!("{} ({})", name(y), which.join(", "))
            })
            .collect(),
    );
    let nested = |c: &r::Column| c.kind == Kind::Nested;
    for (same, what) in [
        (false, "and their stored bytes differ"),
        (true, "but their stored bytes are the same"),
    ] {
        let which = both().filter(|(x, y)| (nested(x) || nested(y)) && x.same(y) == same);
        say(
            &format!("nested columns are not compared, {what}"),
            which.map(|(_, y)| name(y)).collect(),
        )
    }
    let all: BTreeSet<_> = a.others.keys().chain(b.others.keys()).collect();
    let which = all
        .into_iter()
        .filter(|&k| a.others.get(k) != b.others.get(k));
    say(
        "the table has other attributes",
        which.map(|k| rows::show(k.as_bytes(), 48)).collect(),
    );
    if a.class != b.class {
        let says = |f: &Frame| rows::show(f.class.join("/").as_bytes(), 96);
        notes.push(format!("the class was {} and is {}", says(a), says(b)))
    }
    if a.numbers != b.numbers {
        notes.push("the numbers that R keeps as names of the rows differ".into())
    }
    if rows == 0 {
        let moved = pairs.len() != a.columns.len()
            || pairs.len() != b.columns.len()
            || !pairs.is_sorted_by_key(|(_, j)| j);
        notes.push(match moved || !notes.is_empty() {
            true => "all other values in the rows are unchanged".into(),
            false => "no value differs, only how R wrote the file".into(),
        })
    }
    notes
}
/// Report what changed between two files, as `super::diff::describe` does. `memory` is for
/// windows of rows. Returns why they cannot be compared if that is so, and then nothing was
/// written.
pub(crate) fn describe<T: Text + Send>(
    sizes: (u64, u64),
    open: &Opens<'_, T>,
    ((threads, _), memory): ((usize, usize), usize),
    report: &mut Report<'_>,
) -> Result<std::result::Result<(), String>> {
    let mut frames = crate::parallel::map(threads, &[false, true], |&new| {
        let size = if new { sizes.1 } else { sizes.0 };
        answer(Frame::read(size, &mut open(new)?))
    })
    .into_iter();
    let mut next = |which| -> Result<std::result::Result<Frame, String>> {
        let frame = frames.next().transpose()?;
        let frame = frame.unwrap_or(Err(super::r_stream::DAMAGED));
        let told = |why| format!("the {which} version is an R file that cannot be read: {why}");
        Ok(frame.map_err(told))
    };
    let (a, b) = match (next("old")?, next("new")?) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(why), _) | (_, Err(why)) => return Ok(Err(why)),
    };
    let names = |frame: &Frame| -> Vec<String> {
        let names = frame.columns.iter().map(|c| rows::spelled(&c.name));
        names.map(|name| crate::visible(&name)).collect()
    };
    let (was, now) = (names(&a), names(&b));
    let renamed = match crate::report::renames(report.opts, &was, &now) {
        Ok(renamed) => renamed,
        Err(why) => return Ok(Err(why)),
    };
    let shared = diff::matched(&was, &now, &renamed);
    let flat = |&&(i, j): &&(usize, usize)| {
        a.columns[i].kind != Kind::Nested && b.columns[j].kind != Kind::Nested
    };
    let compared: Vec<_> = shared.iter().filter(flat).copied().collect();
    let (x, y) = compared.iter().copied().unzip();
    let mut old = Side::new((&a, false), open, &x, threads)?;
    let mut new = Side::new((&b, true), open, &y, threads)?;
    let notes = |rows| notes(&a, &b, &shared, rows);
    new.notes = Some(&notes);
    if let Err(why) = diff::filled(&old, &new) {
        return Ok(Err(why.into()));
    }
    let plan = Plan {
        parts: match report.opts.key.is_empty() {
            true => suspects(&a, &b, &compared),
            false => Vec::new(),
        },
        outside: (false, false),
        numbers: &mut diff::counted,
    };
    let told = diff::compare(&mut old, &mut new, plan, memory, None, report)?;
    Ok(told.map_err(|why| old.why.or(new.why).unwrap_or(why).to_string()))
}
/// Do a job with the rows of one file.
pub(crate) fn single<T: Text + Send>(
    size: u64,
    open: &Opens<'_, T>,
    job: &mut dyn FnMut(&mut dyn diff::Rows) -> Result<()>,
) -> Result<Answer<()>> {
    match answer(Frame::read(size, &mut open(true)?))? {
        Ok(frame) => job(&mut Side::new((&frame, true), open, &BTreeSet::new(), 1)?).map(Ok),
        Err(why) => Ok(Err(why)),
    }
}

#[cfg(test)]
mod tests;
