//! The rows of delimited text as cells of one width for the table walker.
//!
//! A row is a line, or several where a quoted value holds line breaks. Ordinary diffs keep
//! quotes as written. Comparisons by key, under other names or within a tolerance take
//! the value without its quotes. A file in which any row has another number of fields is
//! refused, because nobody could say which column a value belongs to.
use super::{
    diff::{self, Crew, Plan, Readers, Rows, Value},
    layout::{Column, Format, Kind},
};
use crate::{
    Result, bad,
    report::{Report, names_among},
    rows::{self, Text, fields, group},
};
use std::{borrow::Cow, collections::BTreeSet, ops::Range};

/// Rows between two places that are noted.
const STEP: u64 = 256;
/// Bytes that no row is longer than.
const LONGEST: usize = 4 << 20;
/// A length and a text, or `FAR` and a hash. With a tolerance, a long number
/// follows its hash in full, without the spaces around it.
const CELL: usize = 33;
const FAR: u8 = 255;
const NO_TEXT: &str = "the file is not lines of text";

pub(crate) type Step<T> = Result<std::result::Result<T, String>>;

/// Rows of a file, one after another from any place.
struct Lines<T> {
    text: T,
    size: u64,
    table_id: bool,
    /// The bytes that follow `buffer` in the file.
    at: u64,
    buffer: Vec<u8>,
    used: usize,
}
impl<T: Text> Lines<T> {
    fn new(text: T, size: u64, table_id: bool) -> Self {
        Self {
            text,
            size,
            table_id,
            at: 0,
            buffer: Vec::new(),
            used: 0,
        }
    }
    fn place(&self) -> u64 {
        self.at - (self.buffer.len() - self.used) as u64
    }
    fn seek(&mut self, to: u64) {
        self.buffer.clear();
        (self.at, self.used) = (to, 0)
    }
    /// Where the next row is in the buffer, with its line break. None at the end.
    fn next(&mut self) -> Step<Option<Range<usize>>> {
        let mut seen = self.used;
        let mut record = rows::Record::default();
        loop {
            if let Some(n) = record.end(&self.buffer[seen..], self.table_id) {
                let row = self.used..seen + n;
                self.used = row.end;
                return Ok(Ok(Some(row)));
            }
            seen = self.buffer.len();
            if self.at >= self.size {
                let row = self.used..seen;
                self.used = seen;
                return Ok(match row.is_empty() {
                    true => Ok(None),
                    false if record.quoted => Err("a quote is never closed".into()),
                    false => Ok(Some(row)),
                });
            }
            if seen - self.used > LONGEST {
                return Ok(Err(match record.quoted {
                    true => "a quote is not closed within 4 MiB".into(),
                    false => "a line is longer than 4 MiB".into(),
                }));
            }
            self.buffer.drain(..self.used);
            seen -= self.used;
            self.used = 0;
            let part = self.text.after(self.at, self.size)?;
            if part.is_empty() {
                return Err(bad("a file ended too early"));
            }
            self.buffer.extend_from_slice(part);
            self.at += part.len() as u64
        }
    }
}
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
fn cell(value: &[u8], width: usize, into: &mut Vec<u8>) {
    let from = into.len();
    into.resize(from + width, 0);
    let cell = &mut into[from..];
    if value.len() < CELL {
        cell[0] = value.len() as u8;
        cell[1..=value.len()].copy_from_slice(value);
        return;
    }
    cell[0] = FAR;
    cell[1..17].copy_from_slice(&blake3::hash(value).as_bytes()[..16]);
    if let Some(text) = number(value)
        && let Some(space) = cell[17..].get_mut(..text.len())
    {
        space.copy_from_slice(text)
    }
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
        let mut start = Vec::new();
        for _ in 0..2 {
            match lines.next()? {
                Ok(Some(row)) => start.extend_from_slice(&lines.buffer[row]),
                Ok(None) => {}
                Err(why) => return Ok(Err(why)),
            }
        }
        let seen = &lines.buffer[..lines.buffer.len().min(64 << 10)];
        if seen.contains(&0) || start.contains(&0) {
            return Ok(Err(NO_TEXT.into()));
        }
        lines.seek(0);
        // A t1 ID has always taken its names from the first two physical lines.
        let (comma, names) = match lines.table_id {
            true => rows::sniff(&start),
            false => rows::sniff_records(&start),
        };
        let comma = comma.unwrap_or(b',');
        let Ok(Some(row)) = lines.next()? else {
            return Ok(Err(NO_TEXT.into()));
        };
        let row = content(&lines.buffer[row]);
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
    fn new<T: Text>(lines: &Lines<T>, start: Start, named: bool) -> Self {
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
    /// Validate every record. A lookup can use its fields while they
    /// are here, without reading and decompressing the file again.
    fn scan<T: Text>(
        mut self,
        lines: &mut Lines<T>,
        tolerance: bool,
        mut visit: impl FnMut(u64, &[u8]) -> Result<()>,
    ) -> Step<Self> {
        let width = self.widths.len();
        lines.seek(0);
        let (mut line, mut first) = (1, self.named);
        loop {
            let at = lines.place();
            let row = match lines.next()? {
                Ok(Some(row)) => &lines.buffer[row],
                Ok(None) => return Ok(Ok(self)),
                Err(why) => return Ok(Err(format!("{why}, from line {} on", group(line)))),
            };
            let from = line;
            line += memchr::memchr_iter(b'\n', row).count() as u64;
            self.open = !row.ends_with(b"\n");
            let row = content(row);
            if std::mem::take(&mut first) || row.is_empty() && width > 1 {
                continue;
            }
            // For a plain record the vectorized delimiter count is
            // enough. Quoted separators and long decimals need the fields.
            let found = if !tolerance && memchr::memchr(b'"', row).is_none() {
                1 + memchr::memchr_iter(self.comma, row).count()
            } else {
                fields(row, self.comma)
                    .enumerate()
                    .inspect(|&(i, field)| {
                        if tolerance
                            && i < width
                            && field.len() >= CELL
                            && let Some(text) = number(&unquoted(field))
                        {
                            self.widths[i] = self.widths[i].max(17 + text.len());
                        }
                    })
                    .count()
            };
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
                self.places.push((at, from))
            }
            visit(self.count, row)?;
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
/// One version for the walker.
struct Side<'a, T> {
    sheet: &'a Sheet,
    lines: Lines<T>,
    columns: Vec<Column>,
    /// The row that comes next, and its line.
    next: (u64, u64),
    /// The row that was asked for last, its line, and its bytes.
    held: Option<(u64, u64)>,
    row: Vec<u8>,
    /// Where its values are in it.
    fields: Vec<Range<usize>>,
    notes: Vec<String>,
}
impl<'a, T: Text> Side<'a, T> {
    fn new(sheet: &'a Sheet, text: T) -> Self {
        let mut start = 0;
        let columns = sheet.names.iter().zip(&sheet.widths).map(|(name, &width)| {
            let column = Column {
                name: name.clone(),
                start,
                width: width as u32,
                kind: Kind::Decoded,
            };
            start += column.width;
            column
        });
        Self {
            sheet,
            lines: Lines::new(text, sheet.size, sheet.table_id),
            columns: columns.collect(),
            next: (u64::MAX, 0),
            held: None,
            row: Vec::new(),
            fields: Vec::new(),
            notes: Vec::new(),
        }
    }
    /// Stand before a row.
    fn seek(&mut self, row: u64) -> Result<()> {
        let far = row.checked_sub(self.next.0).is_none_or(|n| n > STEP);
        if far {
            let step = row / STEP;
            let place = self.sheet.places.get(step as usize);
            let &(at, line) = place.ok_or_else(|| bad("there is no such row"))?;
            self.lines.seek(at);
            self.next = (step * STEP, line)
        }
        while self.next.0 < row {
            self.take()?;
        }
        Ok(())
    }
    /// The next row and its line.
    fn take(&mut self) -> Result<(Range<usize>, u64)> {
        loop {
            let Ok(Some(row)) = self.lines.next()? else {
                return Err(bad("a row cannot be read again"));
            };
            let bytes = &self.lines.buffer[row.clone()];
            let line = self.next.1;
            self.next.1 += memchr::memchr_iter(b'\n', bytes).count() as u64;
            if self.columns.len() == 1 || !content(bytes).is_empty() {
                self.next.0 += 1;
                return Ok((row, line));
            }
        }
    }
    /// Hold a row, and tell its line.
    fn hold(&mut self, row: u64) -> Result<u64> {
        if let Some((held, line)) = self.held
            && held == row
        {
            return Ok(line);
        }
        self.seek(row)?;
        let (range, line) = self.take()?;
        self.row.clear();
        self.row
            .extend_from_slice(content(&self.lines.buffer[range]));
        let mut start = 0;
        let all = fields(&self.row, self.sheet.comma).map(|field| {
            let place = start..start + field.len();
            start = place.end + 1;
            place
        });
        self.fields = all.collect();
        self.held = Some((row, line));
        Ok(line)
    }
    /// A value as it is in the file, with its quotes. Those of a sheet of a workbook are
    /// not in the workbook, and are left out.
    fn field(&mut self, row: u64, column: usize) -> Result<Cow<'_, [u8]>> {
        self.hold(row)?;
        let place = self.fields.get(column).cloned();
        let field = place.map(|place| &self.row[place]);
        let field = field.ok_or_else(|| bad("a row cannot be read again"))?;
        Ok(match self.sheet.book {
            Some(_) => unquoted(field),
            None => Cow::Borrowed(field),
        })
    }
}
impl<T: Text> Rows for Side<'_, T> {
    fn columns(&self) -> &[Column] {
        &self.columns
    }
    fn width(&self) -> usize {
        self.columns
            .last()
            .map_or(0, |c| (c.start + c.width) as usize)
            + usize::from(self.sheet.verbatim)
    }
    fn line_breaks(&self) -> bool {
        self.sheet.verbatim
    }
    fn count(&self) -> u64 {
        self.sheet.count
    }
    fn coding(&self) -> (Format, bool) {
        match (self.sheet.book, self.sheet.comma) {
            (Some(format), _) => (format, false),
            (None, b'\t') => (Format::Tsv, false),
            (None, _) => (Format::Csv, false),
        }
    }
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        if rows.is_empty() {
            return Ok(true);
        }
        self.seek(rows.start)?;
        for _ in rows {
            let (row, _) = self.take()?;
            let from = into.len();
            let row = &self.lines.buffer[row];
            let body = content(row);
            for (i, field) in fields(body, self.sheet.comma).enumerate() {
                if self.sheet.verbatim {
                    cell(field, CELL, into)
                } else {
                    let width = self
                        .sheet
                        .widths
                        .get(i)
                        .ok_or_else(|| bad("a row cannot be read again"))?;
                    cell(&unquoted(field), *width, into)
                }
            }
            if self.sheet.verbatim {
                let end = &row[body.len()..];
                let index = ENDINGS.iter().position(|&e| e == end);
                into.push(index.ok_or_else(|| bad("a line break cannot be read again"))? as u8)
            }
            if into.len() - from != self.width() {
                return Err(bad("a row cannot be read again"));
            }
        }
        Ok(true)
    }
    fn value(&self, _: usize, cell: &[u8]) -> Vec<u8> {
        cell[..CELL].into()
    }
    fn decimal<'a>(&self, cell: &'a [u8]) -> Option<&'a [u8]> {
        match cell[0] {
            FAR => number(cell[17..].split(|&b| b == 0).next()?),
            n => number(&cell[1..=usize::from(n)]),
        }
    }
    fn show(&mut self, row: u64, column: usize, _: &[u8]) -> Result<String> {
        Ok(rows::show(&self.field(row, column)?, usize::MAX))
    }
    fn exact(&mut self, row: u64, column: usize, _: &[u8]) -> Result<String> {
        Ok(rows::spelled(&self.field(row, column)?))
    }
    fn full(&mut self, row: u64, column: usize, _: &[u8]) -> Result<Value> {
        Ok(Value::Text(self.field(row, column)?.into_owned()))
    }
    /// Without its quotes. A short value is in the cell, and a long one is read again.
    fn written(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(Some(match cell {
            [n, rest @ ..] if *n != FAR && !self.sheet.verbatim => rest[..usize::from(*n)].to_vec(),
            _ => unquoted(&self.field(row, column)?).into_owned(),
        }))
    }
    fn named(&self) -> bool {
        self.sheet.named
    }
    /// Text has no types.
    fn holds(&self, _: usize) -> &'static str {
        ""
    }
    fn offset(&mut self, _: u64) -> Result<Option<u64>> {
        Ok(None)
    }
    fn line(&mut self, row: u64) -> Result<Option<u64>> {
        self.hold(row).map(Some)
    }
    fn notes(&self, rows: u64) -> Option<Vec<String>> {
        let mut notes = self.notes.clone();
        if rows != 0 {
            notes.truncate(notes.len().saturating_sub(1))
        }
        Some(notes)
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
/// Read a workbook sheet or, without a workbook format, the input to a t1 table ID.
pub(crate) enum Job<'a, 'q> {
    Rows(&'a mut dyn FnMut(&mut dyn Rows) -> Result<()>),
    Lookup(&'a mut super::lookup::Query<'q>),
}
pub(crate) fn single<T: Text>(
    (size, format): (u64, Option<Format>),
    open: &dyn Fn() -> Result<T>,
    wanted: &[String],
    job: Job<'_, '_>,
) -> Step<()> {
    let mut lines = Lines::new(open()?, size, format.is_none());
    let start = match Start::read(&mut lines)? {
        Ok(start) => start,
        Err(why) => return Ok(Err(why)),
    };
    let named = start.names || names_among(wanted.iter(), &start.first);
    let mut sheet = Sheet::new(&lines, start, named);
    sheet.book = format;
    match job {
        Job::Rows(visit) => {
            let sheet = match sheet.scan(&mut lines, false, |_, _| Ok(()))? {
                Ok(sheet) => sheet,
                Err(why) => return Ok(Err(why)),
            };
            drop(lines);
            visit(&mut Side::new(&sheet, open()?)).map(Ok)
        }
        Job::Lookup(query) => {
            let comma = sheet.comma;
            let (mut key, selected) = query.resolve(&sheet.names)?;
            let read = sheet.scan(&mut lines, false, |at, row| {
                let mut parts = fields(row, comma);
                let mut next = 0;
                for field in &key.fields {
                    let value = parts
                        .nth(field.column - next)
                        .ok_or_else(|| bad("a cell cannot be read"))?;
                    if unquoted(value) != field.text {
                        return Ok(());
                    }
                    next = field.column + 1;
                }
                key.found(at)?;
                let all: Vec<_> = fields(row, comma).collect();
                let values = selected
                    .iter()
                    .map(|(name, &n)| (name.clone(), Value::Text(unquoted(all[n]).into_owned())));
                query.found = Some(values.collect());
                Ok(())
            })?;
            Ok(read.map(|_| ()))
        }
    }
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
            Ok(start) => starts.push(start),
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
        .any(|start| start.names || names_among(wanted.iter().copied(), &start.first));
    let jobs: Vec<_> = [false, true].into_iter().zip(starts).collect();
    let jobs: Vec<_> = jobs
        .into_iter()
        .map(|(new, start)| (new, std::sync::Mutex::new(Some(start))))
        .collect();
    let sheets = crate::parallel::map(readers.limits.0, &jobs, |(new, start)| {
        let start = start.lock().unwrap().take();
        let start = start.ok_or_else(|| bad("a file is read twice"))?;
        let mut lines = Lines::new(open(*new)?, size(*new), false);
        Sheet::new(&lines, start, named).scan(&mut lines, opts.tolerance.is_some(), |_, _| Ok(()))
    });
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
