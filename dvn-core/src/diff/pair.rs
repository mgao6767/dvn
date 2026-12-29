use super::{
    Edits, Pair, Source, Span,
    align::{NUMBERED, gaps},
    lines::breaks,
    offsets,
    options::{DiffOptions, Outcome},
    refine_all,
    source::{sides, size},
    tables::{TABLE, Table, rows_of, table_of},
};
use crate::{
    Error, Limits, Profile, Result,
    format::*,
    found::{DiffItem, Items, Sink, Written},
    json,
    model::Manifest,
    pack::Store,
    pages,
    paint::Paint,
    report::{Head, Names, Report, Summary},
    rows::{self, group},
    table::{self, show::Look},
};
use std::{
    collections::BTreeSet,
    fs,
    io::Write,
    ops::{ControlFlow, Range},
    path::{Path, PathBuf},
    sync::Arc,
};

impl Pair<'_> {
    pub(super) fn whole(old: Manifest, new: Manifest) -> pages::Changes {
        pages::Changes {
            old_size: old.size,
            new_size: new.size,
            regions: vec![pages::Region { start: 0, old, new }],
        }
    }
    /// Only storage views need to collect and count the new chunks.
    pub(super) fn compare(
        &self,
        report: &mut Report<'_>,
        limits: (usize, usize),
        counts: impl FnOnce(&BTreeSet<Id>) -> Result<(usize, Option<usize>)>,
    ) -> Result<()> {
        if self.not_held.is_some() {
            return report.absent();
        }
        let plain = report.opts.plain();
        let (ranges, ids) = self.unmatched(!plain);
        if plain {
            self.table(report, &ranges, limits)
        } else {
            self.figures(report, &ranges, counts(&ids)?, limits)
        }
    }

    /// What to say about it, and where.
    pub(super) fn report<'b>(
        &self,
        opts: &'b DiffOptions,
        names: &'b mut Names,
        out: &'b mut dyn Sink<DiffItem>,
    ) -> Report<'b> {
        Report {
            out,
            opts,
            look: Look {
                width: opts.width,
                color: opts.color,
            },
            head: Head {
                kind: self.kind,
                names: (self.names.0.map(str::to_string), self.names.1.to_string()),
                ids: self.ids,
                profiles: self.profiles,
                sizes: (self.changes.old_size, self.changes.new_size),
                not_held: self.not_held,
            },
            names,
            partial: false,
            refused: None,
            room: 0,
        }
    }
    /// The ranges without an equal chunk on the other side, and the new chunks in them.
    fn unmatched(&self, collect: bool) -> (Vec<Span>, BTreeSet<Id>) {
        let mut ranges = Vec::new();
        let mut ids = BTreeSet::new();
        for pages::Region { start, old, new } in &self.changes.regions {
            let (old_offsets, new_offsets) = (offsets(old), offsets(new));
            for (x, y) in gaps(&old.chunks, &new.chunks) {
                if collect {
                    ids.extend(new.chunks[y.clone()].iter().map(|(i, _)| *i));
                }
                ranges.push((
                    start + old_offsets[x.start]..start + old_offsets[x.end],
                    start + new_offsets[y.start]..start + new_offsets[y.end],
                ))
            }
        }
        (ranges, ids)
    }
    /// Both versions, and what is left of the memory for those who read them.
    fn sources(&self, limits: (usize, usize)) -> (Source<'_>, Source<'_>, (usize, usize)) {
        let store = self.store.expect("content is only read with a store");
        let (recent, limits) = store.versions(limits);
        let recent = Arc::new(recent);
        let pages::Region { old, new, .. } = &self.changes.regions[0];
        (
            Source::new(old, store, self.places.0.clone(), recent.clone()),
            Source::new(new, store, self.places.1.clone(), recent),
            limits,
        )
    }
    /// The rows that differ.
    fn table(
        &self,
        report: &mut Report<'_>,
        ranges: &[Span],
        limits: (usize, usize),
    ) -> Result<()> {
        let opts = report.opts;
        let mut summary = Summary {
            compared: "none",
            ..Summary::default()
        };
        if self.kind != "modified" {
            return report.begin(&summary, &[], (0, 0));
        }
        let (left, right, limits) = self.sources(limits);
        report.room = limits.1;
        let mut now = right.side()?.pair();
        let most = match opts.numbers || opts.json {
            true => u64::MAX,
            false => NUMBERED,
        };
        let why = match table_of(&left, &right, &mut now, ranges, (limits, most), report)? {
            Table::Told => return Ok(()),
            Table::Refused(why) => why,
            Table::Other { delimited } => 'text: {
                let sizes = (size(&left), size(&right));
                let records = opts.pairs()
                    || delimited
                        && rows::multiline(&mut left.side()?.pair(), &mut now, sizes, ranges)?;
                if records {
                    let open = |new: bool| Ok(if new { &right } else { &left }.side()?.pair());
                    let readers = table::diff::Readers {
                        limits,
                        open: &|| sides(&left, &right),
                        cost: &|(x, y)| {
                            let longest = left.longest(x).max(right.longest(y));
                            left.store.pair_cost(longest)
                        },
                    };
                    match table::csv::describe(sizes, &open, (TABLE, &readers), report)? {
                        Ok(()) => return Ok(()),
                        Err(why) if opts.pairs() => break 'text why,
                        // A broken quote or an uneven file. Show the lines as they stand.
                        Err(_) => {}
                    }
                }
                match rows_of(limits, &left, &right, now, ranges, opts)? {
                    Some((tally, kept, form)) => {
                        let again = rows::Again {
                            limits,
                            open: &|| sides(&left, &right),
                            cost: &|(x, y)| {
                                let longest = left.longest(x).max(right.longest(y));
                                left.store.pair_cost(longest)
                            },
                            breaks: &|from, places| breaks(limits, &right, from, places),
                            most,
                        };
                        return rows::print(report, &again, (tally, kept), &form);
                    }
                    None => "the file is not lines of text".into(),
                }
            }
        };
        let why = report.refused.take().unwrap_or(why);
        let old: u64 = ranges.iter().map(|(x, _)| x.end - x.start).sum();
        let new: u64 = ranges.iter().map(|(_, y)| y.end - y.start).sum();
        summary.compared = "bytes";
        summary.told = format!("bytes: {} replaced by {}", group(old), group(new));
        summary.notes = vec![format!("rows are not compared: {why}")];
        if !opts.json {
            summary.notes.push("to list the edits: --bytes".into())
        }
        report.begin(&summary, &[], (0, 0))
    }
    /// The views of bytes and chunks. `counts` are new chunks that the old side lacks, and
    /// those that the repository lacks, if there is one.
    fn figures(
        &self,
        report: &mut Report<'_>,
        ranges: &[Span],
        (absent, misses): (usize, Option<usize>),
        limits: (usize, usize),
    ) -> Result<()> {
        let opts = report.opts;
        let limit = usize::try_from(opts.most()).unwrap_or(usize::MAX);
        let (old_size, new_size) = (self.changes.old_size, self.changes.new_size);
        let old_un: u64 = ranges.iter().map(|(x, _)| x.end - x.start).sum();
        let new_un: u64 = ranges.iter().map(|(_, y)| y.end - y.start).sum();
        let reused = old_size - old_un;
        let mut line = report.object();
        if opts.json {
            line.number("aligned_reused_bytes", reused)
                .number("old_unmatched_bytes", old_un)
                .number("new_unmatched_bytes", new_un)
                .number("objects_absent_from_old", absent as u64);
            if let Some(misses) = misses {
                line.number("repository_misses", misses as u64);
            }
        } else {
            let mut told = format!(
                "{} -> {} bytes, {} unchanged, {} replaced by {}, {} chunk{} not in the old version",
                group(old_size),
                group(new_size),
                group(reused),
                group(old_un),
                group(new_un),
                group(absent as u64),
                if absent == 1 { "" } else { "s" }
            );
            if let Some(misses) = misses {
                told.push_str(&format!(", {} not stored yet", group(misses as u64)))
            }
            report.title(&told)?
        }
        let range = |r: &Range<u64>| format!("[{},{}]", r.start, r.end);
        let both = |(x, y): &Span| format!("{{\"old\":{},\"new\":{}}}", range(x), range(y));
        // Say how much of a list is missing.
        let more = |out: &mut dyn Write, shown: usize, what: &str| {
            let line = format!(
                "first {} {what} shown. More: --limit N",
                group(shown as u64)
            );
            writeln!(out, "  {}", Paint(opts.color).soft(&line))
        };
        if opts.regions {
            let shown = &ranges[..ranges.len().min(limit)];
            let truncated = shown.len() < ranges.len();
            report.partial |= truncated;
            if opts.json {
                line.raw("regions", &json::list(shown.iter().map(both)))
                    .flag("regions_truncated", truncated);
            } else {
                for (x, y) in shown {
                    writeln!(
                        report.out,
                        "  old [{}, {}) new [{}, {})",
                        x.start, x.end, y.start, y.end
                    )?
                }
                if truncated {
                    let of = format!("of {} regions", group(ranges.len() as u64));
                    more(report.out, shown.len(), &of)?
                }
            }
        }
        if opts.bytes {
            let (left, right, limits) = self.sources(limits);
            let edits = refine_all(limits, &left, &right, ranges, limit)?;
            // Without shifted content both views describe the same bytes.
            let in_place = ranges.iter().all(|(x, y)| x == y);
            let mut moved = Edits::default();
            if !in_place {
                let common = old_size.min(new_size);
                moved = refine_all(limits, &left, &right, &[(0..common, 0..common)], limit)?;
                if old_size != new_size {
                    let tail = common..old_size.max(new_size);
                    moved.push((tail.clone(), tail), limit)
                }
            }
            let details = if in_place { &edits } else { &moved };
            report.partial |= details.truncated || edits.truncated;
            if opts.json {
                let places = details.spans.iter().map(|(r, _)| range(r));
                line.number("positional_bytes_changed", details.old)
                    .raw("positional_ranges", &json::list(places))
                    .flag("positional_ranges_truncated", details.truncated)
                    .number("edited_old_bytes", edits.old)
                    .number("edited_new_bytes", edits.new)
                    .raw("byte_edits", &json::list(edits.spans.iter().map(both)))
                    .flag("byte_edits_truncated", edits.truncated);
            } else {
                let out = &mut *report.out;
                writeln!(out, "  positional_bytes_changed {}", details.old)?;
                for (r, _) in &details.spans {
                    writeln!(out, "  positional [{}, {})", r.start, r.end)?
                }
                if details.truncated {
                    more(out, details.spans.len(), "ranges")?
                }
                writeln!(out, "  edited_bytes {} -> {}", edits.old, edits.new)?;
                if !in_place {
                    for (x, y) in &edits.spans {
                        writeln!(
                            out,
                            "  edit old [{}, {}) new [{}, {})",
                            x.start, x.end, y.start, y.end
                        )?
                    }
                    if edits.truncated {
                        more(out, edits.spans.len(), "edits")?
                    }
                }
            }
        }
        if opts.json {
            writeln!(report.out, "{}", line.line())?
        }
        Ok(())
    }
}

