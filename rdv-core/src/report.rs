//! What `diff` says about one file: a line that names it with all counts, then the rows
//! that were asked for, then what was left out and how to see it.
use crate::{
    DiffOptions, Error, FileState, Result,
    diff::Change,
    format::{Id, hex},
    found::{ColumnDiff, DiffItem, FileDiff, RowCounts, RowDiff, Sink, give},
    json::Object,
    list::Kept,
    rows::group,
    table::show::{self, BOLD, Column, GREEN, Left, Look, RED, Table},
};

/// Two versions of a file, or two files.
pub(crate) struct Head {
    pub kind: &'static str,
    /// What to call them. A file with versions has one name, the second.
    pub names: (Option<String>, String),
    pub ids: (Option<Id>, Option<Id>),
    pub sizes: (u64, u64),
    /// Which side is not held here: `old`, `new` or `both`.
    pub not_held: Option<&'static str>,
}
impl Head {
    fn bytes(&self) -> String {
        let (old, new) = self.sizes;
        match self.kind {
            "added" => format!("{} bytes", group(new)),
            "removed" => format!("{} bytes", group(old)),
            _ => format!("{} -> {} bytes", group(old), group(new)),
        }
    }
}
/// What a column is, for a program.
#[derive(Default)]
pub(crate) struct About {
    /// None if the file does not name its columns.
    pub name: Option<String>,
    /// Its type in the old and in the new version, if the format has types.
    pub types: (Option<&'static str>, Option<&'static str>),
    /// Rows in which it changed, if both versions have it and it was compared.
    pub changed: Option<u64>,
}
pub(crate) struct Counts {
    pub added: u64,
    pub removed: u64,
    pub changed: u64,
}
/// What is known before the first row is shown.
#[derive(Default)]
pub(crate) struct Summary {
    /// The format of both versions, or of the new one.
    pub format: &'static str,
    /// How the versions were compared: `rows`, `columns`, `bytes` or `none`.
    pub compared: &'static str,
    /// The line that names the file, after its name.
    pub told: String,
    pub counts: Option<Counts>,
    /// Rows of both versions, if they are known.
    pub rows: Option<(u64, u64)>,
    pub columns: Vec<(Column, About)>,
    /// Which columns changed how often, for a person.
    pub changed_in: Option<String>,
    pub notes: Vec<String>,
}
/// Which columns were found under the names that were asked for.
#[derive(Default)]
pub(crate) struct Names {
    /// Whether any columns were seen at all.
    any: bool,
    found: Vec<String>,
    /// The first file with columns.
    file: Option<String>,
}
impl Names {
    /// Say if a name was not found in any of the files.
    pub fn check(&self, opts: &DiffOptions) -> Result<()> {
        let mut all = opts.changed_in.iter().chain(&opts.columns);
        match all.find(|name| self.any && !self.found.contains(name)) {
            Some(name) => Err(unknown(name, self.file.as_deref())),
            None => Ok(()),
        }
    }
}
pub(crate) fn unknown(name: &str, file: Option<&str>) -> Error {
    let e = Error::invalid(format!("no table has a column {name:?}")).named("unknown-column");
    match file {
        Some(file) => e.next(
            "list the columns",
            format!("rdv show --limit 0 --full -- {}", crate::word(file)),
        ),
        None => e,
    }
}
/// The places of the columns with this name or, where it is no name, this number.
pub(crate) fn named(wanted: &str, columns: &[Option<String>]) -> Vec<usize> {
    let is = |name: &Option<String>| {
        let name = name.as_deref();
        name.is_some_and(|name| name == wanted || name.trim_matches('"') == wanted)
    };
    let found: Vec<usize> = (0..columns.len()).filter(|&c| is(&columns[c])).collect();
    match wanted.parse::<usize>() {
        Ok(n) if found.is_empty() && (1..=columns.len()).contains(&n) => vec![n - 1],
        _ => found,
    }
}

