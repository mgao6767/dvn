//! `show`: the columns and some rows of one file, from the disk or from history.
use crate::{
    DiffOptions, Error, Limits, Repo, Result, bad,
    diff::{Known, Source, known},
    format::Id,
    found::{FileInfo, Items, ShowItem, Sink, Written, give},
    json,
    list::Entry,
    pack::Store,
    paint::BOLD,
    report::{self, named, unknown},
    rows::{self, Form, Text, group},
    scan,
    table::{
        csv,
        diff::{Rows, Sheet, ident, not_readable},
        excel::{self, Opened},
        lookup::Query,
        packed::{self, Laid},
        parquet, r_table,
        show::{self, Column, Left, Look, Mark, Table},
    },
};
use std::{
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    ops::ControlFlow,
    path::Path,
    sync::Arc,
};

/// What to show of a file.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ShowOptions {
    /// The first and last row, counted from 1. In text these are the lines where rows start.
    pub rows: Option<(u64, u64)>,
    /// How many rows to show. If not given, all of them in JSON and in a range that has an
    /// end, and 20 otherwise.
    pub limit: Option<u64>,
    /// Show only these columns.
    pub columns: Vec<String>,
    /// The sheet of an Excel workbook to show. If not given, the first one that is not
    /// hidden.
    pub sheet: Option<String>,
    /// Show a line for each column, and shorten nothing.
    pub full: bool,
    /// Show no rows but the ID of the table: of its column names and all its values,
    /// whatever their order and whatever the format of the file.
    pub table_id: bool,
    /// One object of JSON to a line, for programs.
    pub json: bool,
    /// Characters that a line of the table may take.
    pub width: usize,
    /// Whether to use the codes for colours that terminals know.
    pub color: bool,
}
impl Default for ShowOptions {
    fn default() -> Self {
        Self {
            rows: None,
            limit: None,
            columns: Vec::new(),
            sheet: None,
            full: false,
            table_id: false,
            json: false,
            width: DiffOptions::default().width,
            color: false,
        }
    }
}
/// Rows on a page, if nothing else is asked for.
const PAGE: u64 = 20;
/// Columns that are named for a person.
const NAMED: usize = 100;
/// The lines of a file are counted if it has no more bytes than this.
const COUNTED: u64 = 1 << 30;
impl ShowOptions {
    /// The same for a program that gets the rows one by one.
    fn items(&self) -> Self {
        Self {
            json: true,
            full: false,
            ..self.clone()
        }
    }
    fn check(&self) -> Result<()> {
        let part = self.rows.is_some() || self.limit.is_some() || !self.columns.is_empty();
        if self.table_id && part {
            return Err(Error::invalid(
                "the ID of a table is of all its rows and columns, so it goes with no choice of them",
            ));
        }
        match self.rows {
            Some((from, to)) if from == 0 || to < from => Err(Error::invalid(
                "rows are counted from 1, and a range starts with the smaller number",
            )),
            _ => Ok(()),
        }
    }
    /// The first and the last row to show of a file that shows them from `first` on.
    fn range(&self, first: u64) -> (u64, u64) {
        if self.table_id {
            return (first, u64::MAX);
        }
        let (from, to) = self.rows.unwrap_or((first, u64::MAX));
        (
            from,
            to.min(from.saturating_add(self.most()).saturating_sub(1)),
        )
    }
    fn most(&self) -> u64 {
        match self.limit {
            Some(limit) => limit,
            None if self.json || self.rows.is_some_and(|(_, to)| to != u64::MAX) => u64::MAX,
            None => PAGE,
        }
    }
    fn look(&self) -> Look {
        Look {
            width: self.width,
            color: self.color,
        }
    }
}

