use super::{
    Form, Tally, Text,
    align::read,
    fields,
    fields::content,
    group,
    tally::{EXAMPLES, differing, longer, silent},
};
use crate::table::show;
use crate::{
    Result,
    diff::Span,
    found::Held,
    list::{Entry, Kept},
    report::{self, About, Counts, Listed, Report, Summary},
    table::show::{Both, Cell, Column, Left, Mark, Shown, Table, VALUE},
};
use std::ops::Range;

/// A note if just one version ends without a line break.
pub(crate) fn last_line(open: (bool, bool)) -> Option<String> {
    let last = match open {
        (true, false) => "old",
        (false, true) => "new",
        _ => return None,
    };
    Some(format!(
        "the last line of the {last} version has no line break"
    ))
}

/// The names of columns, as many as fit a line. None if there are none.
pub(crate) fn listed<'a>(names: impl Iterator<Item = &'a [u8]>) -> Option<String> {
    let mut list = Vec::new();
    let mut more = 0;
    for name in names {
        if list.len() < 12 {
            list.push(show(name, VALUE))
        } else {
            more += 1
        }
    }
    if more != 0 {
        list.push(format!("and {} more", group(more)))
    }
    (!list.is_empty()).then(|| list.join(", "))
}

/// The columns that only one version has.
pub(crate) fn came_and_went(added: Option<String>, removed: Option<String>) -> String {
    let told = |names: Option<String>, what| names.map(|names| format!("{names} {what}"));
    match (told(added, "added"), told(removed, "removed")) {
        (Some(a), Some(b)) => format!("; columns: {a}; {b}"),
        (Some(one), None) | (None, Some(one)) => format!("; columns: {one}"),
        _ => String::new(),
    }
}

/// Text for a terminal: at most `most` characters, none of which moves the cursor, turns
/// the order of others around or hides. Bytes that are no UTF-8 are written like `\xe9`.
pub(crate) fn show(bytes: &[u8], most: usize) -> String {
    write(bytes, most, false)
}

/// The same without a limit, and so that other bytes always give another text.
pub(crate) fn spelled(bytes: &[u8]) -> String {
    write(bytes, usize::MAX, true)
}
pub(super) fn write(bytes: &[u8], most: usize, strict: bool) -> String {
    // A character takes at most four bytes. One more than is shown tells that there is more.
    let bytes = &bytes[..bytes.len().min(most.saturating_add(1).saturating_mul(4))];
    let characters = bytes.utf8_chunks().flat_map(|chunk| {
        let valid = chunk.valid().chars().map(Ok);
        valid.chain(chunk.invalid().iter().map(|&b| Err(b)))
    });
    let mut out = String::new();
    for (n, c) in characters.enumerate() {
        if n == most {
            out.push('…');
            break;
        }
        match c {
            Err(b) => out.push_str(&format!("\\x{b:02x}")),
            Ok('\\') if strict => out.push_str("\\\\"),
            Ok('\t') => out.push_str("\\t"),
            Ok('\r') => out.push_str("\\r"),
            Ok('\n') => out.push_str("\\n"),
            Ok(c) if c.is_control() || unseen(c) => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            Ok(c) => out.push(c),
        }
    }
    out
}

/// Characters that take no place of their own, or change that of others.
fn unseen(c: char) -> bool {
    matches!(c,
        '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{61c}' | '\u{feff}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{2069}')
}

/// Where the fields of a line are.
type Places = Vec<Range<usize>>;

/// The rows of a tally, read again from both versions.
pub(super) struct Lines<'a, T> {
    old: &'a mut T,
    new: &'a mut T,
    form: &'a Form,
    entries: &'a [Entry],
    /// Line breaks before each row in the new version, if they were counted.
    counts: Option<&'a [u64]>,
    columns: &'a [Column],
    /// The columns that are shown, by their places in the old and in the new version.
    order: (Vec<usize>, Vec<usize>),
    /// Whether the rows are changes, and not just lines of one file.
    changes: bool,
    kept: show::Kept,
    /// The row that was loaded, and where its fields are if they are the columns.
    row: Both,
    mark: Mark,
    fields: Option<(Places, Places)>,
}

