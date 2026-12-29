use super::{
    Side, Source, Span,
    source::{PART, sides, size},
};
use crate::guide;
use crate::{
    Result,
    guide::Notes,
    list::{Kept, Pick},
    report::PAGE,
    rows::{self, Form, Job, Tally, Text, Walk},
};
use std::{
    ops::Range,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

/// Tell whether these are all rows of files of these sizes, whose first lines take so many
/// bytes if they hold names.
pub(super) fn settle(tally: &mut Tally, sizes: (u64, u64), heads: (u64, u64)) {
    let rows = (sizes.0 - tally.bytes.0, sizes.1 - tally.bytes.1);
    tally.all = rows == heads
}

/// The lines that differ within these ranges, and how the comparison ended. The lines count
/// only if it was done.
pub(super) fn lines_of(
    limits: (usize, usize),
    old: &Source<'_>,
    new: &Source<'_>,
    ranges: &[Span],
    form: &Form,
    pick: &Pick,
) -> Result<(Walk, Tally, Kept)> {
    let frame = &rows::FRAME;
    let (comma, shared) = (form.comma, form.shared.as_ref());
    // Each range is widened to whole lines by the worker that compares it. Where a line
    // reaches from one range into the next, all of them are widened beforehand instead.
    for settled in [false, true] {
        let ranges = match settled {
            true => match rows::settle(&mut old.side()?, ranges, size(old), frame)? {
                Some(spans) => spans,
                None => return Ok((Walk::NotText, Tally::default(), Kept::default())),
            },
            false => ranges.to_vec(),
        };
        // The first job, in the order of the file, that did not end well decides. Jobs
        // after it are skipped, so the answer never depends on which worker was first.
        let first = AtomicU64::new(u64::MAX);
        let mut verdict = Walk::Done;
        let (mut tally, mut kept) = (Tally::default(), Kept::default());
        // Parts that are known, the range that is planned after them, and jobs so far.
        let (mut parts, mut next, mut n) = (Vec::new(), 0, 0);
        let mut by = Vec::new();
        loop {
            let mut lost = None;
            // The shared columns of each line are held once more.
            let copies = if shared.is_some() { 3 } else { 2 };
            // Few comparisons need long windows or search all lines, so memory for that is
            // taken when it is needed.
            let more = copies * 2 * frame.most + guide::MEMORY;
            crate::parallel::ordered_growing(
                limits,
                more,
                |(_, ((x, y), _)): &(u64, Job)| {
                    // A range is widened to whole lines, into the chunks next to it.
                    let wide = |r: &Range<u64>| r.start.saturating_sub(1)..r.end + 1;
                    let longest = old.longest(&wide(x)).max(new.longest(&wide(y)));
                    // Two chunks of each side, and two windows with what is noted about
                    // their lines.
                    let bytes = (x.end - x.start + y.end - y.start) as usize;
                    let windows = bytes.min(2 * frame.near);
                    // Where all changes are listed, there may be one for every two bytes.
                    let list = match pick.most <= PAGE {
                        true => 0,
                        false => (4 * bytes).min(crate::list::HELD),
                    };
                    old.store.pair_cost(longest) + copies * windows + list
                },
                |(n, job): (u64, Job), spare| {
                    let mut part = Tally::default();
                    if n > first.load(Relaxed) {
                        return Ok((part, Walk::Done));
                    }
                    let (mut a, mut b) = sides(old, new)?;
                    let mut take = |row: rows::Row<'_>| part.take(row, form, pick);
                    let with = (frame, &by[..], spare);
                    let end = rows::walk(&mut a, &mut b, job, comma, shared, with, &mut take)?;
                    if end != Walk::Done {
                        first.fetch_min(n, Relaxed);
                    }
                    Ok((part, end))
                },
                |(part, end)| {
                    if verdict == Walk::Done {
                        match end {
                            Walk::Done => tally.join(part, pick, &mut kept)?,
                            end => verdict = end,
                        }
                    }
                    Ok(())
                },
                |push| {
                    // Long ranges are cut into parts, which are compared side by side.
                    let (mut a, mut b) = (old.side()?.pair(), new.side()?.pair());
                    let mut push = |job| {
                        if first.load(Relaxed) != u64::MAX {
                            return Ok(());
                        }
                        n += 1;
                        push((n - 1, job))
                    };
                    parts.drain(..).try_for_each(&mut push)?;
                    let ranges = (&ranges[..], next, size(old));
                    lost = rows::plan(&mut a, &mut b, ranges, settled, comma, shared, frame, push)?;
                    Ok(())
                },
            )?;
            // Where the versions lost each other, both are searched for equal rows.
            match lost {
                Some((after, job)) if verdict == Walk::Done => {
                    let (cuts, known) = guide(limits, old, new, &job, form)?;
                    if !known.is_empty() {
                        by = known
                    }
                    parts = rows::guided(job, cuts).collect();
                    next = after
                }
                _ => break,
            }
        }
        match verdict {
            Walk::Stuck => {}
            end => return Ok((end, tally, kept)),
        }
    }
    // Ranges of whole lines cannot be stuck.
    Ok((Walk::NotText, Tally::default(), Kept::default()))
}

/// Places in a long range where rows of both versions belong together.
pub(super) fn guide(
    limits: (usize, usize),
    old: &Source<'_>,
    new: &Source<'_>,
    job: &Job,
    form: &Form,
) -> Result<guide::Cuts> {
    /// Bytes that one worker reads at a time.
    const PIECE: u64 = 4 << 20;
    let frame = &rows::FRAME;
    let ((x, y), _) = job;
    let columns = (form.comma, form.shared.as_ref());
    let read = rows::reading(&mut old.side()?, &mut new.side()?, job, columns, frame)?;
    guide::cuts((x, y), read.0.width(), rows::steps(frame), |ask| {
        let mut notes = (Notes::new(ask), Notes::new(ask));
        let side = |second: bool| {
            if second {
                (new, &read.1)
            } else {
                (old, &read.0)
            }
        };
        crate::parallel::ordered(
            limits,
            |(second, piece): &(bool, rows::Piece)| {
                let source = side(*second).0;
                let longest = source.longest(&piece.reach());
                source.store.pair_cost(longest) + ask.cost()
            },
            |(second, piece): (bool, rows::Piece)| {
                let (source, reading) = side(second);
                let found = rows::note(&mut source.side()?.pair(), &piece, reading, ask, frame)?;
                Ok((second, found))
            },
            |(second, found)| {
                if second { &mut notes.1 } else { &mut notes.0 }.join(found);
                Ok(())
            },
            |push| {
                for (second, range) in [(false, x), (true, y)] {
                    for piece in rows::pieces(range, rows::starts(job), PIECE) {
                        push((second, piece))?
                    }
                }
                Ok(())
            },
        )?;
        Ok(notes)
    })
}

/// Line breaks between `from` and each of the places, which ascend and are not before it.
pub(super) fn breaks(
    limits: (usize, usize),
    source: &Source<'_>,
    from: u64,
    places: &[u64],
) -> Result<Vec<u64>> {
    let mut counts = Vec::with_capacity(places.len());
    counts.resize(places.partition_point(|&p| p <= from), 0);
    let end = places.last().copied().unwrap_or(0);
    let mut before = 0;
    crate::parallel::ordered(
        limits,
        |range: &Range<u64>| {
            let longest = source.longest(range);
            source.store.cost(longest) + crate::buffer::footprint(longest)
        },
        |range: Range<u64>| {
            let mut side = source.side()?;
            let (mut at, mut found) = (range.start, 0);
            let mut count = |to: u64| -> Result<u64> {
                while at < to {
                    let bytes = Side::after(&mut side, at, to)?;
                    found += memchr::memchr_iter(b'\n', bytes).count() as u64;
                    at += bytes.len() as u64;
                }
                Ok(found)
            };
            let inside = places.partition_point(|&p| p <= range.start)
                ..places.partition_point(|&p| p <= range.end);
            let at_places = places[inside]
                .iter()
                .map(|&place| count(place))
                .collect::<Result<Vec<_>>>()?;
            Ok((at_places, count(range.end)?))
        },
        |(at_places, all): (Vec<u64>, u64)| {
            counts.extend(at_places.into_iter().map(|n| before + n));
            before += all;
            Ok(())
        },
        |push| {
            (from..end)
                .step_by(PART as usize)
                .try_for_each(|at| push(at..end.min(at + PART)))
        },
    )?;
    Ok(counts)
}
