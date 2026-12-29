use super::{
    Side, Source, Span,
    lines::{lines_of, settle},
    options::DiffOptions,
    source::{PART, sides, size},
};
use crate::{
    Error, Result, bad,
    format::*,
    list::Kept,
    report::Report,
    rows::{self, Form, Tally, Text, Walk, group},
    table::{
        self,
        packed::{self, Laid, Packed},
        probe::{Known, probe},
    },
};
use std::{collections::BTreeSet, ops::Range};

/// Bytes that the comparison of two such tables holds at a time, besides the chunks. It is
/// the same under every memory limit, because the rows that pair may depend on it.
pub(super) const TABLE: usize = 16 << 20;

/// What became of the attempt to compare two versions as tables that are no text.
pub(super) enum Table {
    /// All was said.
    Told,
    /// Why they cannot be compared.
    Refused(String),
    /// They are no such tables, or not both.
    Other { delimited: bool },
}

/// Describe two versions of a table that is no text. `now` reads the new version.
pub(super) fn table_of<'a>(
    old: &'a Source<'_>,
    new: &'a Source<'_>,
    now: &mut Side<'a>,
    ranges: &[Span],
    (limits, most): ((usize, usize), u64),
    report: &mut Report<'_>,
) -> Result<Table> {
    let mut was = old.side()?.pair();
    let before = probe(&mut was, size(old))?;
    // The first changed range bounds the common prefix. Reuse its
    // signatures only if the two probes would see exactly the same bytes.
    let end = size(old).min(table::probe::LIMIT);
    let after = if end == size(new).min(table::probe::LIMIT)
        && ranges
            .first()
            .is_none_or(|(a, b)| a.start >= end && b.start >= end)
    {
        &before
    } else {
        &probe(now, size(new))?
    };
    let other = Table::Other {
        delimited: before.delimited || after.delimited,
    };
    if size(old) == 0 || size(new) == 0 {
        return Ok(other);
    }
    if before.workbook.is_some() && after.workbook.is_some() {
        drop(was);
        return workbook(old, new, limits, report);
    }
    if report.opts.sheet.is_some() {
        return Err(no_workbook());
    }
    match (before.ipac.as_deref(), after.ipac.as_deref()) {
        (Some(a), Some(b)) => {
            let open = |which: bool| Ok(if which { new } else { old }.side()?.pair());
            return Ok(
                match table::ipac::describe((a, b), (size(old), size(new)), &open, TABLE, report) {
                    Ok(Ok(())) => Table::Told,
                    Ok(Err(why)) => Table::Refused(why),
                    Err(e) if e.name == "not-a-table" => Table::Refused(e.to_string()),
                    Err(e) => return Err(e),
                },
            );
        }
        (None, None) => {}
        _ => {
            return Ok(Table::Refused(
                "the versions are in different formats".into(),
            ));
        }
    }
    let format = match (before.format, after.format) {
        (None, None) => return Ok(other),
        // NetCDF-4 has an HDF5 signature. The container reader checks
        // the actual format after opening both files.
        (
            Some(Known::Array(table::layout::Format::Netcdf)),
            Some(Known::Array(table::layout::Format::Hdf5)),
        )
        | (
            Some(Known::Array(table::layout::Format::Hdf5)),
            Some(Known::Array(table::layout::Format::Netcdf)),
        ) => Known::Array(table::layout::Format::Netcdf),
        (Some(a), Some(b)) if a == b || !a.alone() && !b.alone() => b,
        _ => {
            return Ok(Table::Refused(
                "the versions are in different formats".into(),
            ));
        }
    };
    if format.alone() {
        // Every worker reads for itself.
        let open = |which: bool| Ok(if which { new } else { old }.side()?.pair());
        let (sizes, room) = ((size(old), size(new)), (limits, TABLE));
        if let Known::Array(format) = format {
            let told = table::array::describe(format, sizes, &open, TABLE, report)?;
            return Ok(match told {
                Ok(()) => Table::Told,
                Err(why) => Table::Refused(why.into()),
            });
        }
        if format == Known::Feather {
            let told = table::feather::describe(sizes, &open, room, report)?;
            return Ok(match told {
                Ok(()) => Table::Told,
                Err(why) => Table::Refused(why),
            });
        }
        if format == Known::Spss {
            let told = table::spss::describe(sizes, &open, room, report)?;
            return Ok(match told {
                Ok(()) => Table::Told,
                Err(why) => Table::Refused(why),
            });
        }
        if format == Known::Rds {
            let told = table::r_table::describe(sizes, &open, room, report)?;
            return Ok(match told {
                Ok(()) => Table::Told,
                Err(why) => Table::Refused(why),
            });
        }
        return Ok(
            match table::parquet::describe(sizes, &open, room, report)? {
                true => Table::Told,
                false => Table::Refused("a Parquet footer cannot be read".into()),
            },
        );
    }
    let read = |side: &mut Side<'_>, size, which| {
        let layout = layout(side, size)?;
        Ok::<_, Error>(
            layout.map_err(|why| format!("the {which} is no table that diff can read: {why}")),
        )
    };
    let (a, b) = match (
        read(&mut was, size(old), "old version")?,
        read(now, size(new), "new version")?,
    ) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(why), _) | (_, Err(why)) => return Ok(Table::Refused(why)),
    };
    let (left, right) = (old, new);
    let (old, new) = ((&a, &mut was), (&b, now));
    let count = |which: bool, packed: &Packed, pages: &[Range<u64>]| {
        page_rows(limits, if which { right } else { left }, packed, pages)
    };
    let open = || sides(left, right);
    // Two chunks of each version.
    let cost = |(x, y): &Span| {
        let longest = left.longest(x).max(right.longest(y));
        left.store.pair_cost(longest)
    };
    let readers = table::diff::Readers {
        limits,
        open: &open,
        cost: &cost,
    };
    let room = (TABLE, most, Some(&readers));
    let told = packed::describe(old, new, ranges, room, &count, report)?;
    Ok(match told {
        Ok(()) => Table::Told,
        Err(why) => Table::Refused(why.to_string()),
    })
}

