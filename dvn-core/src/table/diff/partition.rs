//! Split long stretches at matching rows. A worker compares nearby parts
//! together, so it can reuse the chunks they share.
use super::{Columns, Crew, Tables, Tally, compare::NOTES, walk::steps};
use crate::{
    Result,
    diff::Span,
    guide::{self, Ask, Notes},
    list::Kept,
};
use std::ops::Range;

/// Bytes of a part that is compared on its own, and how far from where they are expected
/// its first rows are looked for.
pub(super) const STRIDE: usize = 8 << 20;
const REACH: usize = 256 << 10;

/// Rows that are looked for to find a cut.
pub(super) const NEEDLE: u64 = 24;

/// From the start of the first of these parts to the end of the last one.
fn hull(parts: &[Span]) -> Span {
    match (parts.first(), parts.last()) {
        (Some(a), Some(b)) => (a.0.start..b.0.end, a.1.start..b.1.end),
        _ => (0..0, 0..0),
    }
}

/// Both workers that sample rows and workers that read keys ask for
/// just one side of a comparison.
impl Crew<'_> {
    pub(super) fn side_cost(&self, rows: &Range<u64>, new: bool) -> usize {
        let span = if new {
            (0..0, rows.clone())
        } else {
            (rows.clone(), 0..0)
        };
        (self.cost)(&span)
    }
}

pub(super) fn batches(rows: Range<u64>, size: u64) -> impl Iterator<Item = Range<u64>> {
    let end = rows.end;
    rows.step_by(size as usize)
        .map(move |at| at..end.min(at.saturating_add(size)))
}

struct Windows {
    width: usize,
    most: usize,
    stride: u64,
    reach: u64,
}

impl Windows {
    fn cost(&self, crew: &Crew<'_>, parts: &[Span]) -> usize {
        let all = hull(parts);
        let old = all.0.end - all.0.start;
        let new = all.1.end - all.1.start;
        let rows = old.max(new).min(self.most as u64) as usize;
        // Only two long sides may need a search across all their rows.
        let search = if old.min(new) > self.most as u64 {
            guide::MEMORY
        } else {
            0
        };
        (crew.cost)(&all) + 2 * rows * (self.width + NOTES) + search
    }

    /// Emit neighbouring parts together. Return the first stretch for
    /// which a short search could not find a place to cut.
    fn divide(
        &self,
        tables: &mut Tables<'_>,
        known: Vec<Span>,
        parts: &mut impl Iterator<Item = Span>,
        push: &mut dyn FnMut(Vec<Span>) -> Result<()>,
    ) -> Result<Option<Span>> {
        let mut near: Vec<Span> = Vec::new();
        let mut add = |part: Span| {
            if let Some(first) = near.first()
                && (part.0.end - first.0.start > self.stride
                    || part.1.end - first.1.start > self.stride)
            {
                push(std::mem::take(&mut near))?;
            }
            near.push(part);
            Ok(())
        };
        for part in known {
            add(part)?;
        }
        let mut lost = None;
        for part in parts {
            lost = tables.cut(part, (self.stride, self.reach), &mut add)?;
            if lost.is_some() {
                break;
            }
        }
        if !near.is_empty() {
            push(near)?;
        }
        Ok(lost)
    }

    /// Sample both versions in file order when a short search failed.
    fn sample(
        &self,
        crew: &Crew<'_>,
        columns: &Columns,
        part: &Span,
        ask: &Ask,
        sound: &mut bool,
    ) -> Result<(Notes, Notes)> {
        let mut notes = (Notes::new(ask), Notes::new(ask));
        crate::parallel::ordered(
            crew.limits,
            |(rows, second): &(Range<u64>, bool)| {
                let len = (rows.end - rows.start).min(self.most as u64) as usize;
                crew.side_cost(rows, *second) + len * self.width + ask.cost()
            },
            |(rows, second): (Range<u64>, bool)| {
                let mut found = None;
                (crew.run)(&mut |old, new| {
                    let mut tables = Tables { old, new, columns };
                    found = tables.note(rows.clone(), self.most, second, ask)?;
                    Ok(found.is_some())
                })?;
                Ok((found, second))
            },
            |(found, second)| {
                if let Some(found) = found {
                    if second { &mut notes.1 } else { &mut notes.0 }.join(found)
                } else {
                    *sound = false;
                }
                Ok(())
            },
            |push| {
                for (range, second) in [(&part.0, false), (&part.1, true)] {
                    for rows in batches(range.clone(), self.stride / 2) {
                        push((rows, second))?
                    }
                }
                Ok(())
            },
        )?;
        Ok(notes)
    }
}

/// The choice of parts depends on the data and the window, never on
/// the number of workers. Join their answers in the same order.
pub(super) fn compare(
    tables: &mut Tables<'_>,
    parts: Vec<Span>,
    most: usize,
    crew: &Crew<'_>,
    tally: &mut Tally<'_>,
    kept: &mut Kept,
) -> Result<bool> {
    let columns = tables.columns;
    let pick = tally.pick;
    let width = tables.old.width().max(tables.new.width());
    let windows = Windows {
        width,
        most,
        stride: ((STRIDE / width) as u64).max(2 * NEEDLE),
        reach: ((REACH / width) as u64).max(NEEDLE),
    };
    let mut parts = parts.into_iter();
    let mut known = Vec::new();
    let mut by = Vec::new();
    let mut sound = true;
    loop {
        let mut lost = None;
        crate::parallel::ordered(
            crew.limits,
            |parts: &Vec<Span>| windows.cost(crew, parts),
            |parts: Vec<Span>| {
                let mut tally = Tally::new(columns.shared.len(), pick);
                let sound = (crew.run)(&mut |old, new| {
                    let mut tables = Tables { old, new, columns };
                    let mut sound = true;
                    for part in &parts {
                        sound = sound && tables.walk(part.clone(), (most, &by), &mut tally)?
                    }
                    tally.marked = (tables.old.marked(), tables.new.marked());
                    Ok(sound)
                })?;
                Ok((sound, tally))
            },
            |(good, part)| {
                sound &= good;
                tally.join(part, kept)
            },
            |push| {
                lost = windows.divide(tables, known, &mut parts, push)?;
                Ok(())
            },
        )?;
        let Some(part) = lost.filter(|_| sound) else {
            return Ok(sound);
        };
        let (cuts, found) = guide::cuts(
            (&part.0, &part.1),
            columns.shared.len(),
            steps(most, windows.stride),
            |ask| windows.sample(crew, columns, &part, ask, &mut sound),
        )?;
        if !found.is_empty() {
            by = found
        }
        known = guide::parts(part, cuts).collect();
    }
}
