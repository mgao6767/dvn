//! Receive objects for fetch, clone and push. On success the caller can
//! publish the packs and references together. Until then no branch moves.
mod chunks;
mod plan;

use super::{Copied, Source};
use crate::{
    Repo, Result, bad,
    format::*,
    history::Trees,
    model::Commit,
    pack::Store,
    pages::{self, Level},
};
use chunks::Chunks;
use plan::Plan;
use std::{collections::BTreeSet, path::Path};

/// A fetch can index the commits and trees it checked during transfer.
#[derive(Default)]
pub(super) struct Received {
    pub copied: Copied,
    pub commits: Vec<(Id, Commit)>,
    pub trees: Trees,
}

impl Repo {
    pub(super) fn receive(
        &mut self,
        source: &mut dyn Source,
        tips: &[Id],
        branch: Option<Id>,
    ) -> Result<Received> {
        self.mutation()?;
        let Plan {
            commits,
            level,
            trees,
            loaded,
            files,
            required,
        } = Plan::discover(self, source, tips, branch)?;
        let cached = source.files(&files)?;
        let mut room = self.limits.ahead();
        if !cached.is_empty() {
            room -= crate::wire::Incoming::ROOM;
        }
        let records = Records::with_room(&self.db.join("manifests"), room);
        let (mut copied, newly) = self.take_files(source, &records, files, &required, cached)?;
        stop("receive-chunks");
        for tree in trees {
            carry(source.manifests(), &records, tree, b"T")?
        }
        records.flush()?;

        // The header must describe the commits before any of them is visible.
        if level != Level::Plain {
            self.raise(level)?
        }
        let records = Records::new(&self.db.join("commits"), self.limits);
        for (id, commit) in &commits {
            let (kind, data) = commit.record()?;
            if records.put(kind, &data)? != *id {
                return Err(bad("commit ID differs after transfer"));
            }
        }
        records.flush()?;
        stop("receive-records");
        copied.commits = commits.len() as u64;
        copied.forgotten = newly.len() as u64;
        if !newly.is_empty() {
            self.forgotten.extend(newly);
            crate::forget::save(&self.db, &self.forgotten)?
        }
        Ok(Received {
            copied,
            commits,
            trees: loaded,
        })
    }

    /// Retain the record of a forgotten file so its size remains known.
    /// Never let an incoming branch tip depend on forgotten bytes.
    fn take_files(
        &self,
        source: &mut dyn Source,
        records: &Records,
        files: Vec<(Id, bool)>,
        required: &BTreeSet<Id>,
        cached: pages::Loaded,
    ) -> Result<(Copied, BTreeSet<Id>)> {
        let theirs = source.manifests().to_path_buf();
        let copy = |id, kinds: &[u8]| {
            for &kind in kinds {
                if let Some(data) = cached.get(&(kind, id)) {
                    if records.put(kind, data)? != id {
                        return Err(bad("record ID differs after transfer"));
                    }
                    return Ok(());
                }
            }
            carry(&theirs, records, id, kinds)
        };
        let mut chunks = Chunks::new(self)?;
        let mut newly = BTreeSet::new();
        let mut kept_out = 0;
        for (file, all) in files {
            if !all {
                copy(file, b"F")?;
                kept_out += 1;
                continue;
            }
            if source.forgotten(&file) {
                if required.contains(&file) {
                    return Err(bad(
                        "the last commit of a branch names content that was forgotten",
                    ));
                }
                if !self.whole(&chunks.store, file) {
                    copy(file, b"F")?;
                    newly.insert(file);
                }
                continue;
            }
            let mut lists = Vec::new();
            pages::visit(
                &theirs,
                self.profile,
                file,
                Some(&cached),
                |page| lists.push(page),
                |id, len| chunks.add(source, id, len),
            )?;
            for page in lists {
                copy(page, b"LN")?
            }
            copy(file, b"F")?;
        }
        let mut copied = chunks.finish(source)?;
        copied.kept_out = kept_out;
        Ok((copied, newly))
    }

    /// Whether the content of a file is here in full.
    fn whole(&self, store: &Store, file: Id) -> bool {
        let dir = self.db.join("manifests");
        let here = |chunk: Id, _| match store.contains(&chunk)? {
            true => Ok(()),
            false => Err(bad("a chunk is not here")),
        };
        pages::visit(&dir, self.profile, file, None, |_| {}, here).is_ok()
    }
}

/// Put a record that was read and checked in another repository into this one.
fn carry(from: &Path, to: &Records, id: Id, kinds: &[u8]) -> Result<()> {
    let raw = read_small(&from.join(hex(&id)))?;
    let kind = *raw.get(5).ok_or_else(|| bad("a record is cut short"))?;
    if !kinds.contains(&kind) {
        return Err(bad("a record is of another kind than its place says"));
    }
    to.put(kind, unframe(&raw, kind, Some(id))?)?;
    Ok(())
}
