//! The rows of delimited text as cells of one width for the table walker.
//!
//! A row is a line, or several where a quoted value holds line breaks. Ordinary diffs keep
//! quotes as written. Comparisons by key, under other names or within a tolerance take
//! the value without its quotes. A file in which any row has another number of fields is
//! refused, because nobody could say which column a value belongs to.

mod lines;
mod side;
mod single;
#[cfg(test)]
mod tests;

use lines::Lines;
use side::Side;
pub(crate) use single::{Job, single};

use super::{
    diff::{self, Crew, Plan, Readers},
    layout::Format,
};
use crate::{
    Result,
    report::{Report, names_among},
    rows::{self, Text, fields, group},
};
use std::{borrow::Cow, collections::BTreeSet, ops::Range};

/// Rows between two places that are noted.
const STEP: u64 = 256;
/// A length and a text, or `FAR` and a hash. With a tolerance, a long number
/// follows its hash in full, without the spaces around it.
const CELL: usize = 33;
const FAR: u8 = 255;

pub(crate) type Step<T> = Result<std::result::Result<T, String>>;

fn content(row: &[u8]) -> &[u8] {
    let row = row.strip_suffix(b"\n").unwrap_or(row);
    row.strip_suffix(b"\r").unwrap_or(row)
}
/// The byte after the cells of a verbatim row indexes its line break.
const ENDINGS: [&[u8]; 4] = [b"", b"\n", b"\r\n", b"\r"];
pub(super) fn ending(row: &[u8]) -> &'static [u8] {
    ENDINGS[usize::from(row[row.len() - 1])]
}
/// A value without the quotes around it.
fn unquoted(field: &[u8]) -> Cow<'_, [u8]> {
    match field {
        [b'"', inner @ .., b'"'] if inner.contains(&b'"') => {
            let mut out = Vec::with_capacity(inner.len());
            let mut rest = inner.iter();
            while let Some(&b) = rest.next() {
                out.push(b);
                if b == b'"' && rest.as_slice().first() == Some(&b'"') {
                    rest.next();
                }
            }
            Cow::Owned(out)
        }
        [b'"', inner @ .., b'"'] => Cow::Borrowed(inner),
        _ => Cow::Borrowed(field),
    }
}
fn number(text: &[u8]) -> Option<&[u8]> {
    let text = text.trim_ascii();
    if !matches!(text.first()?, b'0'..=b'9' | b'-' | b'+' | b'.')
        || text.len() > 400
        || text.contains(&0)
    {
        return None;
    }
    // A code such as 007 is another one than 7.
    let digits = text.strip_prefix(b"-").or(text.strip_prefix(b"+"));
    if let [b'0', b'0'..=b'9', ..] = digits.unwrap_or(text) {
        return None;
    }
    Some(text)
}