/// Compare two files that are not stored, by their paths. No repository is needed. The
/// result tells whether they differ.
pub fn diff_files(
    old: &Path,
    new: &Path,
    limits: Limits,
    opts: &DiffOptions,
    out: impl Write,
) -> Result<Outcome> {
    files(old, new, limits, opts, &mut Written(out))
}

/// The same as data, one file and then one row after another. The options for how it is
/// written are left aside. Break ends the work with an error of the kind `Cancelled`.
pub fn diff_files_items(
    old: &Path,
    new: &Path,
    limits: Limits,
    opts: &DiffOptions,
    each: impl FnMut(DiffItem) -> ControlFlow<()>,
) -> Result<Outcome> {
    files(old, new, limits, &opts.items()?, &mut Items(each))
}
pub(super) fn files(
    old: &Path,
    new: &Path,
    limits: Limits,
    opts: &DiffOptions,
    out: &mut dyn Sink<DiffItem>,
) -> Result<Outcome> {
    opts.check()?;
    let limits = limits.check()?;
    limits.apply(false);
    let shares = limits.reading();
    // Nothing is in this store. It says how much memory reading takes.
    let store = Store::load(Path::new(""), &[], Profile::Gear, false)?.limited(limits);
    let read = |path: &Path| {
        let name = path.display();
        let named = |e: Error| {
            e.told(|message| format!("{name}: {message}"))
                .about(name.to_string())
        };
        // Links are followed, since these are names that a person gave.
        let full = fs::canonicalize(path).map_err(|e| named(e.into()))?;
        let (true, Some(dir), Some(file)) = (full.is_file(), full.parent(), full.file_name())
        else {
            return Err(named(Error::invalid("this is no file").named("not-a-file")));
        };
        let file = file.to_str().ok_or_else(|| {
            named(Error::invalid("the name is not UTF-8").named("unsupported-path"))
        })?;
        let read = super::working::Read::file(dir, file, Profile::Gear, shares.both(), None, false)
            .map_err(named)?;
        Ok(((read.manifest, read.id), full))
    };
    let ((a, was), (b, now)) = (read(old)?, read(new)?);
    let names = (old.display().to_string(), new.display().to_string());
    two(
        (&names.0, &names.1),
        (a, b),
        (Some(was), Some(now)),
        &store,
        opts,
        shares.both(),
        out,
    )
}

