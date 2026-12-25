//! Parallel canonical scanning of one file.
//!
//! Workers read their own spans, so storage sees several requests at once. Fixed blocks
//! have known positions. Gear spans are guessed from an earlier version of the file:
//!
//! A cut depends only on the bytes since the previous cut. From a proven boundary, a span
//! whose ID equals an old chunk therefore ends where the old chunk did. Workers hash such
//! spans in parallel. A span with other content is still a chunk if a scan of it alone cuts
//! at its end. Otherwise scanning resumes from the start of that span. Every byte is read
//! and hashed, and the resulting chunks equal those of a fresh scan.
//!
//! Where nothing can be guessed, workers search neighbouring segments for possible cuts and
//! the calling thread picks the real ones in order.
use crate::{Error, Result, bad, buffer::Buffer, format::*, gear::Gear, limits::chunk_cost};
use std::{
    collections::VecDeque,
    ops::Range,
    sync::{
        Arc, Mutex,
        mpsc::{Receiver, SyncSender, sync_channel},
    },
    thread,
};

/// Old chunks kept for finding where shifted content continues.
const AHEAD: usize = 512;
const BEHIND: usize = 512;

/// The most old chunks that are remembered, however far the two versions drift apart.
const FAR: usize = 1 << 16;
#[derive(Clone, Copy)]
pub(crate) struct Past {
    start: u64,
    pub id: Id,
    pub len: u32,
    pub last: bool,
}
pub(crate) struct Prior<F> {
    next: F,
    window: VecDeque<Past>,
    held: Option<(Id, u32)>,
    end: u64,
    done: bool,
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
    pub(crate) fn at(&mut self, offset: Option<u64>, needed: Option<u64>) -> Result<Option<Past>> {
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

/// How a repository divides files into chunks.
#[derive(Clone, Copy)]
pub(crate) enum Cuts {
    Fixed(usize),
    Gear(usize),
}
struct Job {
    offset: u64,
    len: usize,
    base: Option<Id>,
    source: Bytes,
}
enum Bytes {
    /// A proven chunk in bytes that were already read.
    Held(Vec<(Arc<Buffer>, Range<usize>)>),
    /// Not a chunk but a stretch to search for cuts, after this many lead-in bytes.
    Search(usize),
    /// A proven chunk still to be read.
    Unread,
    /// A span to read that is a chunk only if it matches the old one or cuts at its end.
    Guess { old: Id, eof: bool },
}
pub(crate) enum Outcome<R> {
    Chunk(Id, R),
    Moved,
    Marks(Vec<(u64, bool)>),
}
type Answer<R> = (Result<Outcome<R>>, Buffer);
struct Task<R> {
    job: Job,
    answer: SyncSender<Answer<R>>,
}
struct Sent<R> {
    offset: u64,
    guess: bool,
    /// Bytes that this job may take until its result is passed on.
    cost: usize,
    answer: Waiting<R>,
}
enum Waiting<R> {
    /// The calling thread did the work itself.
    Done(Answer<R>),
    Worker(Receiver<Answer<R>>),
}
impl<R> Waiting<R> {
    fn wait(self) -> Result<Answer<R>> {
        match self {
            Self::Done(answer) => Ok(answer),
            Self::Worker(answer) => answer
                .recv()
                .map_err(|_| Error::unsupported("worker stopped before completing its chunk")),
        }
    }
}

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

/// Scan `size` bytes as canonical chunks. `read` fills a buffer from an offset and takes
/// the number of the calling worker. `old` lists the chunks of an earlier version.
/// `advance` sees the length of every chunk once, in file order, and may name a base for a
/// block at a fixed position. `expected` may know where in the old file an offset was. That
/// only saves time. `work` gets the offset of its chunk and runs on any worker. `emit` runs
/// on the calling thread in file order. Chunks on their way through the workers take at
/// most `room` bytes, as long as one chunk and two searches fit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scan<R: Send>(
    read: impl Fn(usize, &mut [u8], u64) -> Result<usize> + Sync,
    size: u64,
    cuts: Cuts,
    (workers, room): (usize, usize),
    old: impl FnMut() -> Result<Option<(Id, u32)>>,
    expected: impl Fn(u64) -> Option<u64>,
    mut advance: impl FnMut(usize) -> Result<Option<Id>>,
    work: impl Fn(Id, Option<Id>, u64, &[u8]) -> Result<R> + Sync,
    mut emit: impl FnMut(Id, R, Buffer) -> Result<()>,
) -> Result<u64> {
    let mut prior = Prior::new(old)?;
    let gear = match cuts {
        Cuts::Gear(target) => Some(Gear::new(target)),
        Cuts::Fixed(_) => None,
    };
    let mut searched = Searched::default();
    let read = &read;
    let run = |worker: usize, job: Job, bytes: &mut Buffer| {
        if let Bytes::Held(parts) = &job.source {
            let mut used = 0;
            for (part, range) in parts {
                bytes[used..used + range.len()].copy_from_slice(&part[range.clone()]);
                used += range.len();
            }
            if used != job.len {
                return Err(bad("chunk differs from its searched parts"));
            }
        } else if read(worker, bytes, job.offset)? != job.len {
            return Err(Error::conflict("a file became shorter while it was read")
                .named("file-changed-during-read"));
        }
        if let (&Bytes::Search(lead), Some(gear)) = (&job.source, &gear) {
            let mut marks = Vec::new();
            // Positions without a full lead-in lie below the shortest chunk of the file.
            gear.marks(bytes, |n, strict| {
                if n >= lead {
                    marks.push((job.offset + n as u64, strict));
                }
                true
            });
            return Ok(Outcome::Marks(marks));
        }
        let key = id(b'B', bytes);
        let base = match (job.source, &gear) {
            // The store already holds this chunk, so it needs no base.
            (Bytes::Guess { old, .. }, _) if old == key => None,
            (Bytes::Guess { eof, .. }, Some(gear)) => match gear.first_cut(bytes) {
                Some(n) if n == bytes.len() => job.base,
                None if eof => job.base,
                _ => return Ok(Outcome::Moved),
            },
            _ => job.base,
        };
        Ok(Outcome::Chunk(key, work(key, base, job.offset, bytes)?))
    };
    let run = &run;
    thread::scope(|scope| {
        // Two jobs per worker keep every worker supplied while results leave in order.
        let limit = if workers > 1 { workers * 2 } else { 1 };
        let (submit, tasks) = sync_channel::<Task<R>>(limit);
        let tasks = Arc::new(Mutex::new(tasks));
        for worker in 0..if workers > 1 { workers } else { 0 } {
            let tasks = tasks.clone();
            thread::Builder::new()
                .name("dvn-encode".into())
                .spawn_scoped(scope, move || {
                    loop {
                        // The lock covers only the wait for a task, not the work.
                        let Ok(task) = tasks.lock().unwrap().recv() else {
                            break;
                        };
                        let mut buffer = Buffer::new(task.job.len);
                        let outcome = run(worker, task.job, &mut buffer);
                        // The scan may have ended early and stopped listening.
                        let _ = task.answer.send((outcome, buffer));
                    }
                })?;
        }
        let send = |job: Job| -> Result<Waiting<R>> {
            if workers <= 1 {
                let mut buffer = Buffer::new(job.len);
                return Ok(Waiting::Done((run(0, job, &mut buffer), buffer)));
            }
            let (answer, waiting) = sync_channel(1);
            submit
                .send(Task { job, answer })
                .map_err(|_| Error::unsupported("scan workers stopped"))?;
            Ok(Waiting::Worker(waiting))
        };
        let mut busy: VecDeque<Sent<R>> = VecDeque::new();
        let mut searches: VecDeque<Sent<R>> = VecDeque::new();
        // How far to search ahead. Without an earlier version everything needs a search.
        let (longest, searching) = match (&gear, cuts) {
            (Some(gear), _) => (gear.max() + gear.lead(), room * 3 / 8),
            (None, Cuts::Fixed(block) | Cuts::Gear(block)) => (block, 0),
        };
        let stretch = crate::buffer::footprint(longest);
        let deep = (workers + 2).min(searching / stretch).max(2);
        // The chunk that exceeds this is the only one that may, so its cost is set aside.
        let chunks = (room - searching).saturating_sub(chunk_cost(longest));
        let mut load = 0;
        let mut depth = if prior.done { deep } else { 1 };
        let mut at = 0u64;
        // New offset minus old offset of content believed to continue unchanged.
        let mut shift = 0i64;
        let (mut pause, mut wait, mut streak) = (1usize, 0usize, 0usize);
        loop {
            let guess = if wait > 0 || matches!(cuts, Cuts::Fixed(_)) {
                None
            } else {
                prior
                    .at(at.checked_add_signed(-shift), expected(at))?
                    .filter(|o| at + u64::from(o.len) <= size)
                    .filter(|o| !o.last || at + u64::from(o.len) == size)
            };
            let finished = at == size;
            // Settle earlier spans when all workers are busy. A scan needs every guess
            // before it to be proven, and so does the end of the file.
            let unproven = busy.iter().any(|sent| sent.guess);
            if !busy.is_empty()
                && (busy.len() + searches.len() >= limit
                    || load > chunks
                    || finished
                    || guess.is_none() && unproven)
            {
                let sent = busy.pop_front().unwrap();
                load -= sent.cost;
                let (outcome, bytes) = sent.answer.wait()?;
                match outcome? {
                    Outcome::Chunk(key, result) => {
                        if sent.guess {
                            advance(bytes.len())?;
                            streak += 1;
                            if streak > limit {
                                pause = 1
                            }
                        } else {
                            let place = expected(sent.offset);
                            let place = place.or(sent.offset.checked_add_signed(-shift));
                            if let Some(start) = prior.find(key, place) {
                                shift = sent.offset as i64 - start as i64
                            }
                        }
                        emit(key, result, bytes)?
                    }
                    Outcome::Marks(_) => unreachable!(),
                    Outcome::Moved => {
                        // Later guesses started from an unproven cut. Drop them.
                        load = 0;
                        for sent in busy.drain(..) {
                            drop(sent.answer.wait()?);
                        }
                        at = sent.offset;
                        streak = 0;
                        wait = pause;
                        pause = (pause * 2).min(64);
                    }
                }
                continue;
            }
            if finished {
                break;
            }
            let left = (size - at).min(usize::MAX as u64) as usize;
            if let (None, Some(gear)) = (&guess, &gear) {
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
                    depth = if prior.done { deep } else { 1 };
                }
                let next = if gap { at } else { next.min(size) };
                let held = searches.len() + searched.segments.len();
                let room = searches.len() < workers && held < depth;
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
                    continue;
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
                    continue;
                }
            }
            let (len, base, source) = match (guess, cuts) {
                (Some(old), _) => {
                    let len = old.len as usize;
                    let guess = Bytes::Guess {
                        old: old.id,
                        eof: len == left,
                    };
                    (len, None, guess)
                }
                (None, Cuts::Fixed(block)) => {
                    let len = block.min(left);
                    (len, advance(len)?, Bytes::Unread)
                }
                (None, Cuts::Gear(_)) => {
                    wait = wait.saturating_sub(1);
                    depth = (depth * 2).min(deep);
                    let len = searched.cut(gear.as_ref().unwrap(), at, size - at);
                    let parts = searched.parts(at, at + len);
                    let len = len as usize;
                    (len, advance(len)?, Bytes::Held(parts))
                }
            };
            if len == 0 {
                return Err(Error::conflict("a file became shorter while it was read")
                    .named("file-changed-during-read"));
            }
            let guess = matches!(source, Bytes::Guess { .. });
            let cost = chunk_cost(len);
            let job = Job {
                offset: at,
                len,
                base,
                source,
            };
            let answer = send(job)?;
            busy.push_back(Sent {
                offset: at,
                guess,
                cost,
                answer,
            });
            load += cost;
            at += len as u64;
        }
        // Growth beyond the expected size is caught by the caller's stability check.
        Ok(at)
    })
}