/// What is known of a file after it was read once.
struct Sheet {
    widths: Vec<usize>,
    size: u64,
    table_id: bool,
    /// Compare the same bytes as the line walker, including the outer quotes.
    verbatim: bool,
    /// Whether the last record has no line break.
    open: bool,
    comma: u8,
    names: Vec<String>,
    /// Whether the first row holds the names.
    named: bool,
    /// How the workbook is written, if this is a sheet of one.
    book: Option<Format>,
    count: u64,
    /// Where every `STEP`th row starts, or a blank line before it, and the number of the
    /// line there.
    places: Vec<(u64, u64)>,
}
/// The first two rows: how they are separated, the names that they show, and the first one.
struct Start {
    comma: u8,
    names: bool,
    first: Vec<Vec<u8>>,
}
impl Start {
    fn read<T: Text>(lines: &mut Lines<T>) -> Step<Self> {
        let table_id = lines.table_id;
        let (first, start) = match lines.header()? {
            Ok(header) => header,
            Err(why) => return Ok(Err(why)),
        };
        // A t1 ID has always taken its names from the first two physical lines.
        let (comma, names) = match table_id {
            true => rows::sniff(start),
            false => rows::sniff_records(start),
        };
        let comma = comma.unwrap_or(b',');
        let row = content(first);
        let row = row.strip_prefix(b"\xef\xbb\xbf").unwrap_or(row);
        Ok(Ok(Self {
            comma,
            names: !names.is_empty(),
            first: fields(row, comma)
                .map(|f| unquoted(f).into_owned())
                .collect(),
        }))
    }
}
impl Sheet {
    fn new<T: Text>(lines: &Lines<T>, start: &Start, named: bool) -> Self {
        let width = start.first.len();
        Self {
            widths: vec![CELL; width],
            size: lines.size,
            table_id: lines.table_id,
            verbatim: false,
            open: false,
            comma: start.comma,
            names: match named {
                true => start
                    .first
                    .iter()
                    .map(|f| rows::show(f, usize::MAX))
                    .collect(),
                false => (1..=width).map(|n| n.to_string()).collect(),
            },
            named,
            book: None,
            count: 0,
            places: Vec::new(),
        }
    }
    fn fields<'a>(&self, row: &'a [u8]) -> rows::Split<'a> {
        let parts = fields(row, self.comma);
        match self.table_id {
            true => parts,
            false => parts.with_width(self.widths.len()),
        }
    }
    /// Count the fields and return the same split for a key lookup.
    /// Only comparisons with a tolerance need room for long decimals.
    #[inline]
    fn measure<'a>(&mut self, row: &'a [u8], tolerance: bool) -> (rows::Split<'a>, usize) {
        if tolerance {
            let parts = self.fields(row);
            let mut count = 0;
            for field in parts.clone() {
                if field.len() >= CELL
                    && let Some(width) = self.widths.get_mut(count)
                    && let Some(text) = number(&unquoted(field))
                {
                    *width = (*width).max(17 + text.len());
                }
                count += 1;
            }
            return (parts, count);
        }
        let parts = fields(row, self.comma);
        if memchr::memchr(b'"', row).is_none() {
            return (parts, 1 + memchr::memchr_iter(self.comma, row).count());
        }
        if self.table_id {
            return (parts.clone(), parts.count());
        }
        parts.counted(self.widths.len())
    }
    /// Only callers that revisit rows need the sparse index.
    fn index<T: Text>(self, lines: &mut Lines<T>, tolerance: bool) -> Step<Self> {
        let mut places = Vec::new();
        let read = self.scan(lines, tolerance, |n, place, _| {
            if n.is_multiple_of(STEP) {
                places.push(place);
            }
            Ok(())
        })?;
        Ok(read.map(|mut sheet| {
            sheet.places = places;
            sheet
        }))
    }
    /// Validate every record. A lookup can use its fields while they
    /// are here, without reading and decompressing the file again.
    fn scan<T: Text>(
        mut self,
        lines: &mut Lines<T>,
        tolerance: bool,
        mut visit: impl FnMut(u64, (u64, u64), rows::Split<'_>) -> Result<()>,
    ) -> Step<Self> {
        let width = self.widths.len();
        let (mut line, mut first) = (1, self.named);
        loop {
            let at = lines.place();
            let row = match lines.next()? {
                Ok(Some(row)) => row,
                Ok(None) => return Ok(Ok(self)),
                Err(why) => return Ok(Err(format!("{why}, from line {} on", group(line)))),
            };
            let from = line;
            line += row.breaks;
            let row = &lines.buffer[row.range];
            self.open = !row.ends_with(b"\n");
            let row = content(row);
            if std::mem::take(&mut first) || row.is_empty() && width > 1 {
                continue;
            }
            let (parts, found) = self.measure(row, tolerance);
            if found != width {
                return Ok(Err(format!(
                    "line {} has {} fields and line 1 has {}",
                    group(from),
                    group(found as u64),
                    group(width as u64)
                )));
            }
            if self.count.is_multiple_of(STEP) {
                crate::watch::check()?;
            }
            visit(self.count, (at, from), parts)?;
            self.count += 1
        }
    }
    fn bytes(&self, rows: &Range<u64>) -> Range<u64> {
        if rows.is_empty() {
            return 0..0;
        }
        let place = |n: u64| self.places.get(n as usize).map_or(self.size, |p| p.0);
        place(rows.start / STEP)..place(rows.end.div_ceil(STEP))
    }
}

/// What is said besides the rows of a sheet of a workbook.
pub(crate) struct Workbook<'a> {
    /// How the old and the new one are written.
    pub formats: (Format, Format),
    pub notes: &'a [String],
    /// Said only if no row differs.
    pub same: &'a str,
}