/// A file on the disk, read a block at a time.
struct Disk {
    file: File,
    size: u64,
    /// The number of the block that is held.
    held: Option<u64>,
    bytes: Vec<u8>,
}
/// Bytes of a block.
const BLOCK: u64 = 256 << 10;
impl Disk {
    fn load(&mut self, block: u64) -> Result<()> {
        if self.held != Some(block) {
            self.held = None;
            let start = block * BLOCK;
            self.bytes
                .resize(self.size.saturating_sub(start).min(BLOCK) as usize, 0);
            self.file.seek(SeekFrom::Start(start))?;
            self.file.read_exact(&mut self.bytes)?;
            crate::watch::read(self.bytes.len())?;
            self.held = Some(block)
        }
        Ok(())
    }
}
impl Text for Disk {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        let block = at / BLOCK;
        self.load(block)?;
        let start = block * BLOCK;
        let stop = (end.min(self.size).max(at) - start).min(self.bytes.len() as u64);
        Ok(self
            .bytes
            .get((at - start) as usize..stop as usize)
            .unwrap_or(&[]))
    }
    fn before(&mut self, at: u64, begin: u64) -> Result<&[u8]> {
        let block = (at - 1) / BLOCK;
        self.load(block)?;
        let start = block * BLOCK;
        Ok(&self.bytes[(begin.max(start) - start) as usize..(at - start) as usize])
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        let mut name = [0; 32];
        name[..8].copy_from_slice(&(at / BLOCK).to_le_bytes());
        (name, at % BLOCK, BLOCK - at % BLOCK)
    }
}

/// Show a file on the disk. No repository is needed.
pub fn show_file(path: &Path, limits: Limits, opts: &ShowOptions, out: impl Write) -> Result<()> {
    show_disk(path, limits, opts, &mut Written(out))
}
/// The same as data: what the file is, and then one row after another. The options for how
/// it is written are left aside, and without a limit all rows come. Break ends the work
/// with an error of the kind `Cancelled`.
pub fn show_file_items(
    path: &Path,
    limits: Limits,
    opts: &ShowOptions,
    each: impl FnMut(ShowItem) -> ControlFlow<()>,
) -> Result<()> {
    show_disk(path, limits, &opts.items(), &mut Items(each))
}
fn show_disk(
    path: &Path,
    limits: Limits,
    opts: &ShowOptions,
    out: &mut dyn Sink<ShowItem>,
) -> Result<()> {
    opts.check()?;
    let limits = limits.check()?;
    limits.apply(false);
    let name = path.display().to_string();
    let named = |e: Error| e.told(|m| format!("{name}: {m}")).about(name.clone());
    let full = fs::canonicalize(path).map_err(|e| named(e.into()))?;
    if !full.is_file() {
        return Err(named(Error::invalid("this is no file").named("not-a-file")));
    }
    let first = File::open(&full).map_err(|e| named(e.into()))?;
    let before = scan::Stamp::from_file(&first)?;
    let size = first.metadata()?.len();
    let open = |_| {
        Ok(Disk {
            file: File::open(&full)?,
            size,
            held: None,
            bytes: Vec::new(),
        })
    };
    let shown = Page {
        name: &name,
        size,
        opts,
        workers: limits.reading().both().0,
    }
    .read(&open, limits.reading().both(), Reading::Show(out));
    // What was read then may be parts of two versions.
    if scan::Stamp::from_file(&File::open(&full).map_err(|e| named(e.into()))?)? != before {
        return Err(scan::changed(&name));
    }
    shown
}
/// The ID of the table that a page gives, and nothing if it says that there is none.
fn table_of(print: impl FnOnce(&mut dyn Sink<ShowItem>) -> Result<()>) -> Result<Option<String>> {
    let mut found = None;
    let printed = print(&mut Items(|item| {
        if let ShowItem::TableId(id) = item {
            found = Some(id)
        }
        ControlFlow::Continue(())
    }));
    match printed {
        Ok(()) => Ok(found),
        Err(e) if e.name == "no-table-id" => Ok(None),
        Err(e) => Err(e),
    }
}
fn for_table() -> ShowOptions {
    ShowOptions {
        table_id: true,
        ..ShowOptions::default()
    }
    .items()
}
/// The ID of the table in a file on the disk. None if it holds none that dvn reads.
pub(crate) fn table_of_file(path: &Path, limits: Limits) -> Result<Option<String>> {
    table_of(|out| show_disk(path, limits, &for_table(), out))
}
impl Repo {
    /// The ID of the table in a content that a commit holds.
    pub(crate) fn table_of(&self, id: Id) -> Result<Option<String>> {
        let name = crate::format::hex(&id);
        table_of(|out| {
            self.stored_page(id, &self.store()?, &name, &for_table(), Reading::Show(out))
        })
    }
    pub(crate) fn read_table(
        &self,
        id: Id,
        store: &Store,
        opts: &ShowOptions,
        query: &mut Query<'_>,
    ) -> Result<()> {
        self.stored_page(id, store, query.path, opts, Reading::Table(query))
    }
    fn stored_page(
        &self,
        id: Id,
        store: &Store,
        name: &str,
        opts: &ShowOptions,
        read: Reading<'_, '_>,
    ) -> Result<()> {
        let manifest = self.manifest(id)?;
        let (recent, limits) = store.shared(self.shares().both());
        let source = Source::new(&manifest, store, None, Arc::new(recent));
        Page {
            name,
            size: manifest.size,
            opts,
            workers: limits.0,
        }
        .read(&|_| Ok(source.side()?.pair()), limits, read)
    }
    /// Show a file as it was in a commit.
    pub fn show(&self, rev: &str, path: &str, opts: &ShowOptions, out: impl Write) -> Result<()> {
        self.page(rev, path, opts, &mut Written(out))
    }
    /// The same as data, as from [`show_file_items`].
    pub fn show_items(
        &self,
        rev: &str,
        path: &str,
        opts: &ShowOptions,
        each: impl FnMut(ShowItem) -> ControlFlow<()>,
    ) -> Result<()> {
        self.page(rev, path, &opts.items(), &mut Items(each))
    }
    fn page(
        &self,
        rev: &str,
        path: &str,
        opts: &ShowOptions,
        out: &mut dyn Sink<ShowItem>,
    ) -> Result<()> {
        opts.check()?;
        self.stored_page(
            self.file_in(rev, path)?,
            &self.store()?,
            &format!("{rev}:{path}"),
            opts,
            Reading::Show(out),
        )
    }
}

