//! `show`: the columns and some rows of one file, from the disk or from history.

mod lines;
mod read;
#[cfg(test)]
mod tests;

use crate::{
    DiffOptions, Error, Limits, Repo, Result,
    diff::Source,
    format::Id,
    found::{Items, ShowItem, Sink, Written, give},
    json,
    pack::Store,
    rows::{self, Text},
    scan,
    table::{
        diff::{Rows, Sheet, ident, not_readable},
        lookup::Query,
        show::{self, Left, Look, Table},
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
            rows: rows.total(),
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
}