/// Report what changed between two files of these sizes, as `super::diff::describe` does.
/// Returns why their rows cannot be compared if that is so, and then nothing was written.
pub(crate) fn describe<T: Text + Send>(
    sizes: (u64, u64),
    open: &(dyn Fn(bool) -> Result<T> + Sync),
    room: (usize, &Readers<'_, T>),
    report: &mut Report<'_>,
) -> Step<()> {
    tables(sizes, open, room, None, report)
}
/// The same for two sheets of workbooks, if `book` is given.
pub(crate) fn tables<T: Text + Send>(
    sizes: (u64, u64),
    open: &(dyn Fn(bool) -> Result<T> + Sync),
    (memory, readers): (usize, &Readers<'_, T>),
    book: Option<&Workbook<'_>>,
    report: &mut Report<'_>,
) -> Step<()> {
    let opts = report.opts;
    let size = |new: bool| if new { sizes.1 } else { sizes.0 };
    let mut starts = Vec::new();
    for (new, which) in [(false, "old"), (true, "new")] {
        if size(new) == 0 {
            return Ok(Err(format!("the {which} version is empty")));
        }
        match Start::read(&mut Lines::new(open(new)?, size(new), false))? {
            Ok(start) => starts.push((new, start)),
            Err(why) => return Ok(Err(why)),
        }
    }
    // Two rows of text do not show that the first one holds names. Whoever names a column
    // that stands there says so.
    let renamed = opts.rename.iter().flat_map(|(old, new)| [old, new]);
    let mut wanted: Vec<_> = opts.key.iter().chain(renamed).collect();
    wanted.extend(opts.changed_in.iter().chain(&opts.columns));
    let named = starts
        .iter()
        .any(|(_, start)| start.names || names_among(wanted.iter().copied(), &start.first));
    let sheets = crate::parallel::map(readers.limits.0, &starts, |(new, start)| {
        let mut lines = Lines::new(open(*new)?, size(*new), false);
        Sheet::new(&lines, start, named).index(&mut lines, opts.tolerance.is_some())
    });
    drop(starts);
    let mut read = Vec::new();
    for (sheet, which) in sheets.into_iter().zip(["old", "new"]) {
        match sheet? {
            Ok(mut sheet) => {
                sheet.verbatim = book.is_none() && !opts.pairs();
                sheet.book = book.map(|book| match which {
                    "old" => book.formats.0,
                    _ => book.formats.1,
                });
                read.push(sheet)
            }
            Err(why) => return Ok(Err(format!("in the {which} version, {why}"))),
        }
    }
    let (a, b) = (&read[0], &read[1]);
    let (mut old, mut new) = (Side::new(a, open(false)?), Side::new(b, open(true)?));
    let set = |sheet: &Sheet| sheet.names.iter().cloned().collect::<BTreeSet<_>>();
    if let Some(book) = book {
        new.notes.extend(book.notes.iter().cloned())
    }
    if a.named && set(a) != set(b) {
        new.notes.push(match book {
            Some(_) => "the first row was taken as the column names".into(),
            None => "line 1 was taken as the column names".into(),
        })
    }
    if a.verbatim {
        new.notes.extend(rows::last_line((a.open, b.open)))
    }
    // Only said if no row differs.
    new.notes.push(match book {
        Some(book) => book.same.into(),
        None => "no other value differs, only how the files are written".into(),
    });
    if let Err(why) = diff::filled(&old, &new) {
        return Ok(Err(why.into()));
    }
    let crew = Crew {
        limits: readers.limits,
        cost: &|(x, y)| (readers.cost)(&(a.bytes(x), b.bytes(y))),
        run: &|job| {
            let (x, y) = (readers.open)()?;
            job(&mut Side::new(a, x), &mut Side::new(b, y))
        },
    };
    let plan = Plan {
        parts: vec![(0..a.count, 0..b.count)],
        outside: (false, false),
        numbers: &mut diff::counted,
    };
    let told = diff::compare(&mut old, &mut new, plan, memory, Some(&crew), report)?;
    Ok(told.map_err(String::from))
}
