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

/// Old chunks, in the order of the file, that probably hold the content of a new one
/// between them, and how far into them the new chunk is expected to start.
pub(crate) struct Near {
    pub ids: Vec<Id>,
    pub lead: i64,
    /// Where the first of them starts in the old file.
    pub start: u64,
    /// If set, the encoder tells where the content really was.
    pub check: Option<Check>,
}
/// The old chunk that most likely holds the middle of a new one.
pub(crate) struct Check {
    pub id: Id,
    pub len: u32,
    /// Where it starts in the old file.
    pub start: u64,
    /// As in `Pace`.
    pub ratio: (u64, u64),
}
/// A chunk that is about to be stored.
#[derive(Clone, Copy)]
pub(crate) struct Place<'a> {
    pub offset: u64,
    /// Where the old chunk that this one is compared with starts, if that is known.
    pub old: Option<u64>,
    pub near: Option<&'a Near>,
}
/// Where the content of the old version is in the new one. Rows of another length move
/// what follows them more and more, so this follows the ratio of both lengths from the last
/// place that is known in both versions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pace {
    pub new: u64,
    pub old: u64,
    /// This many old bytes hold what this many new ones do. Neither is 0.
    pub ratio: (u64, u64),
}
impl Pace {
    pub(crate) const EVEN: Self = Self {
        new: 0,
        old: 0,
        ratio: (1, 1),
    };
    pub(crate) fn at(&self, offset: u64) -> Option<u64> {
        let past = i128::from(offset) - i128::from(self.new);
        let (old, new) = (i128::from(self.ratio.0), i128::from(self.ratio.1));
        let at = i128::from(self.old) + past.checked_mul(old)? / new;
        u64::try_from(at).ok()
    }
    /// What the encoder found is only that exact, so it replaces nothing that agrees.
    pub(crate) fn slack(len: usize) -> u64 {
        (len as u64 / 64).max(4096)
    }
}
/// The most old chunks that are remembered, however far the two versions drift apart.
const FAR: usize = 1 << 16;
/// After this many chunks without a place known in both versions, the encoder looks where
/// the content of one was. That takes reading one more old chunk.
const CHECK: usize = 8;
#[derive(Clone, Copy)]
pub(crate) struct Old {
    start: u64,
    pub id: Id,
    pub len: u32,
    pub last: bool,
}
pub(crate) struct Prior<F> {
    next: F,
    window: VecDeque<Old>,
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
        self.window.push_back(Old {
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
    pub(crate) fn at(&mut self, offset: Option<u64>, needed: Option<u64>) -> Result<Option<Old>> {
        let Some(offset) = offset else {
            return Ok(None);
        };
        while !self.done && self.end <= offset {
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
    /// Whether an old chunk starts at this offset and has another length.
    fn differs(&mut self, offset: u64, len: usize) -> Result<bool> {
        while !self.done && self.end <= offset {
            self.load()?;
        }
        let n = self.window.partition_point(|old| old.start < offset);
        let old = self.window.get(n).filter(|old| old.start == offset);
        Ok(old.is_some_and(|old| old.len as usize != len))
    }
    /// The old chunks at the place where a chunk probably was, from one offset to another:
    /// the one around its middle, and with it the neighbours that hold most of the rest.
    pub(crate) fn covering(
        &mut self,
        (start, end): (Option<u64>, Option<u64>),
    ) -> Result<Option<(Old, Near)>> {
        let (Some(start), Some(end)) = (start, end) else {
            return Ok(None);
        };
        while !self.done && self.end < end {
            self.load()?;
        }
        let middle = start + (end - start) / 2;
        let after = self.window.partition_point(|old| old.start <= middle);
        let within = |n: &usize| middle - self.window[*n].start < u64::from(self.window[*n].len);
        let Some(around) = after.checked_sub(1).filter(within) else {
            return Ok(None);
        };
        // Bytes of the stretch that an old chunk holds.
        let shared = |n: usize| {
            let old = &self.window[n];
            (old.start + u64::from(old.len))
                .min(end)
                .saturating_sub(old.start.max(start))
        };
        let (mut first, mut last) = (around, around);
        while last - first + 1 < crate::codec::MAX_BASES {
            let before = first.checked_sub(1).map_or(0, shared);
            let next = if last + 1 < self.window.len() {
                shared(last + 1)
            } else {
                0
            };
            match (before, next) {
                (0, 0) => break,
                _ if before > next => first -= 1,
                _ => last += 1,
            }
        }
        let near = Near {
            ids: self.window.range(first..=last).map(|old| old.id).collect(),
            lead: start as i64 - self.window[first].start as i64,
            start: self.window[first].start,
            check: None,
        };
        Ok(Some((self.window[around], near)))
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
    /// Where the old chunk that this one is probably equal to starts.
    old: Option<u64>,
    len: usize,
    base: Option<Id>,
    /// With a base that is a guess: the old chunks where the content probably was.
    near: Option<Near>,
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
    /// The old chunk that this one is probably equal to, and where that starts.
    old: Option<(Id, u64)>,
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
/// `advance` sees the length of every chunk once, in file order, and names a base for a
/// chunk at a known position. Where it names none, the old chunk around the same content
/// is the base, and `work` is told that this one is a guess. `permit` may refuse a base,
/// and hears whether it is such a guess. `first` tells where to look for such chunks at
/// first. `emit` runs on the calling thread in file order, and returns where in the old
/// file the chunk started, if `work` found out. `work` runs on any worker. Chunks on their way through the workers take at
/// most `room` bytes, as long as one chunk and two searches fit.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scan<R: Send>(
    read: impl Fn(usize, &mut [u8], u64) -> Result<usize> + Sync,
    size: u64,
    cuts: Cuts,
    (workers, room): (usize, usize),
    old: impl FnMut() -> Result<Option<(Id, u32)>>,
    first: Option<&dyn Fn() -> Pace>,
    mut advance: impl FnMut(usize) -> Result<Option<Id>>,
    mut permit: impl FnMut(Option<Id>, bool) -> Option<Id>,
    work: impl Fn(Id, Option<Id>, Place<'_>, &[u8]) -> Result<R> + Sync,
    mut emit: impl FnMut(Id, R, Buffer) -> Result<Option<u64>>,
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
        let place = Place {
            offset: job.offset,
            old: job.old,
            near: job.near.as_ref(),
        };
        Ok(Outcome::Chunk(key, work(key, base, place, bytes)?))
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
                .name("rdv-encode".into())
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
        // Chunks looked for near their old place since a place was last known for sure.
        let mut lost = 0usize;
        let (mut pace, mut known, mut first) = (Pace::EVEN, false, first);
        let (mut pause, mut wait, mut streak) = (1usize, 0usize, 0usize);
        loop {
            let guess = if wait > 0 || matches!(cuts, Cuts::Fixed(_)) {
                None
            } else {
                prior
                    .at(at.checked_add_signed(-shift), pace.at(at))?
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
                        let mut same = None;
                        if sent.guess {
                            advance(bytes.len())?;
                            streak += 1;
                            if streak > limit {
                                pause = 1
                            }
                            if let Some((_, start)) = sent.old.filter(|(id, _)| *id == key) {
                                same = Some(start)
                            }
                        } else if let Some(start) = prior.find(key, pace.at(sent.offset)) {
                            shift = sent.offset as i64 - start as i64;
                            same = Some(start)
                        }
                        if same.is_some() {
                            lost = 0
                        }
                        let slack = Pace::slack(bytes.len());
                        let seen = emit(key, result, bytes)?.filter(|seen| {
                            let expected = pace.at(sent.offset);
                            expected.is_none_or(|at| at.abs_diff(*seen) > slack)
                        });
                        if let Some(start) = same.or(seen) {
                            (pace.new, pace.old) = (sent.offset, start);
                            known = true
                        }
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
                        old: None,
                        len: (end - next + lead) as usize,
                        base: None,
                        near: None,
                        source: Bytes::Search(lead as usize),
                    };
                    let answer = send(job)?;
                    searches.push_back(Sent {
                        offset: next,
                        guess: false,
                        old: None,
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
            let mut near = None;
            let expected = guess.map(|old| (old.id, old.start));
            let (len, base, source) = match (guess, cuts) {
                (Some(old), _) => {
                    let len = old.len as usize;
                    let guess = Bytes::Guess {
                        old: old.id,
                        eof: len == left,
                    };
                    (len, permit(Some(old.id), false), guess)
                }
                (None, Cuts::Fixed(block)) => {
                    let len = block.min(left);
                    (len, permit(advance(len)?, false), Bytes::Unread)
                }
                (None, Cuts::Gear(_)) => {
                    wait = wait.saturating_sub(1);
                    depth = (depth * 2).min(deep);
                    let len = searched.cut(gear.as_ref().unwrap(), at, size - at);
                    let parts = searched.parts(at, at + len);
                    let len = len as usize;
                    let base = match advance(len)? {
                        Some(base) if !prior.differs(at, len)? => Some(base),
                        // After an insertion or a removal the old chunks at the same
                        // place most likely hold the same content, a little moved. One
                        // that starts here but has another length may hold only a part.
                        base => {
                            // Learning this takes reading both files, so it waits until here.
                            if let Some(first) = first.take() {
                                let start = first();
                                if known {
                                    pace.ratio = start.ratio
                                } else {
                                    pace = start
                                }
                            }
                            let found = prior.covering((pace.at(at), pace.at(at + len as u64)))?;
                            let (around, old) = found.unzip();
                            near = old;
                            if let (Some(near), Some(old)) = (&mut near, &around)
                                && lost.is_multiple_of(CHECK)
                            {
                                near.check = Some(Check {
                                    id: old.id,
                                    len: old.len,
                                    start: old.start,
                                    ratio: pace.ratio,
                                })
                            }
                            lost += 1;
                            around.map(|old| old.id).or(base)
                        }
                    };
                    let base = permit(base, near.is_some());
                    near = near.filter(|_| base.is_some());
                    (len, base, Bytes::Held(parts))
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
                old: expected.map(|(_, start)| start),
                len,
                base,
                near,
                source,
            };
            let answer = send(job)?;
            busy.push_back(Sent {
                offset: at,
                guess,
                old: expected,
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
