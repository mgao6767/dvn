//! Accumulate changes in file order, even when workers finish out of order.
use super::{super::show::Mark, Tally};
use crate::{
    Result,
    list::{Entry, Found, Kept, Pick},
};

impl<'a> Tally<'a> {
    pub(super) fn new(columns: usize, pick: &'a Pick) -> Self {
        Self {
            added: 0,
            removed: 0,
            changed: 0,
            endings: 0,
            columns: vec![0; columns],
            within: vec![0; columns],
            largest: vec![0.0; columns],
            alike: 0,
            moved: false,
            pick,
            found: Found::default(),
            marked: (false, false),
        }
    }
    pub(super) fn rows(&self) -> u64 {
        self.added + self.removed + self.changed
    }
    /// Add what was found in the part that comes next.
    pub(super) fn join(&mut self, part: Self, kept: &mut Kept) -> Result<()> {
        kept.join(part.found, self.pick, self.rows(), 0)?;
        self.added += part.added;
        self.removed += part.removed;
        self.changed += part.changed;
        self.endings += part.endings;
        for (all, n) in self.columns.iter_mut().zip(part.columns) {
            *all += n
        }
        for (all, n) in self.within.iter_mut().zip(part.within) {
            *all += n
        }
        for (all, n) in self.largest.iter_mut().zip(part.largest) {
            *all = all.max(n)
        }
        self.alike += part.alike;
        self.moved |= part.moved;
        self.marked.0 |= part.marked.0;
        self.marked.1 |= part.marked.1;
        Ok(())
    }
    /// Keep a row that was just counted, if it is to be listed. `differs` tells whether it
    /// changed in a shared column.
    pub(super) fn keep(
        &mut self,
        mark: Mark,
        (old, new): (u64, u64),
        differs: impl Fn(usize) -> bool,
    ) {
        if self.pick.takes(mark, |&n| differs(n)) {
            let entry = Entry {
                n: self.rows(),
                mark,
                old: old..old + u64::from(mark != Mark::Added),
                new: new..new + u64::from(mark != Mark::Removed),
                net: 0,
            };
            self.found.take(self.pick, entry)
        }
    }
}