impl<'a, T: Text> Lines<'a, T> {
    /// `counts` are the line breaks before each entry.
    fn new(
        (old, new): (&'a mut T, &'a mut T),
        form: &'a Form,
        columns: &'a [Column],
        (entries, counts): (&'a [Entry], Option<&'a [u64]>),
    ) -> Self {
        Self {
            old,
            new,
            form,
            entries,
            counts,
            columns,
            order: (show::order(columns, false), show::order(columns, true)),
            changes: true,
            kept: show::Kept::default(),
            row: Both::default(),
            mark: Mark::Changed,
            fields: None,
        }
    }
    fn fields(&self, line: &[u8], count: usize) -> Option<Places> {
        // A side without a row has no fields, and lacks none.
        if line.is_empty() {
            return Some(Vec::new());
        }
        let mut at = 0;
        let place = |field: &[u8]| {
            let start = at;
            at += field.len() + 1;
            start..start + field.len()
        };
        let all = self.form.split(line, count)?;
        Some(all.into_iter().map(place).collect())
    }
    /// A field of the old and of the new row, as far as they have the column.
    fn pair(&self, column: usize) -> (Option<&[u8]>, Option<&[u8]>) {
        let Some((was, now)) = &self.fields else {
            return (None, None);
        };
        let at = self.columns[column];
        let get = |line: &'_ [u8], all: &[Range<usize>], n: Option<usize>| {
            n.and_then(|n| all.get(n))
                .cloned()
                .filter(|r| r.end <= line.len())
        };
        (
            get(&self.row.0, was, at.old).map(|r| &self.row.0[r]),
            get(&self.row.1, now, at.new).map(|r| &self.row.1[r]),
        )
    }
}

/// A cell for two texts that differ.
pub(super) fn changed(was: &[u8], now: &[u8], most: usize) -> Shown {
    let (a, b) = differing(was, now, most);
    // Blanks at an end are seen only next to something else.
    let cell = match was.trim_ascii() == now.trim_ascii() {
        true => Cell::Changed(format!("\"{a}\""), format!("\"{b}\"")),
        false => Cell::Changed(a, b),
    };
    (cell, longer(was, most) || longer(now, most))
}
pub(super) fn value(text: &[u8], most: usize) -> Shown {
    (Cell::Value(show(text, most)), longer(text, most))
}

