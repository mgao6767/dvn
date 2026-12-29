//! File incoming records under the IDs computed here. A live
//! connection answers one question at a time. An HTTP push can
//! carry answers to several earlier questions together.

use super::{
    BASES, CHUNK, CHUNKS, DEPTHS, DEPTHS_NAMED, END, FAILED, FILES, FORGOTTEN, HISTORY, MANY, Pipe,
    RECORD, TREES, confused, failure, files, history, read_ids,
};
use crate::{
    Limits, Result,
    buffer::Buffer,
    format::{Id, Records},
    pack::Store,
    remote::{Have, Source},
};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    path::{Path, PathBuf},
};

/// Own the private folder as soon as it exists, even if creating
/// one of its subfolders fails.
pub(crate) struct Scratch {
    pub(crate) root: PathBuf,
    pub(crate) commits: PathBuf,
    pub(crate) manifests: PathBuf,
}

impl Scratch {
    pub(crate) fn new() -> Result<Self> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!("dvn-far-{}-{nanos}", std::process::id()));
        #[cfg(unix)]
        let builder = {
            let mut builder = fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder
        };
        #[cfg(not(unix))]
        let builder = fs::DirBuilder::new();
        builder.create(&dir)?;
        let folder = Self {
            commits: dir.join("commits"),
            manifests: dir.join("manifests"),
            root: dir,
        };
        fs::create_dir(&folder.commits)?;
        fs::create_dir(&folder.manifests)?;
        Ok(folder)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub(crate) struct Incoming {
    pub(crate) dir: Scratch,
    commits: Records,
    manifests: Records,
    forgotten: BTreeSet<Id>,
}

impl Incoming {
    pub(crate) fn new(limits: Limits) -> Result<Self> {
        let dir = Scratch::new()?;
        Ok(Self {
            commits: Records::new(&dir.commits, limits),
            manifests: Records::new(&dir.manifests, limits),
            dir,
            forgotten: BTreeSet::new(),
        })
    }

    /// Records are safe to file by content. A notice about a missing
    /// file has no content to check, so keep it with its own answer.
    pub(crate) fn read(
        &self,
        question: u8,
        mut next: impl FnMut() -> Result<(u8, Vec<u8>)>,
    ) -> Result<BTreeSet<Id>> {
        let (kinds, records): (&[u8], _) = match question {
            HISTORY => (b"CM", &self.commits),
            TREES => (b"T", &self.manifests),
            FILES => (b"FLN", &self.manifests),
            _ => return Err(confused()),
        };
        let mut forgotten = BTreeSet::new();
        loop {
            let (tag, body) = next()?;
            match tag {
                RECORD => {
                    let (kind, payload) = body.split_first().ok_or_else(confused)?;
                    if !kinds.contains(kind) {
                        return Err(confused());
                    }
                    records.put(*kind, payload)?;
                }
                FORGOTTEN if question == FILES => forgotten.extend(read_ids(&body)?),
                END => return Ok(forgotten),
                _ => return Err(confused()),
            }
        }
    }

    pub(crate) fn flush(&self) -> Result<()> {
        self.commits.flush()?;
        self.manifests.flush()
    }

    pub(crate) fn note_forgotten(
        &mut self,
        asked: &[(Id, bool)],
        reported: BTreeSet<Id>,
    ) -> Result<()> {
        if !reported.is_empty() {
            let wanted: HashSet<_> = asked.iter().map(|(id, _)| id).collect();
            if !reported.iter().all(|id| wanted.contains(id)) {
                return Err(confused());
            }
            self.forgotten.extend(reported);
        }
        Ok(())
    }

    pub(crate) fn forgotten(&self, id: &Id) -> bool {
        self.forgotten.contains(id)
    }
}

impl Pipe {
    fn answer(&mut self) -> Result<(u8, Vec<u8>)> {
        match self.next()? {
            (FAILED, body) => Err(failure(&body)),
            message => Ok(message),
        }
    }
}

