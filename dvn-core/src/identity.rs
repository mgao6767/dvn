//! IDs that can be compared between repositories. The Gear profile already stores
//! these IDs. Fixed files keep their original manifests and are cut again in memory
//! when somebody asks for an ID, never when writing the history.
use crate::{
    Profile, Repo, Result, bad,
    format::{BLOCK, Id, Reader, frame, hex, id, publish, read_small, stop, unframe},
    gear::Gear,
    model::{Tree, tree_id},
    pack::Store,
    pages::{self, Builder},
};
use std::collections::{BTreeMap, BTreeSet};

/// The bytes arrive in fixed blocks, in order, from either the working file or a pack.
/// A cut can cross several blocks. Keep the unfinished chunk for the next call.
pub(crate) struct FileId {
    gear: Gear,
    pending: Vec<u8>,
    builder: Builder<'static>,
}

impl FileId {
    pub fn new() -> Self {
        Self {
            gear: Gear::new(BLOCK),
            pending: Vec::new(),
            builder: Builder::new(Profile::Gear, None),
        }
    }
    pub fn push(&mut self, bytes: &[u8]) -> Result<()> {
        self.pending.extend_from_slice(bytes);
        self.cut(false)
    }
    fn cut(&mut self, last: bool) -> Result<()> {
        let mut rest = self.pending.as_slice();
        // Wait for a full window so the next block never makes us scan it again.
        while !rest.is_empty() && (last || rest.len() >= self.gear.max()) {
            let n = self.gear.first_cut(rest).unwrap_or(rest.len());
            self.builder.push(id(b'B', &rest[..n]), n as u32)?;
            rest = &rest[n..];
        }
        self.pending.drain(..self.pending.len() - rest.len());
        Ok(())
    }
    pub fn finish(mut self) -> Result<Id> {
        self.cut(true)?;
        self.builder.finish()
    }
}

/// Keep only the two IDs when forgetting a fixed file. Until G lists it the
/// contents are authoritative, even if a previous attempt got this far.
pub(crate) fn remember(repo: &Repo, gone: &BTreeSet<Id>) -> Result<()> {
    if repo.profile == Profile::Fixed {
        let store = repo.store()?;
        for &file in gone {
            let public = stored(repo, &store, file)?;
            let path = repo.db.join(format!("forgotten-{}", hex(&file)));
            publish(&path, &frame(b'D', &[file, public].concat())?)?;
        }
        stop("forget-ids");
    }
    Ok(())
}

/// A clone or a repository that used an older dvn to forget the file may
/// have only the F record. For a short file that is enough.
pub(crate) fn forgotten(repo: &Repo, file: Id) -> Result<Option<Id>> {
    match recorded(repo, file)? {
        Some(public) => Ok(Some(public)),
        None => pages::short_gear_id(&repo.db.join("manifests"), file),
    }
}

/// Check the optional record on its own. A file that no commit names any
/// longer can still be on the list of forgotten content after a collection.
pub(crate) fn recorded(repo: &Repo, file: Id) -> Result<Option<Id>> {
    let path = repo.db.join(format!("forgotten-{}", hex(&file)));
    if !path.try_exists()? {
        return Ok(None);
    }
    let raw = read_small(&path)?;
    let mut r = Reader(unframe(&raw, b'D', None)?);
    if r.id()? != file {
        return Err(bad("wrong file in forgotten ID record"));
    }
    let public = r.id()?;
    r.end()?;
    Ok(Some(public))
}

/// Only fixed files need converting. Up to the minimum Gear length both profiles
/// have exactly the same chunks, so their IDs suffice even without reading a pack.
pub(crate) fn stored(repo: &Repo, store: &Store, file: Id) -> Result<Id> {
    let dir = repo.db.join("manifests");
    let mut cursor = pages::Cursor::open(&dir, Profile::Fixed, file)?;
    let mut result = FileId::new();
    while let Some((chunk, size)) = cursor.next(|_| {})? {
        if cursor.size <= pages::CDC_MIN as u64 {
            result.builder.push(chunk, size)?;
        } else {
            result.push(&store.read(chunk, size)?)?;
        }
    }
    result.finish()
}

/// A walk through history sees many files again, also under different names.
/// Keep a bounded set of translations for this walk alone.
#[derive(Default)]
pub(crate) struct DataIds {
    store: Option<Store>,
    files: BTreeMap<Id, Id>,
}

impl DataIds {
    fn file(&mut self, repo: &Repo, file: Id) -> Result<Option<Id>> {
        if let Some(id) = self.files.get(&file) {
            return Ok(Some(*id));
        }
        if repo.forgotten.contains(&file) {
            return forgotten(repo, file);
        }
        let store = match &self.store {
            Some(store) => store,
            None => self.store.insert(repo.store()?),
        };
        let id = stored(repo, store, file)?;
        if self.files.len() >= repo.limits.ahead() / 128 {
            self.files.clear();
        }
        self.files.insert(file, id);
        Ok(Some(id))
    }
    pub fn data(&mut self, repo: &Repo, key: Id, mut files: Tree) -> Result<(Id, Profile)> {
        if repo.profile == Profile::Gear {
            return Ok((key, Profile::Gear));
        }
        for file in files.values_mut() {
            let Some(public) = self.file(repo, *file)? else {
                // Never mix the two kinds of file ID in one tree.
                return Ok((key, Profile::Fixed));
            };
            *file = public;
        }
        Ok((tree_id(&files)?, Profile::Gear))
    }
}