/// That a sheet was asked for of files that have none.
pub(crate) fn no_workbook() -> Error {
    Error::invalid("--sheet is for Excel workbooks, and this is none").named("no-workbook")
}

/// Some names, as a list for a person.
pub(super) fn listed(names: &[&String]) -> String {
    const MOST: usize = 5;
    let shown = names.iter().take(MOST);
    let mut all: Vec<_> = shown
        .map(|name| rows::show(name.as_bytes(), usize::MAX))
        .collect();
    if names.len() > MOST {
        all.push(format!("and {} more", group((names.len() - MOST) as u64)))
    }
    all.join(", ")
}

/// Describe two versions of an Excel workbook: the rows of one sheet, and which other
/// sheets differ. Other files can have the same first bytes as a workbook.
pub(super) fn workbook(
    old: &Source<'_>,
    new: &Source<'_>,
    limits: (usize, usize),
    report: &mut Report<'_>,
) -> Result<Table> {
    use table::excel::{self, Held, Opened};
    let opts = report.opts;
    let room = excel::room(limits.1);
    let books = crate::parallel::map(limits.0, &[false, true], |&which| {
        let source = if which { new } else { old };
        let file = (size(source), source.side()?.pair());
        excel::read(file, opts.sheet.as_deref(), true, room)
    });
    let mut books = books.into_iter();
    let mut next = || books.next().unwrap_or(Ok(Opened::Not));
    let (a, b) = match (next()?, next()?) {
        (Opened::Book(a), Opened::Book(b)) => (a, b),
        (Opened::Not, Opened::Not) if opts.sheet.is_some() => return Err(no_workbook()),
        (Opened::Not, Opened::Not) => return Ok(Table::Other { delimited: false }),
        (Opened::Refused(a), Opened::Refused(b)) if a == b => {
            return Ok(Table::Refused(a.into()));
        }
        (Opened::Refused(why), _) => {
            return Ok(Table::Refused(format!("the old version: {why}")));
        }
        (_, Opened::Refused(why)) => {
            return Ok(Table::Refused(format!("the new version: {why}")));
        }
        _ => {
            let why = "only one version is an Excel workbook";
            return Ok(Table::Refused(why.into()));
        }
    };
    let shown = |name: &str| rows::show(name.as_bytes(), usize::MAX);
    let mut notes = Vec::new();
    if a.name() != b.name() {
        let (old, new) = (shown(a.name()), shown(b.name()));
        notes.push(format!("sheet {old} is compared with sheet {new}"))
    } else if a.sheets.len() > 1 || b.sheets.len() > 1 {
        notes.push(format!("sheet: {}", shown(a.name())))
    }
    // What every sheet holds, the compared one as well, which may have another name in
    // the other version.
    let all = |book: &'_ excel::Book| {
        let mut all = book.others.clone();
        all.insert(book.name().into(), Some(id(b'B', &book.text)));
        all
    };
    let (was, is) = (all(&a), all(&b));
    let (mut differ, mut came, mut went) = (Vec::new(), Vec::new(), Vec::new());
    let names: BTreeSet<&String> = a.others.keys().chain(b.others.keys()).collect();
    for name in names {
        match (was.get(name), is.get(name)) {
            (None, _) => came.push(name),
            (_, None) => went.push(name),
            (Some(x), Some(y)) if x.is_some() && x == y => {}
            _ => differ.push(name),
        }
    }
    for (what, names) in [
        ("other sheets that differ", &differ),
        ("sheets that only the new version has", &came),
        ("sheets that only the old version has", &went),
    ] {
        if !names.is_empty() {
            notes.push(format!("{what}: {}", listed(names)))
        }
    }
    let rest = !(differ.is_empty() && came.is_empty() && went.is_empty());
    if !differ.is_empty() && !opts.json {
        notes.push("to compare another sheet: --sheet NAME".into())
    }
    let same = match rest {
        true => "no value of this sheet differs",
        false => "no value differs in any sheet; formulas, formats and charts are not compared",
    };
    let (x, y) = (Held(&a.text), Held(&b.text));
    let open = |which: bool| Ok(if which { y } else { x });
    let readers = table::diff::Readers {
        limits,
        open: &|| Ok((x, y)),
        cost: &|_| 0,
    };
    let sizes = (a.text.len() as u64, b.text.len() as u64);
    let book = table::csv::Workbook {
        formats: (a.format, b.format),
        notes: &notes,
        same,
    };
    let told = table::csv::tables(sizes, &open, (TABLE, &readers), Some(&book), report)?;
    Ok(match told {
        Ok(()) => Table::Told,
        Err(why) => Table::Refused(why),
    })
}

