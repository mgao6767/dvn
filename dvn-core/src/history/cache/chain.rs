//! As in Git's split commit graph, each line names one immutable
//! layer, oldest first. Publishing the list makes all new layers visible.
use super::{Cache, Entry, SMALL, bloom};
use crate::{Repo, Result, bad, format::*};
use std::{
    collections::HashSet,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

const DIR: &str = "commit-graphs";
const CHAIN: &str = "commit-graph-chain";
const KIND: u8 = b'H';
const VERSION: u8 = 3;

fn directory(repo: &Repo, create: bool) -> Result<PathBuf> {
    let dir = repo.db.join(DIR);
    if create
        && let Err(e) = fs::create_dir(&dir)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(e.into());
    }
    let m = fs::symlink_metadata(&dir)?;
    if !m.is_dir() || crate::paths::link(&m) {
        return Err(bad("expected an ordinary commit-graphs folder"));
    }
    Ok(dir)
}
fn name(id: &Id) -> String {
    format!("graph-{}.graph", hex(id))
}
fn invalid() -> crate::Error {
    bad("invalid commit graph")
}

impl Cache {
    pub(super) fn load(repo: &Repo, room: usize, _reading: bool) -> Result<Self> {
        let dir = directory(repo, false)?;
        let (chain, _) = read_record(&dir.join(CHAIN), 65 * 64)?;
        let mut cache = Self {
            room,
            ..Self::default()
        };
        for line in std::str::from_utf8(&chain).map_err(|_| invalid())?.lines() {
            let key = parse(line)?;
            let path = dir.join(name(&key));
            if fs::symlink_metadata(&path)?.len() > (room / 2) as u64 {
                // Leave an index built with a larger budget intact.
                return Ok(Self::default());
            }
            let (bytes, _) = read_record(&path, room / 2)?;
            let mut r = Reader(unframe(&bytes, KIND, Some(key))?);
            let levels = match r.take(1)? {
                [VERSION] => true,
                [2] => false,
                _ => return Err(invalid()),
            };
            let start = cache.entries.len();
            while !r.0.is_empty() {
                let modified = r.u64()?;
                let generation = if levels { r.u32()? } else { 0 };
                let len = r.u32()? as usize;
                let n = u16::from_le_bytes(r.take(2)?.try_into().unwrap()) as usize;
                if !(48..=SMALL).contains(&len) || n > bloom::BYTES {
                    return Err(invalid());
                }
                if !cache.reserve(3 * (len + n) + 256) {
                    return Ok(Self::default());
                }
                let record = r.take(len)?;
                let id: Id = record[len - 32..].try_into().unwrap();
                let entry = Entry {
                    record: record.into(),
                    modified,
                    generation,
                    filter: r.take(n)?.into(),
                    layer: cache.layers.len(),
                    #[cfg(windows)]
                    present: false,
                };
                if cache.entries.insert(id, entry).is_some() {
                    return Err(invalid());
                }
            }
            let count = cache.entries.len() - start;
            cache.layers.push((key, count));
            if !levels {
                cache.changed += count;
            }
        }
        // Version 2 already has the commit records and filters. Derive the
        // levels from them and upgrade with the next normal publication.
        if cache.changed > 0 {
            cache.generations();
        }
        // Windows gives the lengths and times in one directory listing.
        // Elsewhere stat only the entries visited by the walk.
        #[cfg(windows)]
        if _reading {
            for file in fs::read_dir(repo.db.join("commits"))? {
                let file = file?;
                if let Some(id) = file.file_name().to_str().and_then(|s| parse(s).ok())
                    && let Some(entry) = cache.entries.get_mut(&id)
                    && let Ok(m) = file.metadata()
                {
                    entry.present = entry.matches(&m);
                }
            }
        }
        Ok(cache)
    }
    fn write(&self, dir: &Path) -> Result<()> {
        // If an old record acquired a filter or changed its stamp, include
        // its layer in the rewrite. Otherwise only fold in small tip layers.
        let mut counts = vec![0usize; self.layers.len() + 1];
        for entry in self.entries.values() {
            counts[entry.layer] += 1;
        }
        let mut keep = self
            .layers
            .iter()
            .zip(&counts)
            .take_while(|((_, old), count)| old == *count)
            .count();
        let mut size: usize = counts[keep..].iter().sum();
        while keep > 0 && 2 * size >= counts[keep - 1] {
            keep -= 1;
            size += counts[keep];
        }
        let mut ids: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| e.layer >= keep)
            .collect();
        ids.sort_unstable_by_key(|(id, _)| **id);
        let mut data = vec![VERSION];
        for (_, e) in ids {
            data.extend(e.modified.to_le_bytes());
            data.extend(e.generation.to_le_bytes());
            data.extend((e.record.len() as u32).to_le_bytes());
            data.extend((e.filter.len() as u16).to_le_bytes());
            data.extend(&*e.record);
            data.extend(&*e.filter);
        }
        let key = id(KIND, &data);
        let bytes = frame(KIND, &data)?;
        publish(&dir.join(name(&key)), &bytes)?;
        let mut chain = String::new();
        for id in self.layers[..keep].iter().map(|(id, _)| id).chain([&key]) {
            chain.push_str(&hex(id));
            chain.push('\n');
        }
        publish(&dir.join(CHAIN), chain.as_bytes())
    }
    pub fn publish(mut self, repo: &Repo) {
        if self.changed == 0 || self.entries.is_empty() {
            return;
        }
        self.generations();
        if let Ok(dir) = directory(repo, true)
            && self.write(&dir).is_ok()
            && repo.writable
        {
            // Only an exclusive writer may retire a layer under a reader.
            let _ = clean(&dir);
        }
    }
    /// Before gc prunes a commit, retire even orphaned layers that might
    /// contain it. Rebuild from the kept records collected during the sweep.
    pub fn maintain(mut self, repo: &Repo, prune: bool) -> Result<()> {
        if prune {
            remove(&repo.db.join("commit-graph"))?;
            if let Ok(dir) = directory(repo, false) {
                remove(&dir.join(CHAIN))?;
                clean(&dir)?;
            }
            self.layers.clear();
            for entry in self.entries.values_mut() {
                entry.layer = 0;
            }
            self.changed = self.entries.len();
        }
        self.publish(repo);
        Ok(())
    }
}
fn remove(path: &Path) -> Result<()> {
    if let Err(e) = fs::remove_file(path)
        && e.kind() != ErrorKind::NotFound
    {
        return Err(e.into());
    }
    Ok(())
}
fn clean(dir: &Path) -> Result<()> {
    let path = dir.join(CHAIN);
    let mut keep = HashSet::new();
    if path.try_exists()? {
        let (chain, _) = read_record(&path, 65 * 64)?;
        for line in std::str::from_utf8(&chain).map_err(|_| invalid())?.lines() {
            keep.insert(parse(line)?);
        }
    }
    for file in fs::read_dir(dir)? {
        let file = file?;
        let name = file.file_name();
        if let Some(key) = name
            .to_str()
            .and_then(|s| s.strip_prefix("graph-"))
            .and_then(|s| s.strip_suffix(".graph"))
            .and_then(|s| parse(s).ok())
            && !keep.contains(&key)
            && file.file_type()?.is_file()
        {
            remove(&file.path())?;
        }
    }
    Ok(())
}
