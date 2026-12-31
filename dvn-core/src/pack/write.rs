use super::{COMPACT, END, Encoded, MAGIC, Store, TARGET, TARGET_ENTRIES, Writer};
use crate::{Result, buffer::Buffer, format::*, limits::Shares, sink::Sink};
use std::{collections::BTreeMap, fs::File, io::Write, path::Path};

/// Offset, stored length and logical length of each chunk in a pack.
type Entries = BTreeMap<Id, (u64, u32, u32)>;
pub(super) struct Pending {
    sink: Sink,
    path: TempPath,
    entries: Entries,
    end: u64,
}

/// How a writer spreads new chunks over packs that it fills side by side.
#[derive(Clone, Copy)]
pub struct Lanes {
    /// Packs open at once.
    pub most: usize,
    /// Bytes to store before opening another pack, so that small commits make only one.
    pub after: u64,
    /// Bytes to put in one pack before moving to the next.
    pub stripe: u64,
    /// Whether the drive takes scattered requests as fast as long sequential ones.
    pub scattered: bool,
    /// Parts of each pack that may be on their way to the drive.
    pub parts: usize,
}

impl From<Shares> for Lanes {
    fn from(shares: Shares) -> Self {
        Self {
            most: shares.lanes,
            after: 32 << 20,
            stripe: crate::sink::PART as u64,
            scattered: shares.scattered,
            parts: shares.parts,
        }
    }
}

impl Lanes {
    /// Keep the order of the records, which compaction relies on.
    pub fn in_order(self) -> Self {
        Self { most: 1, ..self }
    }
}

impl<'a> Writer<'a> {
    pub fn new(
        dir: &'a Path,
        tmp: &'a Path,
        store: &'a mut Store,
        (threads, room): (usize, usize),
        lanes: Lanes,
    ) -> Self {
        Self {
            dir,
            tmp,
            store,
            lanes,
            active: Vec::new(),
            turn: 0,
            given: 0,
            since: 0,
            packs: Vec::new(),
            payload: 0,
            base_bytes: 0,
            reused_history: 0,
            reused_pending: 0,
            threads,
            room,
            checked: true,
        }
    }
    pub fn add(&mut self, key: Id, bytes: Buffer, encoded: Encoded) -> Result<()> {
        self.base_bytes += encoded.base_bytes;
        if encoded.known {
            self.reused_history += bytes.len() as u64;
            return Ok(());
        }
        // Another path or an earlier chunk of this commit may have stored it meanwhile.
        if self.active.iter().any(|p| p.entries.contains_key(&key))
            || !self.packs.is_empty() && self.store.contains(&key)?
        {
            self.reused_pending += bytes.len() as u64;
            return Ok(());
        }
        let len = bytes.len() as u32;
        self.append(key, len, encoded.payload.unwrap_or(bytes))
    }
    pub(super) fn check_lengths(&self, stored: usize, len: u32) -> Result<()> {
        if !super::valid_lengths(self.store.profile, self.store.compact, stored, len) {
            return Err(crate::bad("invalid chunk lengths"));
        }
        Ok(())
    }