impl<T: Text> Table for Lines<'_, T> {
    fn columns(&self) -> &[Column] {
        self.columns
    }
    fn name(&self, column: usize, most: usize) -> String {
        let column = &self.columns[column];
        match self.form.name(column) {
            Some(name) => show(name, most),
            None => (column.new.or(column.old).unwrap_or(0) + 1).to_string(),
        }
    }
    fn rows(&self) -> usize {
        self.entries.len()
    }
    fn number(&self, row: usize) -> Option<u64> {
        self.changes.then(|| self.entries[row].n)
    }
    fn place(&self, row: usize) -> String {
        let entry = &self.entries[row];
        let removed = entry.mark == Mark::Removed;
        // A removed row is numbered as the old version had it.
        let line = match self.places(row) {
            (Some(old), _) if removed => old,
            (_, Some(new)) => new,
            _ if removed => entry.old.start,
            _ => entry.new.start,
        };
        group(line)
    }
    fn places(&self, row: usize) -> (Option<u64>, Option<u64>) {
        let entry = &self.entries[row];
        let line = self.counts.map(|counts| counts[row] + 1);
        (
            line.filter(|_| entry.mark != Mark::Added)
                .map(|line| line.wrapping_add_signed(-entry.net)),
            line.filter(|_| entry.mark != Mark::Removed),
        )
    }
    fn load(&mut self, row: usize) -> Result<Mark> {
        let entry = &self.entries[row];
        let (old, new) = (&mut *self.old, &mut *self.new);
        self.row = self.kept.get(row, |was, now| {
            read(old, entry.old.clone(), was)?;
            read(new, entry.new.clone(), now)
        })?;
        self.mark = entry.mark;
        self.fields = match self.form.whole {
            true => None,
            false => self
                .fields(&self.row.0, self.form.counts.0)
                .zip(self.fields(&self.row.1, self.form.counts.1)),
        };
        Ok(self.mark)
    }
    fn aligned(&self) -> bool {
        self.fields.is_some()
    }
    fn whole(&self, most: usize) -> Shown {
        let (was, now) = (content(&self.row.0), content(&self.row.1));
        match self.mark {
            Mark::Changed if was != now => changed(was, now, most),
            Mark::Removed => value(was, most),
            _ => value(now, most),
        }
    }
    fn differs(&self, column: usize) -> bool {
        matches!(self.pair(column), (Some(was), Some(now)) if was != now)
    }
    fn cell(&mut self, column: usize, most: usize) -> Result<Option<Shown>> {
        Ok(match self.pair(column) {
            (Some(was), Some(now)) if was != now => Some(changed(was, now, most)),
            (was, now) => now.or(was).map(|field| value(field, most)),
        })
    }
    fn values(&mut self, new: bool, each: &mut dyn FnMut(Held<'_>)) -> Result<()> {
        let line = content(if new { &self.row.1 } else { &self.row.0 });
        let mut push = |field: &[u8]| each(Held::Text(field));
        match (&self.fields, self.form.comma) {
            (Some((was, now)), _) => {
                let (all, order) = match new {
                    true => (now, &self.order.1),
                    false => (was, &self.order.0),
                };
                order.iter().for_each(|&n| push(&line[all[n].clone()]))
            }
            (None, Some(comma)) if !self.form.whole => {
                let count = if new {
                    self.form.counts.1
                } else {
                    self.form.counts.0
                };
                fields(line, comma).with_width(count).for_each(push)
            }
            _ => push(line),
        }
        Ok(())
    }
    fn endings(&self) -> Option<(&[u8], &[u8])> {
        let end = |line: &'_ [u8]| content(line).len();
        let (was, now) = (&self.row.0, &self.row.1);
        let ends = (&was[end(was)..], &now[end(now)..]);
        (self.mark == Mark::Changed && ends.0 != ends.1).then_some(ends)
    }
}

/// Lines of one file as a table, and how many lines come before each of them. The first text
/// is not read.
pub(crate) fn page<'a, T: Text>(
    (old, new): (&'a mut T, &'a mut T),
    form: &'a Form,
    columns: &'a [Column],
    (entries, counts): (&'a [Entry], &'a [u64]),
) -> impl Table + 'a {
    Lines {
        changes: false,
        ..Lines::new((old, new), form, columns, (entries, Some(counts)))
    }
}
type Breaks<'a> = dyn Fn(u64, &[u64]) -> Result<Vec<u64>> + 'a;

/// Listed rows with no more bytes than this between them are read together.
const NEAR: u64 = 64 << 10;

/// How the rows that are listed are read again.
pub(crate) struct Again<'a, T> {
    pub limits: (usize, usize),
    /// Other views of the old and the new version.
    pub open: &'a (dyn Fn() -> Result<(T, T)> + Sync),
    /// Memory for reading these stretches of bytes, old and new.
    pub cost: &'a dyn Fn(&Span) -> usize,
    /// Line breaks of the new version between a place and each of others that ascend.
    pub breaks: &'a Breaks<'a>,
    /// Up to where line breaks are counted.
    pub most: u64,
}

