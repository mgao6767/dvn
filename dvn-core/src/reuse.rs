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
mod prior;
mod search;
mod workers;

use crate::{Error, Result, buffer::Buffer, format::Id, gear::Gear, limits::chunk_cost};
use std::{
    collections::VecDeque,
    ops::Range,
    sync::{Arc, mpsc::Receiver},
};

pub(crate) use prior::{Guess, Prior};
use search::Search;

/// How a repository divides files into chunks.
#[derive(Clone, Copy)]
pub(crate) enum Cuts {
    Fixed(usize),
    Gear(usize),
}
impl Cuts {
    pub(crate) fn gear(self) -> Option<Gear> {
        match self {
            Self::Fixed(_) => None,
            Self::Gear(target) => Some(Gear::new(target)),
        }
    }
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
    Guess(Guess),
}
pub(crate) enum Outcome<R> {
    Chunk(Id, R),
    Moved,
    Marks(Vec<(u64, bool)>),
}
type Answer<R> = (Result<Outcome<R>>, Buffer);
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
    let gear = cuts.gear();
    let limit = if workers > 1 { workers * 2 } else { 1 };
    let run =
        |worker, job: Job, bytes: &mut Buffer| job.run(worker, bytes, gear.as_ref(), &read, &work);
    workers::with_workers(workers, limit, run, |send| {
        let mut busy: VecDeque<Sent<R>> = VecDeque::new();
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
        let mut search = Search::new(workers, deep, prior.done);
        let mut at = 0u64;
        // New offset minus old offset of content believed to continue unchanged.
        let mut shift = 0i64;
        let (mut pause, mut wait, mut streak) = (1usize, 0usize, 0usize);
        loop {
            let guess = if wait > 0 || matches!(cuts, Cuts::Fixed(_)) {
                None
            } else {
                prior.guess(at.checked_add_signed(-shift), expected(at), size - at)?
            };
            let finished = at == size;
            // Settle earlier spans when all workers are busy. A scan needs every guess
            // before it to be proven, and so does the end of the file.
            let unproven = busy.iter().any(|sent| sent.guess);
            if !busy.is_empty()
                && (busy.len() + search.pending() >= limit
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
            let (len, base, source) = match (guess, cuts) {
                (Some(guess), _) => (guess.len, None, Bytes::Guess(guess)),
                (None, Cuts::Fixed(block)) => {
                    let len = block.min(left);
                    (len, advance(len)?, Bytes::Unread)
                }
                (None, Cuts::Gear(_)) => {
                    let Some((len, bytes)) =
                        search.next(gear.as_ref().unwrap(), at, size, prior.done, send)?
                    else {
                        continue;
                    };
                    wait = wait.saturating_sub(1);
                    (len, advance(len)?, bytes)
                }
            };
            if len == 0 {
                return Err(Error::conflict("a file became shorter while it was read")
                    .named("file-changed-during-read"));
            }
            let guess = matches!(source, Bytes::Guess(_));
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