/// What is known about the file before its rows.
/// SAS leaves a row that was deleted where it is and marks it. dvn does not tell such
/// rows from the others.
const MARKED: &str = "some rows may be marked as deleted, and are shown as well";
struct Facts {
    format: Option<&'static str>,
    /// What its rows are called.
    unit: &'static str,
    /// How many there are, unless counting them takes long.
    rows: Option<u64>,
    /// The columns with their types, if the format has types.
    /// Those of text without names have only numbers.
    columns: Vec<(Option<String>, Option<&'static str>)>,
    note: Option<String>,
    /// Whether the file says before its rows are read that some are marked as deleted.
    marked: bool,
}
struct Page<'a> {
    name: &'a str,
    size: u64,
    opts: &'a ShowOptions,
    /// Threads for what is worked out of all rows.
    workers: usize,
}
type Opens<'a, T> = dyn Fn(bool) -> Result<T> + Sync + 'a;
enum Reading<'a, 'q> {
    Show(&'a mut dyn Sink<ShowItem>),
    Table(&'a mut Query<'q>),
}
impl Page<'_> {
    fn read<T: Text + Send>(
        &self,
        open: &Opens<'_, T>,
        limits: (usize, usize),
        mut read: Reading<'_, '_>,
    ) -> Result<()> {
        let table = matches!(read, Reading::Table(_)) || self.opts.table_id;
        let mut text = open(true)?;
        let head = match self.size {
            0 => Vec::new(),
            size => text.after(0, size)?.to_vec(),
        };
        let mut why = None;
        let workbook = match excel::old(&head) {
            true => "xls",
            false => "xlsx",
        };
        let book = match excel::zipped(&head) || excel::old(&head) {
            true => {
                let file = (self.size, open(true)?);
                let room = excel::room(limits.1);
                excel::read(file, self.opts.sheet.as_deref(), false, room)?
            }
            false => Opened::Not,
        };
        match book {
            Opened::Book(book) => match self.workbook(&book, &mut read)? {
                Some(reason) => why = Some((workbook, reason)),
                None => return Ok(()),
            },
            Opened::Refused(reason) => why = Some((workbook, reason)),
            Opened::Not if self.opts.sheet.is_some() => return Err(crate::diff::no_workbook()),
            Opened::Not => {}
        }
        let mut sheet = |rows: &mut dyn Rows, note| match &mut read {
            Reading::Show(out) => self.sheet(rows, note, *out),
            Reading::Table(query) => query.find(rows),
        };
        match known(&head).filter(|_| why.is_none()) {
            Some(Known::Parquet) => {
                let mut job = |rows: &mut dyn Rows| sheet(rows, None);
                match parquet::single(self.size, open, limits, &mut job)? {
                    Ok(()) => return Ok(()),
                    Err(reason) => why = Some(("parquet", reason)),
                }
            }
            Some(Known::Array(format)) => {
                match crate::table::array::open(format, self.size, open(true)?, limits.1)? {
                    Ok(mut array) => {
                        let note = array.note();
                        return sheet(&mut array, Some(note));
                    }
                    Err(reason) => why = Some((format.name(), reason)),
                }
            }
            Some(Known::Feather) => {
                let mut job = |rows: &mut dyn Rows| sheet(rows, None);
                match crate::table::feather::single(self.size, open, limits.1, &mut job)? {
                    Ok(()) => return Ok(()),
                    Err(reason) => why = Some(("feather", reason)),
                }
            }
            Some(Known::Spss) => {
                let mut job = |rows: &mut dyn Rows| sheet(rows, None);
                match crate::table::spss::single(self.size, open, &mut job)? {
                    Ok(()) => return Ok(()),
                    Err(reason) => why = Some(("spss", reason)),
                }
            }
            Some(Known::Rds) => {
                let mut job = |rows: &mut dyn Rows| sheet(rows, None);
                match r_table::single(self.size, open, &mut job)? {
                    Ok(()) => return Ok(()),
                    Err(reason) => why = Some(("rds", reason)),
                }
            }
            Some(format) => {
                let mut failed = None;
                let laid = Laid::open(self.size, |into, at| {
                    let read = fill(&mut text, into, at, self.size);
                    read.map_err(|e| {
                        failed = Some(e);
                        bad("the table cannot be read")
                    })
                });
                if let Some(e) = failed {
                    return Err(e);
                }
                let format = match format {
                    Known::Sas => "sas",
                    Known::Xpt => "xpt",
                    _ => "stata",
                };
                match laid {
                    Err(reason) => why = Some((format, reason)),
                    Ok(laid) => {
                        let (_, last) = self.opts.range(1);
                        let mut other = open(true)?;
                        match packed::single(&laid, &mut text, &mut other, last)? {
                            Ok(mut rows) => return sheet(&mut *rows, None),
                            Err(reason) => why = Some((format, reason)),
                        }
                    }
                }
            }
            // A table ID and a row history both need the whole table.
            None if why.is_none() && table => {
                match self.delimited((self.size, None), &|| open(false), None, &mut read)? {
                    Ok(()) => return Ok(()),
                    Err(_) => why = Some(("text", "the text is no table of delimited values")),
                }
            }
            None => {}
        }
        let Reading::Show(out) = read else {
            let why = why.map_or("no table that dvn can read", |(_, why)| why);
            return Err(Error::invalid(format!("{}: {why}", self.name)).named("not-a-table"));
        };
        if why.is_none() && !head[..head.len().min(64 << 10)].contains(&0) {
            return self.lines(&mut text, &mut open(false)?, out);
        }
        if self.opts.table_id {
            let name = self.name;
            let why = why.map_or("this is no table that dvn can read", |(_, why)| why);
            return Err(Error::invalid(format!("{name} has no table ID: {why}"))
                .named("no-table-id")
                .about(name.to_string()));
        }
        let facts = Facts {
            format: why.map(|(format, _)| format),
            unit: "row",
            rows: None,
            columns: Vec::new(),
            note: Some(match why {
                Some((_, why)) => format!("rows cannot be shown: {why}"),
                None => {
                    "rows cannot be shown: this is no table that dvn can read, and no text".into()
                }
            }),
            marked: false,
        };
        self.start(&facts, &[], out)?;
        self.finish(&facts, None, Left::default(), None, out)
    }
    /// The columns that were asked for.
    fn choose(&self, columns: &[(Option<String>, Option<&str>)]) -> Result<Vec<usize>> {
        let wanted = &self.opts.columns;
        if wanted.is_empty() {
            return Ok((0..columns.len()).collect());
        }
        let names = columns.iter().map(|(name, _)| name.clone());
        let all: Vec<_> = names.map(Option::unwrap_or_default).collect();
        let mut chosen = Vec::new();
        for name in wanted {
            match named(name, &all) {
                found if found.is_empty() => return Err(unknown(name, self.name, &all)),
                found => chosen.extend(found),
            }
        }
        chosen.sort_unstable();
        chosen.dedup();
        Ok(chosen)
    }
    fn start(&self, facts: &Facts, chosen: &[usize], out: &mut dyn Sink<ShowItem>) -> Result<()> {
        let columns = chosen.iter().map(|&c| (c, &facts.columns[c]));
        if self.opts.json {
            // A line that is no row of a table is one value, as it is for `diff`.
            let lines = facts.unit == "line";
            let columns = match lines && facts.columns.is_empty() {
                true => vec![(None, None)],
                false => columns.map(|(_, column)| column.clone()).collect(),
            };
            let file = FileInfo {
                path: self.name.to_string(),
                format: facts.format,
                bytes: self.size,
                rows: facts.rows,
                lines,
                columns,
                notes: (facts.note.iter().cloned())
                    .chain(facts.marked.then(|| MARKED.to_string()))
                    .collect(),
            };
            if let Some(each) = out.each() {
                return give(each, ShowItem::File(file));
            }
            return Ok(writeln!(out, "{}", file.json())?);
        }
        let look = self.opts.look();
        let mut parts = Vec::new();
        if let Some(rows) = facts.rows {
            let s = if rows == 1 { "" } else { "s" };
            parts.push(format!("{} {}{s}", group(rows), facts.unit))
        }
        let count = facts.columns.len() as u64;
        if count != 0 {
            let s = if count == 1 { "" } else { "s" };
            parts.push(format!("{} column{s}", group(count)))
        }
        parts.push(format!("{} bytes", group(self.size)));
        let title = format!(
            "{}  {}  {}",
            rows::show(self.name.as_bytes(), usize::MAX),
            facts.format.unwrap_or("unknown format"),
            parts.join(", ")
        );
        writeln!(out, "{}", look.paint(BOLD, &title))?;
        if !chosen.is_empty() {
            let most = if self.opts.full { usize::MAX } else { NAMED };
            let columns = columns.take(most).map(|(n, (name, kind))| {
                let name = name.clone().unwrap_or_else(|| (n + 1).to_string());
                match kind {
                    Some(kind) => format!("{name} ({kind})"),
                    None => name,
                }
            });
            let mut text = columns.collect::<Vec<_>>().join(", ");
            if chosen.len() > most {
                let more = group((chosen.len() - most) as u64);
                text.push_str(&format!(" and {more} more: --full"))
            }
            look.note(out, &format!("columns: {text}"))?
        }
        if let Some(note) = &facts.note {
            look.note(out, note)?
        }
        Ok(())
    }
    /// Say which rows were shown, from the first to the last number, and how to go on.
    fn finish(
        &self,
        facts: &Facts,
        shown: Option<(u64, u64, u64)>,
        left: Left,
        first: Option<u64>,
        out: &mut dyn Sink<ShowItem>,
    ) -> Result<()> {
        let count = shown.map_or(0, |(_, _, count)| count);
        let whole = match (shown, facts.rows) {
            (Some((a, b, _)), Some(rows)) => Some(a) <= first && b >= rows,
            (None, Some(rows)) => first.is_some_and(|first| rows < first),
            _ => false,
        };
        if self.opts.json {
            let mut end = json::end();
            end.number("shown", count).flag("complete", whole);
            return Ok(writeln!(out, "{}", end.line())?);
        }
        let look = self.opts.look();
        let unit = facts.unit;
        let of = facts
            .rows
            .map_or(String::new(), |n| format!(" of {}", group(n)));
        match shown {
            _ if whole || first.is_none() => {}
            Some((a, b, _)) => {
                let more = facts.rows.is_none_or(|rows| b < rows);
                let to = b.saturating_add(count);
                let to = facts.rows.map_or(to, |rows| to.min(rows));
                let next = match more {
                    true => format!(". Next: --rows {}", report::range(b + 1, to)),
                    false => String::new(),
                };
                look.note(out, &format!("{}{of}{next}", report::span(unit, a, b)))?
            }
            None => look.note(out, &format!("no {unit}s shown{of}"))?,
        }
        let mut parts = Vec::new();
        if left.values != 0 {
            let s = if left.values == 1 { "" } else { "s" };
            parts.push(format!("{} value{s} shortened", group(left.values)))
        }
        if left.columns.0 != 0 {
            let s = if left.columns.0 == 1 { "" } else { "s" };
            parts.push(format!(
                "{} column{s} left out",
                group(left.columns.0 as u64)
            ))
        }
        if !parts.is_empty() {
            look.note(out, &format!("{}: --full", parts.join(", ")))?
        }
        Ok(())
    }
    /// Print the rows in the form that was asked for.
    fn table(
        &self,
        table: &mut impl Table,
        unit: &'static str,
        mut out: &mut dyn Sink<ShowItem>,
    ) -> Result<Left> {
        if let Some(each) = out.each() {
            return show::each_row(table, each).map(|()| Left::default());
        }
        match (self.opts.json, self.opts.full) {
            (true, _) => show::print_json(table, unit, &mut out)?,
            (_, true) => show::print_full(table, unit, &self.opts.look(), &mut out)?,
            _ => return show::print(table, unit, &self.opts.look(), out),
        }
        Ok(Left::default())
    }
    fn delimited<T: Text>(
        &self,
        size: (u64, Option<crate::table::layout::Format>),
        open: &dyn Fn() -> Result<T>,
        note: Option<String>,
        read: &mut Reading<'_, '_>,
    ) -> csv::Step<()> {
        let wanted = &self.opts.columns;
        match read {
            Reading::Table(query) => csv::single(size, open, wanted, csv::Job::Lookup(query)),
            Reading::Show(out) => csv::single(
                size,
                open,
                wanted,
                csv::Job::Rows(&mut |rows| self.sheet(rows, note.clone(), *out)),
            ),
        }
    }
    /// Show a sheet of a workbook. Returns why if it cannot be shown.
    fn workbook(
        &self,
        book: &excel::Book,
        read: &mut Reading<'_, '_>,
    ) -> Result<Option<&'static str>> {
        const MOST: usize = 10;
        let note = (book.sheets.len() > 1).then(|| {
            let names = book.sheets.iter().enumerate().take(MOST);
            let mut names: Vec<_> = names
                .map(|(n, name)| {
                    let name = rows::show(name.as_bytes(), usize::MAX);
                    match n == book.chosen {
                        true => format!("{name} (shown)"),
                        false => name,
                    }
                })
                .collect();
            if book.sheets.len() > MOST {
                names.push(format!("and {} more", book.sheets.len() - MOST))
            }
            format!("sheets: {}; for another: --sheet NAME", names.join(", "))
        });
        let held = excel::Held(&book.text);
        let size = (book.text.len() as u64, book.format);
        let size = (size.0, Some(size.1));
        let shown = self.delimited(size, &|| Ok(held), note, read)?;
        Ok(shown.err().map(|_| "the sheet cannot be read"))
    }
    fn sheet(
        &self,
        rows: &mut dyn Rows,
        note: Option<String>,
        out: &mut dyn Sink<ShowItem>,
    ) -> Result<()> {
        let named = rows.named();
        let columns = rows.columns().iter().enumerate();
        let columns: Vec<_> = columns
            .map(|(n, c)| {
                (
                    named.then(|| rows::show(c.name.as_bytes(), usize::MAX)),
                    Some(rows.holds(n)).filter(|kind| !kind.is_empty()),
                )
            })
            .collect();
        let facts = Facts {
            format: Some(rows.coding().0.name()),
            unit: "row",
            rows: Some(rows.count()),
            columns,
            note,
            marked: rows.marked(),
        };
        let chosen = self.choose(&facts.columns)?;
        let (from, to) = self.opts.range(1);
        let to = to.min(rows.count());
        if self.opts.table_id {
            if !rows.complete() {
                return Err(Error::invalid(format!(
                    "{} has no table ID because some datasets were skipped",
                    self.name
                ))
                .named("no-table-id")
                .about(self.name.to_string()));
            }
            let id = ident::of(rows, self.workers)?.map_err(|why| {
                let name = self.name;
                Error::invalid(format!("{name} has no table ID: {why}"))
                    .named("no-table-id")
                    .about(name.to_string())
            })?;
            self.start(&facts, &chosen, out)?;
            if let Some(each) = out.each() {
                return give(each, ShowItem::TableId(id));
            }
            if self.opts.json {
                let mut line = json::Object::new("table_id");
                line.text("id", &id);
                writeln!(out, "{}", line.line())?;
                // No row is shown, and none is left out of the ID.
                let mut end = json::end();
                end.number("shown", 0).flag("complete", true);
                return Ok(writeln!(out, "{}", end.line())?);
            }
            return self.opts.look().note(out, &format!("table ID: {id}"));
        }
        rows.project(&chosen);
        self.start(&facts, &chosen, out)?;
        let mut left = Left::default();
        let mut shown = None;
        let mut at = from;
        while at <= to {
            // A table for a person is laid out as a whole, so it has an end.
            let end = match self.opts.json || self.opts.full {
                true => to,
                false => to.min(at + (1 << 16) - 1),
            };
            let mut sheet = Sheet::new(rows, &chosen, at - 1..end);
            let some = self.table(&mut sheet, "row", out)?;
            left.values += some.values;
            left.columns = left.columns.max(some.columns);
            shown = Some((from, end, end - from + 1));
            at = end + 1
        }
        if rows.marked() && !self.opts.json {
            self.opts.look().note(out, MARKED)?
        }
        // A program reads of such rows in the first line. If only a page told of them,
        // that line is written, and the answer does not count as complete.
        let told = rows.complete() && (facts.marked || !rows.marked() || !self.opts.json);
        if !self.opts.json {
            let look = self.opts.look();
            let unread = rows.unread().into_iter().collect();
            not_readable(unread, &mut |note| look.note(out, note))?
        }
        self.finish(&facts, shown, left, told.then_some(1), out)
    }
    /// A file of lines.
    fn lines<T: Text>(
        &self,
        text: &mut T,
        other: &mut T,
        out: &mut dyn Sink<ShowItem>,
    ) -> Result<()> {
        let size = self.size;
        let most = size.min(rows::FRAME.most as u64);
        let (head, lines) = record(text, 0, most, true)?;
        let (end, _) = record(text, head, most, true)?;
        let mut start = vec![0; end as usize];
        fill(text, &mut start, 0, size)?;
        let form = Form::read(
            &start,
            &start,
            &self.opts.columns.iter().collect::<Vec<_>>(),
        );
        let all = form.columns();
        let quoted = !all.is_empty();
        let first = if form.has_names() { 1 + lines } else { 1 };
        let (from, to) = self.opts.rows.unwrap_or((first, u64::MAX));
        let limit = self.opts.most();
        let count = match size {
            0 => Some(0),
            _ if size <= COUNTED => Some(count(text, size)?),
            _ => None,
        };
        let name = |c| form.name(c).map(|name| rows::show(name, usize::MAX));
        let columns = all.iter().map(|c| (name(c), None));
        let facts = Facts {
            format: Some(form.format()),
            unit: "line",
            rows: count,
            columns: columns.collect(),
            note: None,
            marked: false,
        };
        let chosen = self.choose(&facts.columns)?;
        self.start(&facts, &chosen, out)?;
        let columns: Vec<Column> = chosen.iter().map(|&c| all[c]).collect();
        let mut left = Left::default();
        let mut shown = None;
        let mut total = 0;
        // The line that comes next, and where it starts.
        let (mut line, mut at) = (1, 0);
        while at < size && line <= to && total < limit {
            let mut entries = Vec::new();
            let mut numbers = Vec::new();
            let mut bytes = 0;
            while at < size
                && line <= to
                && total < limit
                && entries.len() < 1 << 16
                && bytes < 16 << 20
            {
                let begin = at;
                let (end, lines) = record(text, at, size, quoted)?;
                at = end;
                if line >= from {
                    total += 1;
                    bytes += at - begin;
                    entries.push(Entry {
                        n: line,
                        mark: Mark::Added,
                        old: 0..0,
                        new: begin..at,
                        net: 0,
                    });
                    numbers.push(line - 1)
                }
                line += lines
            }
            if entries.is_empty() {
                continue;
            }
            let start = shown.map_or(entries[0].n, |(start, _, _)| start);
            shown = Some((start, line - 1, total));
            let mut table = rows::page((other, text), &form, &columns, (&entries, &numbers));
            let some = self.table(&mut table, "line", out)?;
            left.values += some.values;
            left.columns = left.columns.max(some.columns)
        }
        self.finish(&facts, shown, left, Some(first), out)
    }
}
/// Where a record ends and how many lines it takes. A broken quote must not swallow
/// the rest of the file. In that case show the first line by itself.
fn record<T: Text>(text: &mut T, from: u64, size: u64, quoted: bool) -> Result<(u64, u64)> {
    let mut row = rows::Record::default();
    let mut at = from;
    let stop = size.min(from.saturating_add(rows::FRAME.most as u64));
    while quoted && at < stop {
        let part = text.after(at, stop)?;
        if let Some(n) = row.end(part, false) {
            return Ok((at + n as u64, row.breaks + 1));
        }
        at += part.len() as u64
    }
    if at == size && !row.quoted {
        return Ok((size, row.breaks + 1));
    }
    at = from;
    while at < size {
        let part = text.after(at, size)?;
        if let Some(n) = memchr::memchr(b'\n', part) {
            return Ok((at + n as u64 + 1, 1));
        }
        at += part.len() as u64;
    }
    Ok((size, 1))
}
/// Lines of a file. The last one need not end.
fn count<T: Text>(text: &mut T, size: u64) -> Result<u64> {
    let (mut at, mut lines, mut open) = (0, 0, false);
    while at < size {
        let part = text.after(at, size)?;
        lines += part.iter().filter(|&&b| b == b'\n').count() as u64;
        open = part.last() != Some(&b'\n');
        at += part.len() as u64
    }
    Ok(lines + u64::from(open))
}
fn fill<T: Text>(text: &mut T, into: &mut [u8], at: u64, size: u64) -> Result<()> {
    let mut filled = 0;
    while filled < into.len() {
        let part = text.after(at + filled as u64, size)?;
        if part.is_empty() {
            return Err(bad("read outside a file"));
        }
        let n = part.len().min(into.len() - filled);
        into[filled..filled + n].copy_from_slice(&part[..n]);
        filled += n
    }
    Ok(())
}