    pub(super) fn append(&mut self, key: Id, len: u32, payload: Buffer) -> Result<()> {
        self.check_lengths(payload.len(), len)?;
        self.choose()?;
        let stored = payload.len() as u32;
        let size = 36 + u64::from(stored);
        let p = &mut self.active[self.turn];
        p.entries.insert(key, (p.end, stored, len));
        let mut head = [0; crate::buffer::HEAD];
        head[..32].copy_from_slice(&key);
        head[32..].copy_from_slice(&len.to_le_bytes());
        io_fault("pack-write")?;
        p.sink.push(&head, payload)?;
        p.end += size;
        let full = p.end >= TARGET || p.entries.len() >= TARGET_ENTRIES;
        self.given += size;
        self.since += size;
        self.payload += u64::from(stored);
        if full {
            let p = self.active.remove(self.turn);
            self.turn = 0;
            self.given = 0;
            self.complete(vec![p])?;
        }
        Ok(())
    }
    /// Pick the pack for the next record and open one if needed.
    fn choose(&mut self) -> Result<()> {
        let open = self.active.len();
        if open == 0 || open < self.lanes.most && self.since >= self.lanes.after {
            let (mut file, path) = temporary(self.tmp.join(unique()))?;
            file.write_all(if self.store.compact { COMPACT } else { MAGIC })?;
            self.active.push(Pending {
                sink: Sink::new(
                    file,
                    &path,
                    self.store.compact,
                    !self.lanes.scattered,
                    self.lanes.parts,
                ),
                path,
                entries: BTreeMap::new(),
                end: 8,
            });
            (self.turn, self.given, self.since) = (open, 0, 0);
        } else if self.given >= self.lanes.stripe {
            (self.turn, self.given) = ((self.turn + 1) % open, 0);
        }
        Ok(())
    }
    /// Whether sealing has work to do that other writes to the drive would not slow down.
    pub fn seals_alongside(&self) -> bool {
        self.lanes.scattered && !self.active.is_empty()
    }
    /// Complete and check every open pack.
    pub fn seal(&mut self) -> Result<()> {
        let open = std::mem::take(&mut self.active);
        self.complete(open)
    }
    fn complete(&mut self, mut packs: Vec<Pending>) -> Result<()> {
        let (dir, compact) = (self.dir, self.store.compact);
        let finished = if packs.len() == 1 {
            vec![packs.remove(0).finish(dir, compact)]
        } else {
            std::thread::scope(|scope| {
                let threads: Vec<_> = packs
                    .into_iter()
                    .map(|p| scope.spawn(move || p.finish(dir, compact)))
                    .collect();
                threads
                    .into_iter()
                    .map(|t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
                    .collect()
            })
        };
        let finished = finished.into_iter().collect::<Result<Vec<_>>>()?;
        let mut written = Vec::new();
        for (key, entries) in &finished {
            self.store.include(dir, *key)?;
            let start = written.len();
            written.extend(
                entries
                    .iter()
                    .map(|(&object, &(offset, _, len))| (offset, object, len)),
            );
            written[start..].sort_unstable();
        }
        // Known before they are checked: whoever removes packs after an error finds them.
        self.packs.extend(finished.iter().map(|(key, _)| *key));
        if !self.checked {
            return Ok(());
        }
        let store = &*self.store;
        let (recent, limits) = store.shared((self.threads, self.room));
        crate::parallel::ordered(
            limits,
            |&(_, _, len)| store.cost(len as usize),
            |(_, object, len)| store.read_near(object, len, &recent).map(drop),
            |()| Ok(()),
            |push| written.into_iter().try_for_each(push),
        )
    }
}

impl Pending {
    /// Write the rest and publish the pack with its index.
    fn finish(self, dir: &Path, compact: bool) -> Result<(Id, Entries)> {
        let Self {
            path,
            sink,
            entries,
            ..
        } = self;
        let (file, digest) = sink.finish()?;
        let key = publish_pack(dir, compact, file, digest, path, &entries)?;
        Ok((key, entries))
    }
}
fn publish_pack(
    dir: &Path,
    compact: bool,
    mut file: File,
    digest: Option<blake3::Hash>,
    mut temporary: TempPath,
    entries: &Entries,
) -> Result<Id> {
    let count = (entries.len() as u64).to_le_bytes();
    let mut index = Vec::new();
    if let Some(digest) = digest {
        index.extend(digest.as_bytes())
    }
    index.extend(count);
    for (key, (offset, stored, len)) in entries {
        index.extend(key);
        index.extend(offset.to_le_bytes());
        index.extend(stored.to_le_bytes());
        index.extend(len.to_le_bytes());
    }
    let kind = if compact { b'K' } else { b'I' };
    let key = id(kind, &index);
    file.write_all(&[&END[..], &count, &key].concat())?;
    file.sync_all()?;
    drop(file);
    let path = dir.join(format!("{}.pack", hex(&key)));
    if path.try_exists()? {
        temporary.close()?
    } else {
        install_temporary(&mut temporary, &path, false)?;
        stop_at("pack-renamed", Some(&temporary));
    }
    io_fault("pack-index")?;
    publish(
        &dir.join(format!("{}.idx", hex(&key))),
        &frame(kind, &index)?,
    )?;
    Ok(key)
}
