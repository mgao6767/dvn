//! Find possible cuts ahead of the next unproven span. Search results
//! can be reused after a failed guess only while they cover the restart.
use super::{Bytes, Job, Outcome, Sent, Waiting};
use crate::{Result, buffer::Buffer, gear::Gear};
use std::{collections::VecDeque, ops::Range, sync::Arc};

/// Part of a file searched for possible cuts, wherever earlier cuts fall. `bytes` starts
/// up to `Gear::lead` bytes before `start`.
struct Segment {
    start: u64,
    end: u64,
    bytes: Arc<Buffer>,
    marks: Vec<(u64, bool)>,
}
impl Segment {
    fn slice(&self, from: u64, to: u64) -> Range<usize> {
        let base = self.end - self.bytes.len() as u64;
        (from.max(self.start) - base) as usize..(to.min(self.end) - base) as usize
    }
}
/// Searched segments that follow each other without gaps.
#[derive(Default)]
struct Searched {
    segments: VecDeque<Segment>,
}
impl Searched {
    fn end(&self) -> u64 {
        self.segments.back().map_or(0, |s| s.end)
    }
    fn push(&mut self, segment: Segment) {
        self.segments.push_back(segment);
    }
    /// Length of the chunk at `at`, given `left` bytes to the end of the file. The
    /// segments reach at least as far as the longest possible chunk.
    fn cut(&self, gear: &Gear, at: u64, left: u64) -> u64 {
        let (min, max) = (gear.min() as u64, gear.max() as u64);
        let restart = at + min..(at + min + gear.lead() as u64).min(at + left);
        let head = self.parts(restart.start, restart.end);
        let head = head.iter().flat_map(|(b, r)| b[r.clone()].iter().copied());
        if let Some(n) = gear.restart(head) {
            return min + n as u64 + 1;
        }
        self.segments
            .iter()
            .flat_map(|s| &s.marks)
            .filter(|(position, _)| *position >= restart.end)
            .map(|&(position, strict)| (position - at, strict))
            .take_while(|(n, _)| *n < max)
            .find(|&(n, strict)| gear.ends(n as usize, strict))
            .map_or(left.min(max), |(n, _)| n + 1)
    }
    fn parts(&self, from: u64, to: u64) -> Vec<(Arc<Buffer>, Range<usize>)> {
        self.segments
            .iter()
            .filter(|s| s.start < to && s.end > from)
            .map(|s| (s.bytes.clone(), s.slice(from, to)))
            .collect()
    }
}

pub(super) struct Search<R> {
    searched: Searched,
    pending: VecDeque<Sent<R>>,
    depth: usize,
    deep: usize,
    workers: usize,
}

impl<R> Search<R> {
    pub fn new(workers: usize, deep: usize, fresh: bool) -> Self {
        Self {
            searched: Searched::default(),
            pending: VecDeque::new(),
            depth: if fresh { deep } else { 1 },
            deep,
            workers,
        }
    }
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Take one step so the scheduler can settle chunks between searches.
    /// None means to retry once the other queues have had a turn.
    pub fn next(
        &mut self,
        gear: &Gear,
        at: u64,
        size: u64,
        fresh: bool,
        send: &dyn Fn(Job) -> Result<Waiting<R>>,
    ) -> Result<Option<(usize, Bytes)>> {
        let searched = &mut self.searched;
        let searches = &mut self.pending;
        let longest = gear.max() as u64;
        let need = (at + longest).min(size);
        while searched.segments.front().is_some_and(|s| s.end <= at) {
            searched.segments.pop_front();
        }
        let next = searches
            .back()
            .map_or(searched.end(), |s| s.offset + longest);
        let first = searched.segments.front().map(|s| s.start);
        let first = first.or(searches.front().map(|s| s.offset));
        let gap = first.is_none_or(|first| first > at || next <= at);
        if gap && first.is_some() {
            // Guesses moved the scan elsewhere, so start again from here.
            searched.segments.clear();
            for sent in searches.drain(..) {
                drop(sent.answer.wait()?);
            }
            self.depth = if fresh { self.deep } else { 1 };
        }
        let next = if gap { at } else { next.min(size) };
        let held = searches.len() + searched.segments.len();
        let room = searches.len() < self.workers && held < self.depth;
        if next < size && (room || next < need && searches.is_empty()) {
            let lead = (gear.lead() as u64).min(next);
            let end = (next + longest).min(size);
            let job = Job {
                offset: next - lead,
                len: (end - next + lead) as usize,
                base: None,
                source: Bytes::Search(lead as usize),
            };
            let answer = send(job)?;
            searches.push_back(Sent {
                offset: next,
                guess: false,
                cost: 0,
                answer,
            });
            return Ok(None);
        }
        if searched.end() < need {
            let sent = searches.pop_front().unwrap();
            let (outcome, bytes) = sent.answer.wait()?;
            let Outcome::Marks(marks) = outcome? else {
                unreachable!()
            };
            searched.push(Segment {
                start: sent.offset,
                end: (sent.offset + longest).min(size),
                bytes: Arc::new(bytes),
                marks,
            });
            return Ok(None);
        }

        self.depth = (self.depth * 2).min(self.deep);
        let len = searched.cut(gear, at, size - at);
        Ok(Some((
            len as usize,
            Bytes::Held(searched.parts(at, at + len)),
        )))
    }
}
