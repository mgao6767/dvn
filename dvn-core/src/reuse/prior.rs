//! Locate an old cut and check that it still holds. The CPU and CUDA
//! scanners use the same proof before either can advance the manifest.
use crate::{Result, bad, format::Id, gear::Gear};
use std::collections::VecDeque;

#[derive(Clone, Copy)]
pub(crate) struct Guess {
    id: Id,
    pub len: usize,
    eof: bool,
}

impl Guess {
    pub(crate) fn holds(self, gear: &Gear, id: Id, bytes: &[u8]) -> bool {
        if self.id == id {
            return true;
        }
        match gear.first_cut(bytes) {
            Some(n) => n == bytes.len(),
            None => self.eof,
        }
    }
}

/// Old chunks kept for finding where shifted content continues.
const AHEAD: usize = 512;
const BEHIND: usize = 512;

/// The most old chunks that are remembered, however far the two versions drift apart.
const FAR: usize = 1 << 16;
#[derive(Clone, Copy)]
struct Past {
    start: u64,
    id: Id,
    len: u32,
    last: bool,
}
pub(crate) struct Prior<F> {
    next: F,
    window: VecDeque<Past>,
    held: Option<(Id, u32)>,
    end: u64,
    pub(super) done: bool,
}
impl<F: FnMut() -> Result<Option<(Id, u32)>>> Prior<F> {
    pub(crate) fn new(mut next: F) -> Result<Self> {
        let held = next()?;
        Ok(Self {
            next,
            window: VecDeque::new(),
            done: held.is_none(),
            held,
            end: 0,
        })
    }
    fn load(&mut self) -> Result<()> {
        let Some((id, len)) = self.held.take() else {
            self.done = true;
            return Ok(());
        };
        self.held = (self.next)()?;
        self.window.push_back(Past {
            start: self.end,
            id,
            len,
            last: self.held.is_none(),
        });
        self.end = self
            .end
            .checked_add(u64::from(len))
            .ok_or_else(|| bad("file length overflow"))?;
        Ok(())
    }
    /// The old chunk that starts exactly at this offset. Chunks well before it and before
    /// `needed` are forgotten.
    fn at(&mut self, offset: Option<u64>, needed: Option<u64>) -> Result<Option<Past>> {
        let Some(offset) = offset else {
            return Ok(None);
        };
        while !self.done && self.end <= offset.max(needed.unwrap_or(0)) {
            self.load()?;
        }
        let n = self.window.partition_point(|old| old.start < offset);
        while !self.done && self.window.len() < n + AHEAD {
            self.load()?;
        }
        let found = self.window.get(n).filter(|old| old.start == offset);
        let found = found.copied();
        let needed = needed.map_or(n, |at| self.window.partition_point(|old| old.start < at));
        let first = n.min(needed).saturating_sub(BEHIND);
        self.window
            .drain(..first.max(self.window.len().saturating_sub(FAR)));
        Ok(found)
    }
    /// A short final chunk can be reused only at the end of the new file.
    pub(crate) fn guess(
        &mut self,
        offset: Option<u64>,
        needed: Option<u64>,
        left: u64,
    ) -> Result<Option<Guess>> {
        let Some(old) = self.at(offset, needed)? else {
            return Ok(None);
        };
        let eof = u64::from(old.len) == left;
        if u64::from(old.len) > left || old.last && !eof {
            return Ok(None);
        }
        Ok(Some(Guess {
            id: old.id,
            len: old.len as usize,
            eof,
        }))
    }

    /// Where this content starts in the old file: near the expected place, or nowhere.
    pub(crate) fn find(&self, id: Id, expected: Option<u64>) -> Option<u64> {
        let expected = expected.unwrap_or(0);
        let n = self.window.partition_point(|old| old.start < expected);
        let last = self.window.len().min(n + AHEAD + BEHIND);
        let around = self.window.range(n.saturating_sub(BEHIND)..last);
        let same = around.filter(|old| old.id == id).map(|old| old.start);
        same.min_by_key(|start| start.abs_diff(expected))
    }
}