/// A repository at the other end of a connection.
pub(crate) struct Far<'a> {
    pipe: &'a mut Pipe,
    incoming: Incoming,
}

impl<'a> Far<'a> {
    pub(crate) fn new(pipe: &'a mut Pipe, limits: Limits) -> Result<Self> {
        Ok(Self {
            pipe,
            incoming: Incoming::new(limits)?,
        })
    }

    fn records(&mut self, question: u8, body: impl AsRef<[u8]>) -> Result<BTreeSet<Id>> {
        self.pipe.send(question, body.as_ref())?;
        // The list of commits we have can be large.
        drop(body);
        let forgotten = self.incoming.read(question, || self.pipe.answer())?;
        self.incoming.flush()?;
        Ok(forgotten)
    }

    /// Tell the sender which bases are already here. Release the list
    /// and its depths before taking the chunks into the store.
    fn ask_chunks(&mut self, store: &Store, part: &[Id]) -> Result<()> {
        self.pipe.send(CHUNKS, part.as_flattened())?;
        let (tag, body) = self.pipe.answer()?;
        let bases = match tag {
            BASES => read_ids(&body)?,
            _ => return Err(confused()),
        };
        let depths = store.depths(bases)?;
        if self.pipe.turns {
            // The answer ended with the bases. The question goes again, and with it
            // the chunks that are here, by their IDs.
            let mut named = Vec::new();
            for (base, depth) in bases.iter().zip(&depths) {
                if let Some(depth) = depth {
                    named.extend(base);
                    named.push(*depth)
                }
            }
            self.pipe.send(CHUNKS, part.as_flattened())?;
            self.pipe.send(DEPTHS_NAMED, &named)?
        } else {
            // 255 says that a chunk is not here.
            let depths: Vec<u8> = depths.iter().map(|d| d.unwrap_or(255)).collect();
            self.pipe.send(DEPTHS, &depths)?
        }
        Ok(())
    }
}

impl Source for Far<'_> {
    fn commits(&self) -> &Path {
        &self.incoming.dir.commits
    }
    fn manifests(&self) -> &Path {
        &self.incoming.dir.manifests
    }
    fn history(&mut self, tips: &[Id], have: &mut Have<'_>) -> Result<()> {
        self.records(HISTORY, history(tips, &have.tips)).map(drop)
    }
    fn trees(&mut self, all: &[Id]) -> Result<()> {
        for part in all.chunks(MANY) {
            self.records(TREES, part.as_flattened())?;
        }
        Ok(())
    }
    fn files(&mut self, all: &[(Id, bool)]) -> Result<()> {
        for part in all.chunks(MANY) {
            let forgotten = self.records(FILES, files(part))?;
            self.incoming.note_forgotten(part, forgotten)?
        }
        Ok(())
    }
    fn forgotten(&self, id: &Id) -> bool {
        self.incoming.forgotten(id)
    }
    fn chunks(
        &mut self,
        store: &mut Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        let (mut packs, mut chunks, mut bytes) = (Vec::new(), 0, 0);
        for part in wanted.chunks(MANY) {
            self.ask_chunks(store, part)?;
            let pipe = &mut *self.pipe;
            let wanted: BTreeSet<&Id> = part.iter().collect();
            let got = store.accept(dir, tmp, |take| {
                loop {
                    let (tag, body) = pipe.answer()?;
                    match tag {
                        CHUNK if body.len() >= 36 => {
                            let key: Id = body[..32].try_into().unwrap();
                            if !wanted.contains(&key) {
                                return Err(confused());
                            }
                            let len = u32::from_le_bytes(body[32..36].try_into().unwrap());
                            take(key, len, Buffer::copy(&body[36..]))?
                        }
                        END => return Ok(()),
                        _ => return Err(confused()),
                    }
                }
            })?;
            packs.extend(got.0);
            chunks += got.1;
            bytes += got.2
        }
        Ok((packs, chunks, bytes))
    }
}
