use super::{Side, Source, offsets};
use crate::{
    Error, Result, buffer::Buffer, format::*, model::Manifest, pack::Store, recent::Recent,
    rows::Text,
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::PathBuf,
    sync::Arc,
};

pub(super) enum Origin<'a> {
    Stored(&'a Store),
    Working(File),
}

impl<'a> Source<'a> {
    /// All readers of the same file, and those of the other version, share `recent`.
    pub fn new(
        m: &'a Manifest,
        store: &'a Store,
        working: Option<PathBuf>,
        recent: Arc<Recent>,
    ) -> Self {
        Self {
            chunks: &m.chunks,
            offsets: offsets(m),
            store,
            working,
            recent,
        }
    }
    /// Length of the longest chunk that reaches into this range.
    pub(super) fn longest(&self, range: &Range<u64>) -> usize {
        if range.is_empty() {
            return 0;
        }
        let first = self.offsets.partition_point(|&at| at <= range.start) - 1;
        let end = self.offsets.partition_point(|&at| at < range.end);
        let chunks = self.chunks.get(first..end).unwrap_or(&[]);
        chunks.iter().map(|c| c.1).max().unwrap_or(0) as usize
    }
    pub fn side(&self) -> Result<Side<'_>> {
        Ok(Side {
            chunks: self.chunks,
            offsets: &self.offsets,
            origin: match &self.working {
                Some(path) => Origin::Working(File::open(path)?),
                None => Origin::Stored(self.store),
            },
            held: Default::default(),
            recent: &self.recent,
            last: 0,
            pair: false,
        })
    }
}

/// Both versions for a job that goes back and forth in them.
pub(super) fn sides<'a>(old: &'a Source<'_>, new: &'a Source<'_>) -> Result<(Side<'a>, Side<'a>)> {
    Ok((old.side()?.pair(), new.side()?.pair()))
}

/// Bytes that one worker compares at a time.
pub(super) const PART: u64 = 4 << 20;

impl<'a> Side<'a> {
    /// Hold two chunks, for a reader that goes back and forth across a boundary.
    pub fn pair(mut self) -> Self {
        self.pair = true;
        self
    }
    pub(super) fn index(&self, at: u64) -> usize {
        self.offsets.partition_point(|&start| start <= at) - 1
    }
    fn load(&mut self, n: usize) -> Result<&[u8]> {
        let there = |held: &Option<(usize, _)>| held.as_ref().is_some_and(|held| held.0 == n);
        let slot = match self.held.iter().position(there) {
            Some(slot) => slot,
            None if self.pair => 1 - self.last,
            None => 0,
        };
        self.last = slot;
        let held = &mut self.held[slot];
        if !there(held) {
            // Give the old chunk back before the next one needs memory.
            *held = None;
        }
        let (_, bytes) = match held {
            Some(held) => held,
            None => {
                let (key, len) = self.chunks[n];
                let bytes = match &mut self.origin {
                    Origin::Stored(store) => store.read_near(key, len, self.recent)?,
                    Origin::Working(file) => {
                        crate::watch::read(len as usize)?;
                        let mut bytes = Buffer::new(len as usize);
                        file.seek(SeekFrom::Start(self.offsets[n]))?;
                        file.read_exact(&mut bytes)?;
                        if id(b'B', &bytes) != key {
                            return Err(Error::conflict("a file changed while it was read")
                                .named("file-changed-during-read"));
                        }
                        Arc::new(bytes)
                    }
                };
                held.insert((n, bytes))
            }
        };
        Ok(bytes)
    }
    // Bytes from `at` to the end of its chunk or of the range.
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        let n = self.index(at);
        let start = self.offsets[n];
        let stop = self.offsets[n + 1].min(end);
        Ok(&self.load(n)?[(at - start) as usize..(stop - start) as usize])
    }
    // Bytes before `at` back to the start of their chunk or of the range.
    fn before(&mut self, at: u64, begin: u64) -> Result<&[u8]> {
        let n = self.index(at - 1);
        let start = self.offsets[n];
        let from = start.max(begin);
        Ok(&self.load(n)?[(from - start) as usize..(at - start) as usize])
    }
}

impl Text for Side<'_> {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        Side::after(self, at, end)
    }
    fn before(&mut self, at: u64, begin: u64) -> Result<&[u8]> {
        Side::before(self, at, begin)
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        let n = self.index(at);
        (
            self.chunks[n].0,
            at - self.offsets[n],
            self.offsets[n + 1] - at,
        )
    }
}
pub(super) fn size(source: &Source<'_>) -> u64 {
    *source.offsets.last().unwrap()
}