/// One file of a comparison, and where to write what is found.
pub(crate) struct Report<'a> {
    pub out: &'a mut dyn Sink<DiffItem>,
    pub opts: &'a DiffOptions,
    pub look: Look,
    pub head: Head,
    pub names: &'a mut Names,
    /// Whether changes were left out.
    pub partial: bool,
}
impl Report<'_> {
    /// The columns of which one has to differ. None if any change will do.
    pub fn within(opts: &DiffOptions, columns: &[Option<String>]) -> Option<Vec<usize>> {
        let all = opts.changed_in.iter().flat_map(|name| named(name, columns));
        (!opts.changed_in.is_empty()).then(|| all.collect())
    }
    /// The columns to show, out of all.
    pub fn choose(&mut self, columns: &[(Column, About)]) -> Vec<usize> {
        let names: Vec<_> = columns.iter().map(|(_, c)| c.name.clone()).collect();
        self.names.any |= !columns.is_empty();
        if !columns.is_empty() && self.names.file.is_none() {
            self.names.file = Some(self.head.names.1.clone())
        }
        let opts = self.opts;
        for name in opts.changed_in.iter().chain(&opts.columns) {
            if !named(name, &names).is_empty() {
                self.names.found.push(name.clone())
            }
        }
        if opts.columns.is_empty() {
            return (0..columns.len()).collect();
        }
        let wanted = opts.columns.iter().flat_map(|name| named(name, &names));
        let mut chosen: Vec<usize> = wanted.collect();
        chosen.sort_unstable();
        chosen.dedup();
        chosen
    }
    pub fn label(&self) -> String {
        let show = |name: &str| crate::rows::show(name.as_bytes(), usize::MAX);
        match &self.head.names {
            (Some(old), new) => format!("{} -> {}", show(old), show(new)),
            (None, name) => show(name),
        }
    }
    /// The line that names the file, for a person.
    pub fn title(&mut self, what: &str) -> Result<()> {
        let kind = self.head.kind;
        let style = match kind {
            "added" => GREEN.bold(),
            "removed" => RED.bold(),
            _ => BOLD,
        };
        let line = format!("{kind}  {}  {what}", self.label());
        Ok(writeln!(self.out, "{}", self.look.paint(style, &line))?)
    }
    /// The same for a program that wants no rows, to which more can be added.
    pub fn object(&self) -> Object {
        let mut line = Object::new("file");
        line.text("path", &self.head.names.1);
        if let Some(old) = &self.head.names.0 {
            line.text("old_path", old);
        }
        line.text("change", self.head.kind);
        let ids = (
            self.head.ids.0.map(|i| hex(&i)),
            self.head.ids.1.map(|i| hex(&i)),
        );
        line.maybe("old_id", ids.0.as_deref())
            .maybe("new_id", ids.1.as_deref());
        line.number("old_bytes", self.head.sizes.0)
            .number("new_bytes", self.head.sizes.1);
        if let Some(side) = self.head.not_held {
            line.text("not_held", side);
        }
        line
    }
    /// Say that a side is not held here, instead of what differs.
    pub fn absent(&mut self) -> Result<()> {
        let told = "not held here";
        if self.opts.plain() {
            let summary = Summary {
                compared: "none",
                told: told.into(),
                ..Summary::default()
            };
            return self.begin(&summary, &[], (0, 0));
        }
        match self.opts.json {
            true => Ok(writeln!(self.out, "{}", self.object().line())?),
            false => self.title(&format!("{told} ({})", self.head.bytes())),
        }
    }
    /// Say all that is known before the rows. `chosen` are the columns that are shown.
    pub fn begin(
        &mut self,
        summary: &Summary,
        chosen: &[usize],
        (matching, shown): (u64, u64),
    ) -> Result<()> {
        if !self.opts.json {
            let sizes = self.head.bytes();
            self.title(&match summary.told.is_empty() {
                true => sizes,
                false => format!("{} ({sizes})", summary.told),
            })?;
            let changed = summary.changed_in.iter();
            for text in changed.chain(&summary.notes) {
                self.look.note(self.out, text)?
            }
            return Ok(());
        }
        let columns: Vec<Column> = chosen.iter().map(|&c| summary.columns[c].0).collect();
        let places = (show::order(&columns, false), show::order(&columns, true));
        let columns = chosen.iter().map(|&c| {
            let (column, about) = &summary.columns[c];
            // Where its value is in the lists of the rows below.
            let place = |at: Option<usize>, places: &[usize]| places.binary_search(&at?).ok();
            ColumnDiff {
                name: about.name.clone(),
                old: place(column.old, &places.0),
                new: place(column.new, &places.1),
                moved: column.moved,
                old_type: about.types.0,
                new_type: about.types.1,
                changed: about.changed,
            }
        });
        let Head {
            kind,
            names,
            ids,
            sizes,
            not_held,
        } = &self.head;
        let file = FileDiff {
            path: names.1.clone(),
            old_path: names.0.clone(),
            state: match *kind {
                "added" => FileState::Added,
                "removed" => FileState::Removed,
                _ => FileState::Modified,
            },
            old_id: ids.0.map(|id| hex(&id)),
            new_id: ids.1.map(|id| hex(&id)),
            old_bytes: sizes.0,
            new_bytes: sizes.1,
            not_held: *not_held,
            format: Some(summary.format).filter(|format| !format.is_empty()),
            compared: summary.compared,
            rows: summary.rows,
            counts: summary.counts.as_ref().map(|c| RowCounts {
                added: c.added,
                removed: c.removed,
                changed: c.changed,
                matching,
                shown,
            }),
            columns: columns.collect(),
            notes: summary.notes.clone(),
        };
        if let Some(each) = self.out.each() {
            return give(each, DiffItem::File(file));
        }
        Ok(writeln!(self.out, "{}", file.json())?)
    }
    /// How rows leave this report, if not as a table that fits the width.
    pub fn form(&mut self) -> Form {
        match self.out.each().is_some() {
            true => Form::Items,
            false if self.opts.json => Form::Json,
            false => Form::Full,
        }
    }
    /// Say what was left out, and how to see it. `rows` are all changes of the file, of
    /// which `shown` were listed from `first` to `last`, and `more` are still to come.
    /// `silent` changes are not listed because only their line break differs.
    pub fn finish(&mut self, rows: u64, listed: Listed, left: Left) -> Result<()> {
        let Listed {
            shown,
            matching,
            ends,
            more,
            silent,
            condensed,
        } = listed;
        self.partial |= shown < rows;
        if self.opts.json {
            return Ok(());
        }
        let mut say = |text: String| self.look.note(self.out, &text);
        let opts = self.opts;
        let filter = [
            opts.only.map(|only| format!("--only {}", only.name())),
            (!opts.changed_in.is_empty())
                .then(|| format!("--changed-in {}", crate::word(&opts.changed_in.join(",")))),
        ];
        let filter: Vec<String> = filter.into_iter().flatten().collect();
        let filter = filter.join(" ");
        if !filter.is_empty() {
            let (matching, rows) = (group(matching), group(rows));
            say(format!("{matching} of {rows} changes match {filter}"))?
        }
        let after = ends.map_or(opts.changes.map_or(1, |c| c.0), |(_, last)| last + 1);
        let next = match (more, &filter[..]) {
            (0, _) => String::new(),
            (_, "") => {
                let size = match opts.changes {
                    Some((from, to)) if to < rows => to.saturating_sub(from) + 1,
                    _ if condensed || shown == 0 => PAGE,
                    _ => shown,
                };
                let to = rows.min((after - 1).saturating_add(size));
                format!(". Next: --changes {}", range(after, to))
            }
            _ => format!(". Next: --changes {after}: {filter}"),
        };
        match ends {
            Some((first, last)) if shown + silent < rows && filter.is_empty() => {
                let (span, rows) = (span("change", first, last), group(rows));
                say(format!("{span} of {rows}{next}"))?
            }
            Some(_) if !next.is_empty() => say(format!("{} of them shown{next}", group(shown)))?,
            None if more != 0 => say(format!("0 of {} changes shown{next}", group(rows)))?,
            None if matching != 0 && opts.changes.is_some() => say(format!(
                "no change in this range; there are {}",
                group(rows)
            ))?,
            _ => {}
        }
        if silent != 0 {
            let s = if silent == 1 { " is" } else { "s are" };
            say(format!(
                "{} change{s} of the line break only and not listed: --full",
                group(silent)
            ))?
        }
        let mut parts = Vec::new();
        if left.values != 0 {
            let s = if left.values == 1 { "" } else { "s" };
            parts.push(format!("{} value{s} shortened", group(left.values)))
        }
        let (columns, changed) = left.columns;
        if columns != 0 {
            let s = if columns == 1 { "" } else { "s" };
            let mut text = format!("{} column{s} left out", group(columns as u64));
            if changed != 0 {
                text.push_str(&format!(", {} with changes", group(changed as u64)))
            }
            parts.push(text)
        }
        if !parts.is_empty() {
            say(format!("{}: --full", parts.join(", ")))?
        }
        if more > MANY {
            say("to search all changes, write them to a file once: --json > changes.jsonl".into())?
        }
        Ok(())
    }
}
/// A number of files.
pub(crate) fn files(count: u64) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{} file{s}", group(count))
}
/// A range as an option takes it.
pub(crate) fn range(first: u64, last: u64) -> String {
    match first == last {
        true => first.to_string(),
        false => format!("{first}:{last}"),
    }
}
/// A range for a person.
pub(crate) fn span(what: &str, first: u64, last: u64) -> String {
    match first == last {
        true => format!("{what} {}", group(first)),
        false => format!("{what}s {} to {}", group(first), group(last)),
    }
}
/// Changes on a page, if nothing else is asked for.
pub(crate) const PAGE: u64 = 100;
/// So many changes are not read page by page.
const MANY: u64 = 10_000;
/// How much of the changes of a file was listed.
pub(crate) struct Listed {
    pub shown: u64,
    pub matching: u64,
    /// The first and the last number.
    pub ends: Option<(u64, u64)>,
    pub more: u64,
    pub silent: u64,
    pub condensed: bool,
}
impl Listed {
    pub fn new(kept: &Kept, silent: u64) -> Self {
        Self {
            shown: 0,
            matching: kept.matching,
            ends: None,
            more: kept.after(),
            silent,
            condensed: false,
        }
    }
    /// Note that these changes were listed.
    pub fn add(&mut self, entries: &[crate::list::Entry]) {
        if let (Some(first), Some(last)) = (entries.first(), entries.last()) {
            self.shown += entries.len() as u64;
            self.ends = Some((self.ends.map_or(first.n, |ends| ends.0), last.n))
        }
    }
}
/// Changes that are read and shown at a time, and those that one worker writes in full.
pub(crate) const BATCH: usize = 1 << 16;
const JOB: usize = 1024;
/// Bytes of rows that one worker writes at a time.
const BYTES: u64 = 1 << 20;
/// Parts of a batch for the workers. `bytes` tells how long the rows of a change are.
pub(crate) fn jobs(count: usize, bytes: impl Fn(usize) -> u64) -> Vec<std::ops::Range<usize>> {
    let mut jobs = Vec::new();
    let (mut from, mut size) = (0, 0);
    for n in 0..count {
        size += bytes(n);
        if n + 1 - from == JOB || size >= BYTES || n + 1 == count {
            jobs.push(from..n + 1);
            (from, size) = (n + 1, 0)
        }
    }
    jobs
}
/// Write rows in full, or for a program.
pub(crate) fn write(
    table: &mut impl Table,
    label: &str,
    (form, look): (Form, &Look),
) -> Result<Made> {
    let mut out = Vec::new();
    match form {
        Form::Items => return Ok(Made::Items(show::changes(table)?)),
        Form::Json => show::print_json(table, label, &mut out)?,
        Form::Full => show::print_full(table, label, look, &mut out)?,
    }
    Ok(Made::Text(out))
}
#[derive(Clone, Copy)]
pub(crate) enum Form {
    Full,
    Json,
    Items,
}
/// Some rows on their way out.
pub(crate) enum Made {
    Text(Vec<u8>),
    Items(Vec<RowDiff>),
}
pub(crate) fn put(out: &mut dyn Sink<DiffItem>, made: Made) -> Result<()> {
    match (made, out.each()) {
        (Made::Items(rows), Some(each)) => rows
            .into_iter()
            .try_for_each(|row| give(each, DiffItem::Row(row))),
        (Made::Items(_), None) => Ok(()),
        (Made::Text(text), _) => Ok(out.write_all(&text)?),
    }
}
impl Change {
    pub fn name(self) -> &'static str {
        match self {
            Self::Added => "added",
            Self::Removed => "removed",
            Self::Changed => "changed",
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    /// What is said about a file, for tests of what the rows and the notes are: the line
    /// that names it without its name and sizes, and then the table without the numbers of
    /// the changes, followed by the notes. Which columns changed is only said where changes
    /// were left out. That all of it is printed as it should be is tested by the command.
    pub fn told<R>(
        limit: u64,
        width: usize,
        job: impl FnOnce(&mut Report<'_>) -> R,
    ) -> (R, String, String) {
        let opts = DiffOptions {
            limit: (limit != PAGE).then_some(limit),
            width,
            ..DiffOptions::default()
        };
        let mut out = Vec::new();
        let done = job(&mut Report {
            out: &mut crate::found::Written(&mut out),
            opts: &opts,
            look: Look {
                width,
                color: false,
            },
            head: Head {
                kind: "modified",
                names: (None, "t".into()),
                ids: (None, None),
                sizes: (0, 0),
                not_held: None,
            },
            names: &mut Names::default(),
            partial: false,
        });
        let out = String::from_utf8(out).unwrap();
        let mut lines: Vec<&str> = out.lines().collect();
        if lines.is_empty() {
            return (done, String::new(), String::new());
        }
        let line = lines.remove(0).strip_prefix("modified  t  ").unwrap();
        let line = line.strip_suffix(" (0 -> 0 bytes)").unwrap().to_string();
        if !out.contains("Next:") {
            lines.retain(|line| !line.starts_with("  changed in: "))
        }
        let mut below = String::new();
        let head = lines
            .iter()
            .position(|line| line.trim_start().starts_with("#  "));
        let mut notes = Vec::new();
        if let Some(head) = head {
            let cut = lines[head].find('#').unwrap() + 1;
            let marked = head > 0 && lines[head - 1].trim_start().starts_with("!  ");
            let start = head - usize::from(marked);
            let row = |line: &&&str| {
                let number = line.get(..cut).unwrap_or("x").trim();
                line.is_char_boundary(cut)
                    && number.replace(',', "").parse::<u64>().is_ok()
                    && line[cut..].starts_with("  ")
            };
            let end = head + 1 + lines[head + 1..].iter().take_while(row).count();
            for line in &lines[start..end] {
                below.push_str(&format!("{}\n", &line[cut..]))
            }
            notes.extend_from_slice(&lines[..start]);
            notes.extend_from_slice(&lines[end..])
        } else {
            notes = lines
        }
        notes
            .iter()
            .for_each(|note| below.push_str(&format!("{note}\n")));
        (done, line, below)
    }
}