/// The layout of a table, or why there is none. That the file cannot be read, or that it
/// changed, is an error and no reason.
pub(super) fn layout(side: &mut Side<'_>, size: u64) -> Result<table::diff::Answer<Laid>> {
    let mut failed = None;
    let layout = Laid::open(size, |into, at| {
        let mut filled = 0;
        while filled < into.len() {
            let at = at + filled as u64;
            match Side::after(side, at, size) {
                Ok(part) => {
                    let n = part.len().min(into.len() - filled);
                    into[filled..filled + n].copy_from_slice(&part[..n]);
                    filled += n
                }
                Err(error) => {
                    failed = Some(error);
                    return Err(bad("the table cannot be read"));
                }
            }
        }
        Ok(())
    });
    match failed {
        Some(error) => Err(error),
        None => Ok(layout),
    }
}

/// Rows on each of these stretches of pages of a compressed table. None if there is a page
/// that is not understood.
fn page_rows(
    limits: (usize, usize),
    source: &Source<'_>,
    packed: &Packed,
    pages: &[Range<u64>],
) -> Result<Option<Vec<u64>>> {
    let mut counts = Some(Vec::with_capacity(pages.len()));
    // Stretches that share a chunk go to one worker, up to the size of its part.
    let mut parts = Vec::new();
    let (mut from, mut size) = (0, 0);
    for (n, stretch) in pages.iter().enumerate() {
        let bytes = packed.bytes(stretch);
        size += bytes.end - bytes.start;
        if size >= PART || n + 1 == pages.len() {
            parts.push(from..n + 1);
            (from, size) = (n + 1, 0)
        }
    }
    crate::parallel::ordered(
        limits,
        |part: &Range<usize>| {
            let stretches = pages[part.clone()].iter();
            let longest = stretches.map(|pages| source.longest(&packed.bytes(pages)));
            let longest = longest.max().unwrap_or(0);
            source.store.cost(longest) + crate::buffer::footprint(longest)
        },
        |part: Range<usize>| {
            let mut side = source.side()?;
            let stretches = pages[part].iter();
            stretches
                .map(|pages| packed.count(&mut side, pages.clone()))
                .collect::<Result<Option<Vec<_>>>>()
        },
        |part: Option<Vec<u64>>| {
            counts = counts.take().zip(part).map(|(mut counts, part)| {
                counts.extend(part);
                counts
            });
            Ok(())
        },
        |push| parts.into_iter().try_for_each(push),
    )?;
    Ok(counts)
}

