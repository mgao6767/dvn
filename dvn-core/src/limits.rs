//! One limit on threads and memory for every command, and what each command makes of it.
//!
//! Nothing here depends on a particular machine. The defaults come from the processors and
//! the memory that this process may use, and the rest follows from the sizes of chunks.
use crate::{Error, Result, buffer, format::BLOCK};
use std::path::Path;

/// Least memory that a commit of the longest chunks can work with.
const LEAST_MIB: usize = 32;
const MOST_MIB: usize = if usize::BITS >= 64 {
    1 << 20
} else {
    isize::MAX as usize / MIB
};
/// With less, a few workers wait for memory: four of them took a third longer to commit an
/// edited table with 64 MiB.
const FEWEST_BY_DEFAULT_MIB: usize = 128;
/// Beyond this many workers the thread that puts their results in order is the limit.
const MOST_WORKERS: usize = 64;
/// Packs that a commit may fill side by side. A third one made reading slower and a 1 GiB
/// commit no faster.
const MOST_LANES: usize = 2;
/// A second pack is worth its memory once this many workers are supplied.
const PER_LANE: usize = 8;
/// Memory that keeps one worker supplied: two chunks of the usual length on their way, each
/// with its base, its compressed form and a scratch copy, a stretch to search for cuts, and
/// the tables of its compressor.
const PER_WORKER_MIB: usize = 6;
/// Places to work on dense chunks that the default memory is meant to have room for. With
/// four of them, commits of tables whose columns changed took up to one and a half times
/// as long.
const BENCHES_BY_DEFAULT: usize = 8;
const MIB: usize = 1 << 20;

/// What kind of drive holds the repository.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Drive {
    /// Ask the system. A drive it says nothing about is treated like a hard disk, which
    /// costs an SSD less than the opposite mistake costs a hard disk.
    #[default]
    Auto,
    Ssd,
    Hdd,
}
/// Limits for one opened repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Limits {
    /// Threads that read, hash and compress. A few more mostly wait for the drive.
    pub threads: usize,
    /// Memory for buffers, queues and caches. Lists that grow with the number of files and
    /// chunks come on top.
    pub memory_mib: usize,
    pub drive: Drive,
}
impl Default for Limits {
    fn default() -> Self {
        Self::with_threads(crate::default_workers())
    }
}
impl Limits {
    /// Allow up to half of the machine's or container's RAM. The budget
    /// is a ceiling. Large tables can use it even with a single worker.
    pub fn with_threads(threads: usize) -> Self {
        Self::automatic(threads, crate::space::memory())
    }
    fn automatic(threads: usize, available: Option<u64>) -> Self {
        let memory_mib = match available {
            Some(bytes) => {
                (bytes / 2 / MIB as u64).clamp(LEAST_MIB as u64, MOST_MIB as u64) as usize
            }
            None => Shares::wanted(threads.clamp(1, MOST_WORKERS)).max(FEWEST_BY_DEFAULT_MIB),
        };
        Self {
            threads,
            memory_mib,
            drive: Drive::Auto,
        }
    }
    pub(crate) fn check(self) -> Result<Self> {
        if !(1..=256).contains(&self.threads) {
            return Err(Error::invalid("use 1–256 threads"));
        }
        if !(LEAST_MIB..=MOST_MIB).contains(&self.memory_mib) {
            return Err(Error::invalid(format!(
                "use at least {LEAST_MIB} MiB of memory"
            )));
        }
        Ok(self)
    }
    /// Make this the limit for buffers that wait to be used again. The pool belongs to the
    /// whole process, so the last repository opened decides. Reading dense chunks also takes
    /// memory outside the pool, so fewer buffers wait then.
    pub(crate) fn apply(self, dense: bool) {
        let free = (self.memory_mib - Shares::fixed(self.memory_mib)) * MIB;
        buffer::limit(if dense { free / 2 } else { free });
    }
    /// Shares for a command that only reads the repository.
    pub(crate) fn reading(self) -> Shares {
        Shares::new(self, None)
    }
    /// Shares for a command that writes packs to `dir`.
    pub(crate) fn writing(self, dir: &Path) -> Shares {
        let scattered = match self.drive {
            Drive::Auto => crate::space::seeks_freely(dir),
            Drive::Ssd => true,
            Drive::Hdd => false,
        };
        Shares::new(self, Some(scattered))
    }
    /// Index pages that one cache may hold.
    pub(crate) fn index_pages(self, page_bytes: usize) -> usize {
        Shares::cache(self.memory_mib) * MIB / page_bytes
    }
    /// Jobs of a commit that may work on dense chunks at once. Each holds bases, a window
    /// and search tables, which is several MiB.
    pub(crate) fn benches(self) -> usize {
        // They get at most half of the room, which is least with two packs side by side.
        let room = Shares::new(self, Some(true)).room / 2;
        (room / crate::pack::BENCH).clamp(1, self.threads.max(1))
    }
    /// Bytes of records that may be read ahead of a traversal.
    pub(crate) fn ahead(self) -> usize {
        Shares::records(self.memory_mib) * MIB
    }
}

