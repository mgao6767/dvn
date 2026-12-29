//! Shared keys determine all the gaps in new row order. Removals
//! come last, so a short listing needs only their earliest positions.
use super::super::{Mark, Tally};
use super::{NONE, Position, Runs};
use crate::{
    Result,
    list::{Kept, Pick},
};
use std::collections::BinaryHeap;

pub(super) struct Positions {
    ordered: Runs<Position>,
    removed: Option<Removals>,
}

pub(super) struct Removals {
    count: u64,
    first: BinaryHeap<u32>,
    limit: usize,
}

impl Removals {
    fn record(&mut self, old: u32) {
        self.count += 1;
        if self.first.len() < self.limit {
            self.first.push(old);
        } else if let Some(mut last) = self.first.peek_mut()
            && old < *last
        {
            *last = old;
        }
    }

    pub(super) fn append(self, tally: &mut Tally<'_>, kept: &mut Kept) -> Result<()> {
        let first = self.first.into_sorted_vec();
        tally.removed +=
            kept.unpaired_by(tally.pick, tally.rows(), Mark::Removed, self.count, |i| {
                u64::from(first[i as usize])
            })?;
        Ok(())
    }
}

impl Positions {
    pub(super) fn new(room: usize, old_rows: u64, pick: &Pick) -> Self {
        // Leave the larger share for matched rows. An unbounded listing
        // or a deep offset uses the same external sort as those rows.
        let limit = if pick.most > 0 && pick.takes(Mark::Removed, |_| false) {
            pick.prefix()
        } else {
            0
        };
        let removed =
            (limit < old_rows && limit <= (room / 4 / size_of::<u32>()) as u64).then(|| Removals {
                count: 0,
                limit: limit as usize,
                first: BinaryHeap::with_capacity(limit as usize),
            });
        let reserved = removed.as_ref().map_or(0, |r| r.limit * size_of::<u32>());
        Self {
            ordered: Runs::new(room - reserved),
            removed,
        }
    }

    pub(super) fn record(&mut self, pair: Position) -> Result<()> {
        if pair.old == NONE {
            return Ok(());
        }
        if pair.new == NONE
            && let Some(removed) = &mut self.removed
        {
            removed.record(pair.old);
            return Ok(());
        }
        self.ordered.push(pair)
    }

    /// Restore the gaps only after checking both versions for duplicates.
    /// In a full listing the first removal follows the last gap.
    pub(super) fn sorted(
        self,
        rows: u32,
        mut visit: impl FnMut(Position) -> Result<()>,
    ) -> Result<Option<Removals>> {
        let mut next = 0u32;
        let mut through = |end: u32, pair| {
            for new in next..end {
                if new.is_multiple_of(16384) {
                    crate::watch::check()?;
                }
                visit(Position {
                    new,
                    old: NONE,
                    changed: false,
                })?;
            }
            next = end.saturating_add(1).min(rows);
            if let Some(pair) = pair {
                visit(pair)?;
            }
            Ok(())
        };
        self.ordered
            .sorted(|pair| through(pair.new.min(rows), Some(pair)))?;
        through(rows, None)?;
        Ok(self.removed)
    }
}