/// The rows that differ in one file, or None if the file is not lines of text. `ranges` are
/// the places where its chunks differ. `now` reads the new version.
pub(super) fn rows_of(
    limits: (usize, usize),
    old: &Source<'_>,
    new: &Source<'_>,
    mut now: Side<'_>,
    ranges: &[Span],
    opts: &DiffOptions,
) -> Result<Option<(Tally, Kept, Form)>> {
    let frame = &rows::FRAME;
    // The first two lines tell how the fields of a row are separated and what they are
    // called.
    let first = |side: &mut Side<'_>, size: u64| -> Result<Vec<u8>> {
        let mut lines = Vec::new();
        let most = size.min(frame.most as u64);
        let mut ends = 0;
        while (lines.len() as u64) < most && ends < 2 {
            let part = Side::after(side, lines.len() as u64, most)?;
            let mut taken = part.len();
            for (n, _) in part.iter().enumerate().filter(|(_, b)| **b == b'\n') {
                ends += 1;
                if ends == 2 {
                    taken = n + 1;
                    break;
                }
            }
            lines.extend_from_slice(&part[..taken]);
        }
        Ok(lines)
    };
    let start = first(&mut now, size(new))?;
    drop(now);
    // They are the same in both versions unless those differ from the start.
    let before = match ranges.first() {
        Some((x, _)) if x.start == 0 || x.start < start.len() as u64 => {
            first(&mut old.side()?, size(old))?
        }
        _ => start.clone(),
    };
    let wanted: Vec<_> = opts.changed_in.iter().chain(&opts.columns).collect();
    let form = Form::read(&before, &start, &wanted);
    // Bytes of the line that names the columns.
    let head = |start: &[u8]| match start.iter().position(|&b| b == b'\n') {
        Some(end) if !form.names.0.is_empty() => end as u64 + 1,
        _ => 0,
    };
    let (was_head, now_head) = (head(&before), head(&start));
    // A zero byte where the versions first differ: this is no text, and nothing else of
    // the file needs to be read to know it.
    if let Some((x, y)) = ranges.first() {
        let (source, range) = if y.is_empty() { (old, x) } else { (new, y) };
        if !range.is_empty() {
            let mut side = source.side()?;
            let bytes = Side::after(&mut side, range.start, range.end)?;
            if bytes[..bytes.len().min(64 << 10)].contains(&0) {
                return Ok(None);
            }
        }
    }
    let sizes = (size(old), size(new));
    if let Some(shared) = &form.shared {
        // After columns were only renamed, all else is often the same.
        let (x, y) = (was_head..sizes.0, now_head..sizes.1);
        let len = x.end - x.start;
        if shared.still
            && !form.open()
            && len == y.end - y.start
            && rows::lead(&mut old.side()?.pair(), &mut new.side()?.pair(), x, y)? == len
        {
            return Ok(Some((Tally::default(), Kept::default(), form)));
        }
        // Equal chunks may hold other values where columns moved, and quotes anywhere in
        // the file tell whether lines are rows. So every line is compared.
        let whole = [(0..sizes.0, 0..sizes.1)];
        match lines_of(limits, old, new, &whole, &form, &form.pick(opts))? {
            (Walk::Done, mut tally, kept) => {
                settle(&mut tally, sizes, (was_head, now_head));
                return Ok(Some((tally, kept, form)));
            }
            (Walk::Open, ..) => {}
            _ => return Ok(None),
        }
    }
    let form = match form.shared {
        Some(_) => form.quoted(),
        None => form,
    };
    match lines_of(limits, old, new, ranges, &form, &form.pick(opts))? {
        (Walk::Done, mut tally, kept) => {
            settle(&mut tally, sizes, (was_head, now_head));
            Ok(Some((tally, kept, form)))
        }
        _ => Ok(None),
    }
}