/// How a command divides its memory. The number of workers assumes chunks of the usual
/// length. Longer ones are allowed for by counting the bytes on their way: `room` holds
/// whatever the chunks turn out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Shares {
    pub workers: usize,
    /// Packs to fill side by side.
    pub lanes: usize,
    /// Parts of a pack that may be filled, written or checksummed at any time.
    pub parts: usize,
    /// Whether the drive takes scattered requests as fast as long sequential ones.
    pub scattered: bool,
    /// Bytes for the workers and for chunks on their way through them.
    pub room: usize,
}
impl Shares {
    /// Workers, and the bytes they may have on their way.
    pub fn both(&self) -> (usize, usize) {
        (self.workers, self.room)
    }
    /// What is left when every worker needs this many more bytes than usual.
    pub fn beside(mut self, extra: usize) -> Self {
        let able = (self.room / 2).checked_div(extra).unwrap_or(usize::MAX);
        self.workers = self.workers.min(able).max(1);
        self.room -= self.workers * extra;
        self
    }
    /// What is left when this many bytes are set aside as a whole, at most half.
    pub fn aside(mut self, bytes: usize) -> Self {
        self.room -= bytes.min(self.room / 2);
        self
    }
    /// Workers for jobs that each hold this many bytes.
    pub fn workers_for(&self, bytes: usize) -> usize {
        self.workers.min(self.room / bytes).max(1)
    }
    /// Index pages. A commit keeps two caches of this many MiB.
    fn cache(memory: usize) -> usize {
        (memory / 21).clamp(1, 64)
    }
    /// Records read ahead, and the entries of the packs being written.
    fn records(memory: usize) -> usize {
        (memory / 16).clamp(2, 64)
    }
    /// Memory that does not depend on the chunks: the program itself, both index caches
    /// and the records.
    fn fixed(memory: usize) -> usize {
        let program = if memory < 64 { 6 } else { 8 };
        program + 2 * Self::cache(memory) + Self::records(memory)
    }
    /// MiB that one open pack holds. A part can exceed its size by one buffer. A hard disk
    /// needs each part once more in one piece.
    fn lane(parts: usize, scattered: bool) -> usize {
        let part = crate::sink::PART / MIB;
        parts * part + parts.div_ceil(4) * 2 + if scattered { 0 } else { part }
    }
    fn parts(memory: usize, scattered: bool) -> usize {
        match memory {
            ..64 => 2,
            64..128 => 3,
            _ if scattered => 6,
            _ => 4,
        }
    }
    fn new(limits: Limits, writing: Option<bool>) -> Self {
        let memory = limits.memory_mib;
        let scattered = writing.unwrap_or(false);
        let parts = Self::parts(memory, scattered);
        let free = memory - Self::fixed(memory);
        let left = |lanes: usize| free.saturating_sub(lanes * Self::lane(parts, scattered));
        let mut lanes = usize::from(writing.is_some());
        while scattered
            && lanes < MOST_LANES
            && left(lanes + 1) >= limits.threads.min(PER_LANE * lanes) * PER_WORKER_MIB
        {
            lanes += 1;
        }
        let mut room = left(lanes) * MIB;
        // Below the usual supply, more workers still help as long as each has one chunk.
        let mut able = room / (chunk_cost(BLOCK) + buffer::footprint(BLOCK));
        let mut workers = limits.threads.min(able).max(1);
        if writing.is_some() {
            // Each worker that writes keeps a compressor. Their tables are no buffers, so
            // they come out of the room, as long as one chunk of the longest kind still
            // fits beside them.
            let tables = crate::codec::WORK;
            let spare = room.saturating_sub(chunk_cost(crate::pages::CDC_MAX));
            able = able.min(room / (chunk_cost(BLOCK) + buffer::footprint(BLOCK) + tables));
            workers = workers.min(able).min(spare / tables).max(1);
            room -= (workers * tables).min(spare)
        }
        Self {
            workers,
            lanes,
            parts,
            scattered,
            room,
        }
    }
    /// MiB with which this many threads and every pack get their full share.
    fn wanted(threads: usize) -> usize {
        (1..)
            .map(|n| n * 32)
            .find(|&memory| {
                let free = memory - Self::fixed(memory).min(memory);
                let lanes = MOST_LANES * Self::lane(Self::parts(memory, true), true);
                let limits = Limits {
                    threads,
                    memory_mib: memory,
                    drive: Drive::Ssd,
                };
                free >= lanes + threads * PER_WORKER_MIB
                    && limits.benches() >= threads.min(BENCHES_BY_DEFAULT)
            })
            .unwrap_or(FEWEST_BY_DEFAULT_MIB)
    }
}
/// Memory for a chunk of this length from the moment it is read until it is passed on: the
/// chunk itself, its base, its new form and a scratch copy. Once done, it holds only two.
pub(crate) fn chunk_cost(len: usize) -> usize {
    4 * buffer::footprint(len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pages::CDC_MAX;
    #[test]
    fn shares_fit_every_limit() {
        for threads in (1..=256).step_by(3) {
            for writing in [None, Some(false), Some(true)] {
                let mut before = 0;
                for memory_mib in (LEAST_MIB..2048).step_by(8) {
                    let limits = Limits {
                        threads,
                        memory_mib,
                        drive: Drive::Auto,
                    };
                    limits.check().unwrap();
                    let s = Shares::new(limits, writing);
                    assert!((1..=threads).contains(&s.workers));
                    assert_eq!(s.lanes > 0, writing.is_some());
                    assert!(s.lanes <= if s.scattered { MOST_LANES } else { 1 });
                    let used = Shares::fixed(memory_mib)
                        + s.lanes * Shares::lane(s.parts, s.scattered)
                        + s.room / MIB;
                    assert!(used <= memory_mib, "{limits:?} {s:?}");
                    // One chunk of the longest kind must always fit.
                    assert!(s.room >= chunk_cost(CDC_MAX), "{limits:?} {s:?}");
                    // Extra packs never cost the first few workers.
                    assert!(s.workers >= before.min(PER_LANE), "{limits:?} {s:?}");
                    before = s.workers;
                }
            }
        }
    }
    #[test]
    fn automatic_memory_follows_ram_even_with_one_worker() {
        for threads in [1, 20, 64] {
            let budget = |bytes| {
                Limits::automatic(threads, Some(bytes))
                    .check()
                    .unwrap()
                    .memory_mib
            };
            assert_eq!(budget(32 << 30), (16 << 10).min(MOST_MIB));
            assert_eq!(budget(512 << 20), 256);
            assert_eq!(budget(48 << 20), LEAST_MIB);
            assert_eq!(budget(u64::MAX), MOST_MIB);
            assert!(Limits::automatic(threads, None).check().is_ok());
        }
    }
    #[test]
    fn defaults_follow_the_machine() {
        for threads in [1, 2, 4, 8, 16, 32, 64, 256] {
            let limits = Limits::with_threads(threads);
            limits.check().unwrap();
        }
        // The threads that count are limited, and so is what they can use.
        assert!(Shares::wanted(MOST_WORKERS) <= 1024);
        assert!(Shares::wanted(MOST_WORKERS) > Shares::wanted(32));
        // Unless the machine has little memory, commits after changes of columns get their
        // places as well.
        let wanted = |threads| Limits {
            threads,
            memory_mib: Shares::wanted(threads),
            drive: Drive::Auto,
        };
        for threads in [1, 2, 4, 8, 20, 32] {
            assert!(wanted(threads).benches() >= threads.min(BENCHES_BY_DEFAULT));
        }
        let few = Limits::with_threads(2).memory_mib;
        assert!(few <= Limits::with_threads(32).memory_mib);
    }
}