/// Say what changed in one file.
pub(crate) fn print<T: Text>(
    report: &mut Report<'_>,
    again: &Again<'_, T>,
    (tally, mut kept): (Tally, Kept),
    form: &Form,
) -> Result<()> {
    let opts = report.opts;
    let all = form.columns();
    let differ = all.iter().any(Column::differs);
    let throughout = tally.throughout();
    // A few examples do if every row of the file changed in the same columns.
    let condensed = throughout && opts.usual();
    let mut listed = Listed::new(&kept, silent(opts, tally.endings));
    let columns: Vec<(Column, About)> = match form.whole {
        // The line is the only column.
        true => vec![(
            Column {
                old: Some(0),
                new: Some(0),
                moved: false,
            },
            About::default(),
        )],
        false => all.iter().map(|c| (*c, tally.about(form, c))).collect(),
    };
    let chosen = report.choose(&columns);
    let summary = Summary {
        format: form.format(),
        compared: "rows",
        told: format!(
            "rows: {} added, {} removed, {} changed{}",
            group(tally.added),
            group(tally.removed),
            group(tally.changed),
            form.told()
        ),
        counts: Some(Counts {
            added: tally.added,
            removed: tally.removed,
            changed: tally.changed,
        }),
        rows: None,
        changed_in: tally.changed_in(form, throughout),
        notes: {
            let mut notes = tally.notes(form);
            notes.extend(form.hint().filter(|_| !opts.json));
            notes
        },
        columns,
    };
    report.begin(&summary, &chosen, (kept.matching, kept.list.len()))?;
    let columns: Vec<Column> = match form.whole {
        true => Vec::new(),
        false => chosen.iter().map(|&c| all[c]).collect(),
    };
    let last = kept.list.last.take().map_or(0, |last| last.new.start);
    let count = kept.list.len();
    let numbered = opts.json || last <= again.most || condensed;
    let label = if numbered { "line" } else { "byte" };
    let look = report.look;
    let written = report.form();
    let mut left = Left::default();
    let mut reading = kept.list.read()?;
    let mut before = (0, 0);
    // Without rows, the head of the table still says where the columns are.
    let moved = columns.iter().any(|c| c.moved);
    let mut first = differ && (tally.rows() == 0 || moved) && !opts.json && !opts.full;
    loop {
        let mut entries = reading.next(report::BATCH)?;
        if condensed {
            entries.truncate(EXAMPLES)
        }
        if entries.is_empty() && !first {
            break;
        }
        first = false;
        listed.add(&entries);
        let places: Vec<u64> = entries.iter().map(|e| e.new.start).collect();
        let mut counts = None;
        if numbered {
            let mut found = (again.breaks)(before.0, &places)?;
            found.iter_mut().for_each(|n| *n += before.1);
            if let (Some(&place), Some(&count)) = (places.last(), found.last()) {
                before = (place, count)
            }
            counts = Some(found)
        }
        let bytes = |e: &Entry| e.old.end - e.old.start + e.new.end - e.new.start;
        if !opts.json && !opts.full {
            // They may be far apart, each in chunks of its own.
            let kept =
                show::Kept::ahead(again.limits, (&entries, NEAR), bytes, again.cost, |part| {
                    let (mut old, mut new) = (again.open)()?;
                    let row = |entry: &Entry| {
                        let mut row = (Vec::new(), Vec::new());
                        read(&mut old, entry.old.clone(), &mut row.0)?;
                        read(&mut new, entry.new.clone(), &mut row.1)?;
                        Ok(row)
                    };
                    part.iter().map(row).collect()
                })?;
            let (mut old, mut new) = (again.open)()?;
            let mut table = Lines::new(
                (&mut old, &mut new),
                form,
                &columns,
                (&entries, counts.as_deref()),
            );
            table.kept = kept;
            let some = show::print(&mut table, label, &look, report.out)?;
            left.values += some.values;
            left.columns = left.columns.max(some.columns)
        } else {
            let hull = |part: &Range<usize>| {
                let (a, b) = (&entries[part.start], &entries[part.end - 1]);
                (a.old.start..b.old.end, a.new.start..b.new.end)
            };
            crate::parallel::ordered(
                again.limits,
                |part: &Range<usize>| {
                    let size: u64 = entries[part.clone()].iter().map(bytes).sum();
                    (again.cost)(&hull(part)) + 4 * size as usize
                },
                |part| {
                    let (mut old, mut new) = (again.open)()?;
                    let some = (
                        &entries[part.clone()],
                        counts.as_ref().map(|all| &all[part]),
                    );
                    let mut table = Lines::new((&mut old, &mut new), form, &columns, some);
                    report::write(&mut table, label, (written, &look))
                },
                |rows| report::put(report.out, rows),
                |push| {
                    let jobs = report::jobs(entries.len(), |n| bytes(&entries[n]));
                    jobs.into_iter().try_for_each(push)
                },
            )?
        }
        if condensed {
            break;
        }
    }
    listed.more += count - listed.shown;
    listed.condensed = condensed;
    report.finish(tally.rows(), listed, left)
}
