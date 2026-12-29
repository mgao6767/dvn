use super::{Entry, Incoming, Store, Tables, alone};
use crate::{
    Result, bad,
    buffer::Buffer,
    codec::{self, Form},
    format::*,
    recent::Recent,
    table::Shape,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

/// A trial repair keeps the original indexes. Every record must fit back in
/// its old place and a compact pack must have exactly its original checksum.
#[derive(Default)]
pub(crate) struct Repairs(BTreeMap<Id, Replacement>);
struct Replacement {
    file: File,
    path: Temporary,
}
struct Temporary(PathBuf);

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl Replacement {
    fn copy(mut source: File, tmp: &Path) -> Result<Self> {
        let path = tmp.join(unique());
        let file = File::create_new(&path)?;
        let mut copy = Self {
            file,
            path: Temporary(path),
        };
        let mut buffer = Buffer::new(1 << 20);
        loop {
            let n = source.read(&mut buffer)?;
            if n == 0 {
                return Ok(copy);
            }
            crate::watch::read(n)?;
            copy.file.write_all(&buffer[..n])?;
        }
    }
}

impl Repairs {
    pub fn receiving(&self, store: &Store, dir: &Path, wanted: &[Id]) -> Store {
        let mut view = store.share();
        for (&id, copy) in &self.0 {
            view.replacements.insert(id, copy.path.0.clone());
        }
        view.incoming = Some(Box::new(Incoming {
            first: view.segments.len(),
            missing: wanted.iter().copied().collect(),
            dir: dir.to_owned(),
            packs: BTreeSet::new(),
        }));
        view
    }
    // Even the tag and base ID may be damaged. They are only hints. The
    // original pack checksum decides whether the proposed encoding is right.
    fn compressed(
        store: &Store,
        entry: Entry,
        bytes: &[u8],
        shape: impl FnOnce() -> Option<Shape>,
    ) -> Result<Option<Buffer>> {
        let delta = || -> Result<Option<Buffer>> {
            let Form::Delta(base) = store.form(entry)? else {
                return Ok(None);
            };
            store.entry(&base, Some(entry.len), (entry.segment, entry.offset))?;
            let (old, depth) = store.whole(base, entry.len, &Recent::default())?;
            Ok(codec::delta(bytes, &old, base, depth, bytes.len()))
        };
        let fits = |data: &Buffer| data.len() == entry.stored as usize;
        match delta() {
            Ok(Some(data)) if fits(&data) => return Ok(Some(data)),
            Err(e) if e.kind() != crate::ErrorKind::Integrity => return Err(e),
            _ => {}
        }
        if let Some(table) = store.columns(bytes, shape)
            && let Some(data) = alone(bytes, Some(&table)).filter(fits)
        {
            return Ok(Some(data));
        }
        Ok(codec::independent(bytes).filter(fits))
    }
    /// A copy from another repository may have been packed another way.
    /// Use its record when it fits, or try the local encoding of the same bytes.
    pub fn take(
        &mut self,
        store: &Store,
        tmp: &Path,
        incoming: &Store,
        key: Id,
        len: u32,
    ) -> Result<()> {
        let entry = store.entry(&key, Some(len), (store.segments.len(), 0))?;
        let other = incoming.entry(&key, Some(len), (incoming.segments.len(), 0))?;
        if entry.stored == other.stored {
            // The receiver checked this record against its ID when sealing the
            // pack. The trial checks it again with the local bases and index.
            let mut bytes = Buffer::new(other.stored as usize);
            crate::watch::read(bytes.len())?;
            read_at(
                &*incoming.pack_file(other.pack)?,
                &mut bytes,
                other.offset + 36,
            )?;
            return self.write(store, tmp, entry, key, &bytes);
        }
        let bytes = incoming.read(key, len)?;
        self.supply(store, tmp, key, &bytes, || Tables::shape(None, 0, &bytes))
            .map(drop)
    }
    /// The caller has hashed these bytes and found a damaged chunk with that ID.
    /// Return false if only the header could be restored. A remote may still
    /// have the original payload, for example a patch whose base ID was lost.
    pub fn supply(
        &mut self,
        store: &Store,
        tmp: &Path,
        key: Id,
        bytes: &[u8],
        shape: impl FnOnce() -> Option<Shape>,
    ) -> Result<bool> {
        let entry = store.entry(&key, Some(bytes.len() as u32), (store.segments.len(), 0))?;
        let encoded;
        let payload = if entry.stored == entry.len {
            bytes
        } else {
            encoded = Self::compressed(store, entry, bytes, shape)?;
            // A damaged header or base alone can make a sound payload unreadable.
            encoded.as_deref().unwrap_or_default()
        };
        self.write(store, tmp, entry, key, payload)?;
        Ok(!payload.is_empty())
    }
    fn write(
        &mut self,
        store: &Store,
        tmp: &Path,
        entry: Entry,
        key: Id,
        payload: &[u8],
    ) -> Result<()> {
        let copy = match self.0.entry(entry.pack) {
            std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::btree_map::Entry::Vacant(e) => {
                let source = store.open_pack(&store.dir, entry.pack)?;
                e.insert(Replacement::copy(source, tmp)?)
            }
        };
        copy.file.seek(SeekFrom::Start(entry.offset))?;
        copy.file.write_all(&key)?;
        copy.file.write_all(&entry.len.to_le_bytes())?;
        copy.file.write_all(payload)?;
        Ok(())
    }
    pub fn install(self, store: Store, check: impl FnOnce(&Store) -> Result<()>) -> Result<()> {
        if self.0.is_empty() {
            return Err(bad(
                "no matching working bytes could restore the damaged records",
            ));
        }
        let mut trial = Store::load(&store.dir, &[], store.profile, store.compact)?
            .with_dense(store.dense)
            .limited(store.limits);
        let mut ready = BTreeMap::new();
        for (id, copy) in self.0 {
            copy.file.sync_all()?;
            trial.replacements.insert(id, copy.path.0.clone());
            ready.insert(id, copy.path);
        }
        for segment in &store.segments {
            trial.include(&store.dir, segment.pack)?;
        }
        let dir = store.dir.clone();
        drop(store);
        check(&trial)?;
        drop(trial);
        crate::watch::check()?;
        io_fault("repair-install")?;
        // Each rename restores one original pack. An interruption needs no
        // rollback and the remaining packs can be repaired on the next run.
        for (id, copy) in ready {
            let path = dir.join(format!("{}.pack", hex(&id)));
            rename_entry(&copy.0, &path, true)?;
            stop("repair-renamed");
        }
        sync_dir(&dir)
    }
}
