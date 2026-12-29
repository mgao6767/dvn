//! Bound the batch by distinct ID and length pairs. A reused chunk is
//! checked on its first use, even if a later file falls in another batch.
use super::super::{Copied, Source};
use crate::{
    Repo, Result,
    format::Id,
    pack::{Check, Store},
};
use std::collections::HashSet;

const BATCH: usize = 1 << 20;

pub(super) struct Chunks<'a> {
    repo: &'a Repo,
    pub store: Store,
    used: Vec<Vec<u64>>,
    batch: Vec<(Id, u32)>,
    seen: HashSet<(Id, u32)>,
    copied: Copied,
}

impl<'a> Chunks<'a> {
    pub fn new(repo: &'a Repo) -> Result<Self> {
        Ok(Self {
            repo,
            store: repo.store()?,
            used: vec![Vec::new(); repo.state.packs.len()],
            batch: Vec::new(),
            seen: HashSet::new(),
            copied: Copied::default(),
        })
    }

    pub fn add(&mut self, source: &mut dyn Source, id: Id, len: u32) -> Result<()> {
        if self.seen.insert((id, len)) {
            self.batch.push((id, len));
            if self.batch.len() >= BATCH {
                self.seen.clear();
                self.flush(source)?;
            }
        }
        Ok(())
    }

    pub fn finish(mut self, source: &mut dyn Source) -> Result<Copied> {
        self.seen = HashSet::new();
        if !self.batch.is_empty() {
            self.flush(source)?;
        }
        Ok(self.copied)
    }

    /// Bring what a batch of incoming files lacks. Every chunk must then be
    /// here, at the length the file says. Sealing checked the incoming packs.
    /// Read reused chunks once before a branch can point to the new commits.
    fn flush(&mut self, source: &mut dyn Source) -> Result<()> {
        let Self {
            repo,
            store,
            used,
            batch,
            copied,
            ..
        } = self;
        let mut wanted = Vec::new();
        for (id, _) in batch.iter() {
            if !store.contains(id)? {
                wanted.push(*id);
            }
        }
        if !wanted.is_empty() {
            let (packs, tmp) = (repo.db.join("packs"), repo.db.join("tmp"));
            let (new, chunks, bytes) = source.chunks(store, &wanted, &packs, &tmp)?;
            copied.packs.extend(new);
            copied.chunks += chunks;
            copied.bytes += bytes;
        }
        let (recent, limits) = store.shared(repo.shares().both());
        crate::parallel::ordered(
            limits,
            |check: &Check| check.cost(store),
            |check| check.run(store, &recent),
            |()| Ok(()),
            |push| {
                for (id, len) in batch.drain(..) {
                    if let Some(check) = store.first_use(id, len, used)? {
                        push(check)?;
                    }
                }
                Ok(())
            },
        )
    }
}
