use super::{Facts, MARKED, NAMED, Opens, Page, Reading, lines::fill};
use crate::{
    Error, Result, bad,
    found::{FileInfo, ShowItem, Sink, give},
    json,
    paint::BOLD,
    report::{self, named, unknown},
    rows::{self, Text, group},
    table::{
        diff::Rows,
        excel::{self, Opened},
        packed::{self, Laid},
        parquet,
        probe::{Known, probe},
        r_table,
        show::Left,
    },
};

impl Page<'_> {
    pub(super) fn read<T: Text + Send>(
        &self,
        open: &Opens<'_, T>,
        limits: (usize, usize),
        mut read: Reading<'_, '_>,
    ) -> Result<()> {
        let table = matches!(read, Reading::Table(_)) || self.opts.table_id;
        let mut text = open(true)?;
        let head = probe(&mut text, self.size)?;
        let mut why = None;
        if let Some(workbook) = head.workbook {
            let file = (self.size, open(true)?);
            let room = excel::room(limits.1);
            match excel::read(file, self.opts.sheet.as_deref(), false, room)? {
                Opened::Book(book) => match self.workbook(&book, &mut read)? {
                    Some(reason) => why = Some((workbook, reason)),
                    None => return Ok(()),
                },
                Opened::Refused(reason) => why = Some((workbook, reason)),
                Opened::Not if self.opts.sheet.is_some() => return Err(crate::diff::no_workbook()),
                Opened::Not => {}
            }
        } else if self.opts.sheet.is_some() {
            return Err(crate::diff::no_workbook());
        }
        if let Some(header) = head.ipac {
            // An IPAC file can also be valid delimited text. An earlier
            // t1 citation always refers to that original interpretation.
            if self.opts.table_id {
                let note = "this table ID covers the original delimited text interpretation";
                if self
                    .delimited(
                        (self.size, None),
                        &|| open(false),
                        Some(note.into()),
                        &mut read,
                    )?
                    .is_ok()
                {
                    return Ok(());
                }
            }
            let out = match read {
                Reading::Table(query) => return header.lookup(text, self.size, query),
                Reading::Show(out) => out,
            };
            let limit = if table || self.size <= super::COUNTED {
                u64::MAX
            } else {
                self.opts.range(1).1
            };
            let mut data = header.open(text, self.size, limit).map_err(|e| {
                if self.opts.table_id && e.name == "not-a-table" {
                    e.named("no-table-id").about(self.name.to_string())
                } else {
                    e
                }
            })?;
            return self.sheet(&mut data, None, out);
        }
        let mut sheet = |rows: &mut dyn Rows, note| match &mut read {
            Reading::Show(out) => self.sheet(rows, note, *out),
            Reading::Table(query) => query.find(rows),
        };
        match head.format.filter(|_| why.is_none()) {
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
        if why.is_none() && head.text {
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
    pub(super) fn choose(&self, columns: &[(Option<String>, Option<&str>)]) -> Result<Vec<usize>> {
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
    pub(super) fn start(
        &self,
        facts: &Facts,
        chosen: &[usize],
        out: &mut dyn Sink<ShowItem>,
    ) -> Result<()> {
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
    pub(super) fn finish(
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
}
