//! Read only changed pairs, in file order on each side. Report them
//! with additions in new row order, then removals in old row order.
use super::super::{Mark, Rows, Tables, Tally, Window};
use super::{BATCH, NONE, Position, Runs};
use crate::Result;

/// Rows that are not wanted are read along between those that are, if they are this few.
const NEAR: u64 = 64;

/// Read these rows, which ascend, and hand over each with its place in the list.
pub(super) fn gather(
    from: &mut dyn Rows,
    rows: &[u64],
    most: usize,
    mut each: impl FnMut(usize, &[u8]),
) -> Result<bool> {
    let mut window = Window::new(from.width());
    let mut i = 0;
    while i < rows.len() {
        crate::watch::check()?;
        let first = rows[i];
        let mut end = i + 1;
        while end < rows.len()
            && rows[end] - first < most as u64
            && rows[end] - rows[end - 1] <= NEAR
        {
            end += 1
        }
        if !from.read(first..rows[end - 1] + 1, &mut window.bytes)? {
            return Ok(false);
        }
        for (n, row) in rows.iter().enumerate().take(end).skip(i) {
            each(n, window.row((row - first) as usize))
        }
        i = end
    }
    Ok(true)
}

impl Position {
    fn count_unpaired(self, tally: &mut Tally<'_>) -> bool {
        if self.new == NONE {
            tally.removed += 1;
            tally.keep(Mark::Removed, (u64::from(self.old), 0), |_| false);
        } else if self.old == NONE {
            tally.added += 1;
            tally.keep(Mark::Added, (0, u64::from(self.new)), |_| false);
        } else {
            return false;
        }
        true
    }
}

impl Runs<Position> {
    /// A summary can count additions and removals in key order.
    /// Shared rows still need file order to detect moves.
    pub(super) fn record(&mut self, pair: Position, tally: &mut Tally<'_>) -> Result<()> {
        if tally.pick.counts_only() && pair.count_unpaired(tally) {
            return Ok(());
        }
        self.push(pair)
    }

    pub(super) fn count(
        self,
        tables: &mut Tables<'_>,
        room: usize,
        most: usize,
        tally: &mut Tally<'_>,
    ) -> Result<bool> {
        let widths = (tables.old.width(), tables.new.width());
        let batch = (room / 2 / (widths.0 + widths.1 + 64)).clamp(1, BATCH);
        let mut pending = Vec::new();
        let mut last = None;
        let mut sound = true;
        self.sorted(|pair| {
            if pair.new != NONE && pair.old != NONE {
                // Additions and removals do not change the relative
                // order of the rows the versions have in common.
                tally.moved |= last.is_some_and(|old| old > pair.old);
                last = Some(pair.old);
                if !pair.changed {
                    return Ok(());
                }
            }
            pending.push(pair);
            if pending.len() == batch {
                sound = sound && count(tables, &pending, most, tally)?;
                pending.clear();
            }
            Ok(())
        })?;
        sound = sound && count(tables, &pending, most, tally)?;
        tally.marked = (tables.old.marked(), tables.new.marked());
        Ok(sound)
    }
}

/// Read changed rows in file order on both sides. Put the old bytes
/// alongside the corresponding new rows before counting the batch.
fn count(
    tables: &mut Tables<'_>,
    pending: &[Position],
    most: usize,
    tally: &mut Tally<'_>,
) -> Result<bool> {
    let widths = (tables.old.width(), tables.new.width());
    let some: Vec<_> = pending.iter().filter(|p| p.changed).collect();
    let old = |n: usize| some[n].old;
    let mut order: Vec<usize> = (0..some.len()).collect();
    order.sort_unstable_by_key(|&n| old(n));
    let olds: Vec<u64> = order.iter().map(|&n| u64::from(old(n))).collect();
    let news: Vec<u64> = some.iter().map(|p| u64::from(p.new)).collect();
    let mut was = vec![0; some.len() * widths.0];
    let mut now = vec![0; some.len() * widths.1];
    if !gather(tables.old, &olds, most, |n, row| {
        was[order[n] * widths.0..][..widths.0].copy_from_slice(row)
    })? || !gather(tables.new, &news, most, |n, row| {
        now[n * widths.1..][..widths.1].copy_from_slice(row)
    })? {
        return Ok(false);
    }
    let mut at = 0;
    for pair in pending {
        if !pair.count_unpaired(tally) {
            let (old, new) = (u64::from(pair.old), u64::from(pair.new));
            let a = &was[at * widths.0..][..widths.0];
            let b = &now[at * widths.1..][..widths.1];
            tables.changed(a, b, (old, new), tally);
            at += 1;
        }
    }
    Ok(true)
}
