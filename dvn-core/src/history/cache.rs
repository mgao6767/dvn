//! Disposable commit records and changed-path filters. Only a log can
//! take a record from here. A writer always checks the original.
mod chain;
use super::{Key, Trees, bloom};
use crate::{
    Repo, Result,
    format::*,
    model::{Commit, Tree},
};
use std::{collections::HashMap, fs, time::UNIX_EPOCH};

const SMALL: usize = 4096;
pub(super) const START: usize = 32;

struct Entry {
    record: Box<[u8]>,
    modified: u64,
    generation: u32,
    filter: Box<[u8]>,
    layer: usize,
    #[cfg(windows)]
    present: bool,
}
fn modified(m: &fs::Metadata) -> Option<u64> {
    m.modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos()
        .try_into()
        .ok()
}
impl Entry {
    fn matches(&self, m: &fs::Metadata) -> bool {
        m.is_file()
            && !crate::paths::link(m)
            && m.len() == self.record.len() as u64
            && modified(m) == Some(self.modified)
    }
}

#[derive(Default)]
pub(crate) struct Cache {
    visited: usize,
    entries: HashMap<Id, Entry>,
    layers: Vec<(Id, usize)>,
    changed: usize,
    bytes: usize,
    room: usize,
}
impl Cache {
    /// Git's topological levels. Missing parents leave the level unknown.
    /// Walk iteratively so even a very old branch fits the call stack.
    fn generations(&mut self) {
        let mut open: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| e.generation == 0)
            .map(|(&id, _)| (id, false))
            .collect();
        let mut seen = std::collections::HashSet::new();
        while let Some((id, finish)) = open.pop() {
            let Some(entry) = self.entries.get(&id) else {
                continue;
            };
            if entry.generation != 0 || !finish && !seen.insert(id) {
                continue;
            }
            let Ok(commit) = Commit::from_record(&entry.record, id) else {
                continue;
            };
            if !finish && commit.parent.is_some() {
                open.push((id, true));
                open.extend(commit.parents().map(|p| (p, false)));
                continue;
            }
            let level = commit.parents().try_fold(1, |level, p| {
                let generation = self.entries.get(&p)?.generation;
                (generation != 0).then(|| level.max(generation.saturating_add(1)))
            });
            if let Some(level) = level {
                let entry = self.entries.get_mut(&id).unwrap();
                entry.generation = level;
                entry.layer = self.layers.len();
            }
        }
    }
    pub(super) fn generation(&self, id: Id) -> u32 {
        self.entries
            .get(&id)
            .map(|e| e.generation)
            .filter(|&n| n != 0)
            .unwrap_or(u32::MAX)
    }
    /// One copy in the map and room to frame and publish a merged layer.
    fn reserve(&mut self, bytes: usize) -> bool {
        if self.bytes + bytes > self.room {
            return false;
        }
        self.bytes += bytes;
        true
    }
    pub fn open(repo: &Repo, reading: bool) -> Self {
        let room = repo.limits.ahead() / 2;
        Self::load(repo, room, reading).unwrap_or_else(|_| Self {
            room,
            ..Self::default()
        })
    }
    pub fn get(&self, repo: &Repo, id: Id) -> Option<Commit> {
        let entry = self.entries.get(&id)?;
        if repo.git.merges.contains_key(&id) {
            return None;
        }
        #[cfg(windows)]
        let present = entry.present;
        #[cfg(not(windows))]
        let present = fs::symlink_metadata(repo.db.join("commits").join(hex(&id)))
            .is_ok_and(|m| entry.matches(&m));
        if !present {
            return None;
        }
        Commit::from_record(&entry.record, id).ok()
    }
    pub fn read(&mut self, repo: &Repo, id: Id) -> Result<Commit> {
        // Short logs should not even open the index.
        if self.visited == START {
            *self = Self::open(repo, true);
            self.visited = START;
        }
        self.visited += 1;
        if self.visited <= START || repo.git.merges.contains_key(&id) {
            return repo.commit_obj(id);
        }
        if let Some(commit) = self.get(repo, id) {
            return Ok(commit);
        }
        self.original(repo, id)
    }
    pub fn original(&mut self, repo: &Repo, id: Id) -> Result<Commit> {
        let path = repo.db.join("commits").join(hex(&id));
        let (record, metadata) = read_record(&path, LIMIT + 48)?;
        let commit = Commit::from_record(&record, id)?;
        self.insert(id, record, &metadata);
        Ok(commit)
    }
    fn insert(&mut self, id: Id, record: Vec<u8>, m: &fs::Metadata) {
        let Some(time) = modified(m) else { return };
        if record.len() > SMALL
            || record.len() as u64 != m.len()
            || !m.is_file()
            || crate::paths::link(m)
            || self
                .entries
                .get(&id)
                .is_some_and(|e| e.modified == time && e.record.as_ref() == record)
        {
            return;
        }
        // Superseded entries are removed when their layer is rewritten.
        if !self.reserve(3 * record.len() + 256) {
            self.entries.remove(&id);
            return;
        }
        self.entries.insert(
            id,
            Entry {
                record: record.into_boxed_slice(),
                modified: time,
                generation: 0,
                filter: Box::default(),
                layer: self.layers.len(),
                #[cfg(windows)]
                present: true,
            },
        );
        self.changed += 1;
    }
    // Fetch already parsed and verified these commits. Use their canonical
    // records and the stamps of the files just installed here.
    pub fn fetched(repo: &Repo, commits: &[(Id, Commit)], mut trees: Trees) {
        if commits.is_empty() {
            return;
        }
        let mut cache = Self::open(repo, false);
        let keys: HashMap<_, _> = commits.iter().map(|(id, c)| (*id, c.tree)).collect();
        let dir = repo.db.join("commits");
        for &(id, ref commit) in commits {
            if commit.message.len() > SMALL {
                continue;
            }
            if let Ok((kind, payload)) = commit.record()
                && payload.len() + 48 <= SMALL
                && let Ok(record) = frame(kind, &payload)
                && record.ends_with(&id)
                && let Ok(m) = fs::symlink_metadata(dir.join(hex(&id)))
            {
                cache.insert(id, record, &m);
                if cache.needs_filter(id)
                    && let Ok(files) = trees.load(repo, id, commit.tree)
                {
                    cache.compare(repo, id, commit.parent, &files, &keys, &mut trees);
                }
            }
        }
        cache.publish(repo);
    }
    pub(crate) fn needs_filter(&self, id: Id) -> bool {
        self.entries.get(&id).is_some_and(|e| e.filter.is_empty())
    }
    /// The first parent may be on the boundary of a fetch. An unavailable
    /// tree leaves the ordinary comparison in place.
    pub fn compare(
        &mut self,
        repo: &Repo,
        id: Id,
        parent: Option<Id>,
        new: &Tree,
        keys: &HashMap<Id, Id>,
        trees: &mut Trees,
    ) {
        if !self.needs_filter(id) {
            return;
        }
        match parent {
            None => self.note(id, &Tree::new(), new),
            Some(p) => {
                let key = keys
                    .get(&p)
                    .copied()
                    .or_else(|| repo.commit_obj(p).ok().map(|c| c.tree));
                if let Some(key) = key
                    && let Ok(old) = trees.load(repo, p, key)
                {
                    self.note(id, &old, new);
                }
            }
        }
    }
    pub fn note(&mut self, id: Id, old: &Tree, new: &Tree) {
        if !self.needs_filter(id) {
            return;
        }
        let filter = bloom::changed(old, new);
        if self.reserve(3 * filter.len()) {
            let entry = self.entries.get_mut(&id).unwrap();
            if entry.layer < self.layers.len() {
                self.changed += 1;
                entry.layer = self.layers.len();
            }
            entry.filter = filter;
        }
    }
    pub fn unchanged(&self, id: Id, keys: &[Key]) -> bool {
        self.entries.get(&id).is_some_and(|entry| {
            !entry.filter.is_empty() && keys.iter().all(|key| !key.possible(&entry.filter))
        })
    }
    pub fn retain(&mut self, keys: &HashMap<Id, Id>) {
        self.entries.retain(|id, _| keys.contains_key(id));
    }
    pub fn save(self, repo: &Repo) {
        if self.changed >= super::PAGE {
            self.publish(repo);
        }
    }
}
