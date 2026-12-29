use crate::{
    Result, bad,
    found::{ShowItem, Sink},
    list::Entry,
    rows::{self, Form, Text},
    table::{
        csv, excel,
        show::{Column, Left, Mark},
    },
};

use super::{COUNTED, Facts, Page, Reading};

impl Page<'_> {
    pub(super) fn delimited<T: Text>(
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
    pub(super) fn workbook(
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
    /// A file of lines.
    pub(super) fn lines<T: Text>(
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
pub(super) fn count<T: Text>(text: &mut T, size: u64) -> Result<u64> {
    let (mut at, mut lines, mut open) = (0, 0, false);
    while at < size {
        let part = text.after(at, size)?;
        lines += memchr::memchr_iter(b'\n', part).count() as u64;
        open = part.last() != Some(&b'\n');
        at += part.len() as u64
    }
    Ok(lines + u64::from(open))
}
pub(super) fn fill<T: Text>(text: &mut T, into: &mut [u8], at: u64, size: u64) -> Result<()> {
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