/// Compare two files that need not be versions of each other.
pub(super) fn two(
    (old_name, new_name): (&str, &str),
    ((old, old_id), (new, new_id)): ((Manifest, Id), (Manifest, Id)),
    places: (Option<PathBuf>, Option<PathBuf>),
    store: &Store,
    opts: &DiffOptions,
    limits: (usize, usize),
    out: &mut dyn Sink<DiffItem>,
) -> Result<Outcome> {
    let mut outcome = Outcome {
        compared: 1,
        different: u64::from(old.chunks != new.chunks),
        complete: true,
    };
    let mut seen = Names::default();
    if outcome.different != 0 {
        let pair = Pair {
            kind: "modified",
            names: (Some(old_name), new_name),
            ids: (Some(old_id), Some(new_id)),
            profiles: (Profile::Gear, Profile::Gear),
            changes: Pair::whole(old, new),
            places,
            store: Some(store),
            not_held: None,
        };
        let mut report = pair.report(opts, &mut seen, out);
        pair.compare(&mut report, limits, |ids| {
            let old = &pair.changes.regions[0].old;
            let mut known: Vec<_> = old.chunks.iter().map(|c| c.0).collect();
            known.sort_unstable();
            let absent = ids.iter().filter(|i| known.binary_search(i).is_err());
            Ok((absent.count(), None))
        })?;
        outcome.complete = !report.partial
    }
    seen.check(opts)?;
    let show = |name: &str| rows::show(name.as_bytes(), usize::MAX);
    let same = format!("{} and {}", show(old_name), show(new_name));
    outcome.finish(opts, &same, out)?;
    Ok(outcome)
}
