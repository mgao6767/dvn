//! Choose which chunks to send and accept them into the receiving store.
use super::{
    Store, TARGET_ENTRIES, Writer,
    compact::{FAR, Foreign},
    write::Lanes,
};
use crate::{
    Limits, Profile, Result, bad,
    buffer::Buffer,
    codec::{self, Form},
    format::*,
};
use std::{fs, path::Path};

impl Store {
    /// Take over from the store of another repository the chunks of `wanted` that are not
    /// here, into new packs in `dir`. Returns the packs, and how many chunks and stored
    /// bytes they got.
    ///
    /// A record is copied as it is if all that it builds on is here, or came before it, in
    /// a form that keeps it within the depth that a reader allows. Otherwise the chunk is
    /// read from wherever its parts are and stored standing alone. No chunk is stored
    /// twice: a record must come after what it builds on, and a second copy of a chunk in
    /// a later pack would come after records that build on the first.
    ///
    /// Sealing reads every new chunk back with the packs of this store, and so checks each
    /// against its ID. After an error the new packs are removed.
    pub fn adopt(
        &mut self,
        from: &Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        // Where each chunk lies, in the order in which the records lie.
        let mut todo: Vec<Foreign> = Vec::new();
        let mut listed = std::collections::HashSet::new();
        for key in wanted {
            if self.contains(key)? || !listed.insert(*key) {
                continue;
            }
            let e = from
                .find(key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(key))))?;
            todo.push((e.segment, e.offset, e.pack, *key, e.stored, e.len))
        }
        drop(listed);
        todo.sort_unstable();
        let compact = self.compact;
        // How deep each new chunk is: how many others lie between it and one that stands
        // alone.
        let mut depths: std::collections::HashMap<Id, u8> = std::collections::HashMap::new();
        let mut bytes = 0u64;
        let mut pass = |writer: &mut Writer<'_>, todo: Vec<Foreign>| -> Result<Vec<Foreign>> {
            let coming: std::collections::HashSet<Id> = todo.iter().map(|item| item.3).collect();
            let mut later = Vec::new();
            crate::parallel::ordered(
                (writer.threads, writer.room),
                |item: &Foreign| crate::buffer::footprint(item.4 as usize),
                |item: Foreign| {
                    let (_, offset, pack, key, stored, len) = item;
                    let mut record = Buffer::new(36 + stored as usize);
                    read_at(&*from.pack_file(pack)?, &mut record, offset)?;
                    if record[..32] != key || record[32..36] != len.to_le_bytes() {
                        return Err(bad("pack and index disagree on a chunk"));
                    }
                    record.skip(36);
                    Ok((item, record))
                },
                |(item, record)| {
                    let (_, _, _, key, stored, len) = item;
                    let form = match stored == len {
                        true => Form::Alone,
                        false => codec::form(&record[..record.len().min(codec::START)])?,
                    };
                    let bases: &[Id] = match &form {
                        Form::Alone => &[],
                        Form::Delta(base) => std::slice::from_ref(base),
                        Form::Dense(bases) => bases,
                    };
                    // What it builds on comes in this turn, further on, or in the next.
                    if bases
                        .iter()
                        .any(|base| coming.contains(base) && !depths.contains_key(base))
                    {
                        later.push(item);
                        return Ok(());
                    }
                    // How deep a chunk is on which a new one may build. None if it is not here.
                    let depth = |base: &Id| -> Result<Option<u8>> {
                        match depths.get(base) {
                            Some(depth) => Ok(Some(*depth)),
                            None if writer.store.contains(base)? => {
                                writer.store.depth(*base).map(Some)
                            }
                            None => Ok(None),
                        }
                    };
                    let fits = match &form {
                        Form::Alone => Some(0),
                        Form::Delta(base) => depth(base)?
                            .map(|depth| depth + 1)
                            .filter(|depth| *depth <= codec::MAX_DEPTH),
                        Form::Dense(bases) => {
                            let mut alone = true;
                            for base in bases {
                                alone &= depth(base)? == Some(0)
                            }
                            alone.then_some(1)
                        }
                    };
                    let (depth, payload) = match fits {
                        Some(depth) => (depth, record),
                        None => {
                            let all = [from, &*writer.store];
                            let raw = Self::across(&all, key, Some(len), FAR)?;
                            let alone = match compact {
                                true => codec::independent(&raw).unwrap_or(raw),
                                false => raw,
                            };
                            (0, alone)
                        }
                    };
                    depths.insert(key, depth);
                    bytes += payload.len() as u64;
                    writer.append(key, len, payload)
                },
                |push| todo.into_iter().try_for_each(push),
            )?;
            Ok(later)
        };
        let packs = self.receive(dir, tmp, |writer| {
            while !todo.is_empty() {
                let before = todo.len();
                todo = pass(writer, std::mem::take(&mut todo))?;
                if todo.len() == before {
                    return Err(bad("chunks build on each other in a circle"));
                }
            }
            Ok(())
        })?;
        Ok((packs, depths.len() as u64, bytes))
    }
    /// The entries of the index of a pack as another repository gives it out, checked as
    /// `include` checks an index of this one: the chunk, where its record starts, and its
    /// stored and its own length. The pack itself is not looked at.
    pub(crate) fn listed(
        raw: &[u8],
        pack: Id,
        profile: Profile,
        compact: bool,
    ) -> Result<Vec<(Id, u64, u32, u32)>> {
        let longest = match profile {
            Profile::Gear => crate::pages::CDC_MAX,
            _ => BLOCK,
        };
        let kind = if compact { b'K' } else { b'I' };
        let mut r = Reader(unframe(raw, kind, Some(pack))?);
        if compact {
            r.id()?;
        }
        let count = r.u64()?;
        if count > TARGET_ENTRIES as u64 || count * 48 != r.0.len() as u64 {
            return Err(bad("invalid index size"));
        }
        let mut entries: Vec<(Id, u64, u32, u32)> = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let (object, offset, stored, len) = (r.id()?, r.u64()?, r.u32()?, r.u32()?);
            if stored == 0
                || stored > len
                || (!compact && stored != len)
                || len as usize > longest
                || entries.last().is_some_and(|last| last.0 >= object)
            {
                return Err(bad("invalid index entry"));
            }
            entries.push((object, offset, stored, len))
        }
        let mut intervals: Vec<(u64, u32)> = entries.iter().map(|e| (e.1, e.2)).collect();
        intervals.sort_unstable();
        let mut end = 8u64;
        for (offset, stored) in intervals {
            if offset != end {
                return Err(bad("overlapping or missing pack record"));
            }
            end = end
                .checked_add(36 + u64::from(stored))
                .ok_or_else(|| bad("pack length overflow"))?;
        }
        Ok(entries)
    }
    /// A store in `dir` of records as another repository holds them, each once, for
    /// `adopt` to take over from. Nothing in it is believed: no record is read back, and
    /// one may build on a chunk that is not in it. `adopt` compares with its ID whatever
    /// it takes.
    pub(crate) fn gather(
        dir: &Path,
        tmp: &Path,
        (profile, compact): (Profile, bool),
        limits: Limits,
        feed: impl FnOnce(&mut dyn FnMut(Id, u32, Buffer) -> Result<()>) -> Result<()>,
    ) -> Result<Self> {
        let mut store = Self::load(dir, &[], profile, compact)?
            .with_dense(compact)
            .limited(limits);
        store.receive(dir, tmp, |writer| {
            writer.checked = false;
            let mut seen = std::collections::HashSet::new();
            feed(&mut |key, len, payload| match seen.insert(key) {
                true => writer.append(key, len, payload),
                false => Ok(()),
            })
        })?;
        Ok(store)
    }
    /// New packs must be visible to check chunks that build on earlier
    /// arrivals. Keep them only after the whole transfer succeeds.
    fn receive(
        &mut self,
        dir: &Path,
        tmp: &Path,
        write: impl FnOnce(&mut Writer<'_>) -> Result<()>,
    ) -> Result<Vec<Id>> {
        let first = self.segments.len();
        let shares = self.limits.writing(dir);
        let lanes = Lanes::from(shares).in_order();
        let mut writer = Writer::new(dir, tmp, self, (shares.workers, shares.room), lanes);
        if let Err(error) = write(&mut writer).and_then(|()| writer.seal()) {
            drop(writer);
            self.discard_from(dir, first);
            return Err(error);
        }
        Ok(std::mem::take(&mut writer.packs))
    }
    /// Remove the packs of a store that `gather` made.
    pub(crate) fn discard(mut self) {
        let dir = self.dir.clone();
        self.discard_from(&dir, 0);
    }
    fn discard_from(&mut self, dir: &Path, first: usize) {
        // Release open files before unlinking them. A retry may write
        // the same pack ID and must read the new index and contents.
        self.pack_files = Default::default();
        self.cache = Default::default();
        for segment in self.segments.drain(first..) {
            let pack = segment.pack;
            if let Some(incoming) = &mut self.incoming {
                incoming.packs.remove(&pack);
            }
            for ext in ["pack", "idx"] {
                let _ = fs::remove_file(dir.join(format!("{}.{ext}", hex(&pack))));
            }
        }
    }
    /// What the records of these chunks build on, without the chunks themselves.
    pub(crate) fn bases_outside(&self, wanted: &[Id]) -> Result<Vec<Id>> {
        let inside: std::collections::HashSet<Id> = wanted.iter().copied().collect();
        let mut outside = std::collections::BTreeSet::new();
        for key in wanted {
            let e = self
                .find(key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(key))))?;
            let form = self.form(e)?;
            let bases: &[Id] = match &form {
                Form::Alone => &[],
                Form::Delta(base) => std::slice::from_ref(base),
                Form::Dense(bases) => bases,
            };
            outside.extend(bases.iter().filter(|base| !inside.contains(*base)))
        }
        Ok(outside.into_iter().collect())
    }
    /// How deep each of these chunks is here: how many others lie between it and one that
    /// stands alone. None for a chunk that is not here.
    pub(crate) fn depths(&self, ids: &[Id]) -> Result<Vec<Option<u8>>> {
        let depth = |id: &Id| match self.contains(id)? {
            true => self.depth(*id).map(Some),
            false => Ok(None),
        };
        ids.iter().map(depth).collect()
    }
    /// Give the records of these chunks to a store that is elsewhere, in an order and a
    /// form in which it can append each as it comes. `known` says how deep the chunks are
    /// there that these build on and that are not among them.
    ///
    /// This is the half of `adopt` that reads. A record goes as it is if all that it
    /// builds on is there, or went before it, within the depth that a reader allows.
    /// Otherwise the chunk is read here, compared with its ID, and goes standing alone.
    pub(crate) fn offer(
        &self,
        wanted: &[Id],
        known: &std::collections::HashMap<Id, u8>,
        mut emit: impl FnMut(Id, u32, &[u8]) -> Result<()>,
    ) -> Result<()> {
        let mut todo: Vec<Foreign> = Vec::new();
        let mut listed = std::collections::HashSet::new();
        for key in wanted {
            if !listed.insert(*key) {
                continue;
            }
            let e = self
                .find(key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(key))))?;
            todo.push((e.segment, e.offset, e.pack, *key, e.stored, e.len))
        }
        drop(listed);
        todo.sort_unstable();
        let mut depths: std::collections::HashMap<Id, u8> = std::collections::HashMap::new();
        while !todo.is_empty() {
            let coming: std::collections::HashSet<Id> = todo.iter().map(|item| item.3).collect();
            let before = todo.len();
            let mut later = Vec::new();
            for item in std::mem::take(&mut todo) {
                let (_, offset, pack, key, stored, len) = item;
                let mut record = Buffer::new(36 + stored as usize);
                read_at(&*self.pack_file(pack)?, &mut record, offset)?;
                if record[..32] != key || record[32..36] != len.to_le_bytes() {
                    return Err(bad("pack and index disagree on a chunk"));
                }
                record.skip(36);
                let form = match stored == len {
                    true => Form::Alone,
                    false => codec::form(&record[..record.len().min(codec::START)])?,
                };
                let bases: &[Id] = match &form {
                    Form::Alone => &[],
                    Form::Delta(base) => std::slice::from_ref(base),
                    Form::Dense(bases) => bases,
                };
                if bases
                    .iter()
                    .any(|base| coming.contains(base) && !depths.contains_key(base))
                {
                    later.push(item);
                    continue;
                }
                let depth = |base: &Id| depths.get(base).or_else(|| known.get(base)).copied();
                let fits = match &form {
                    Form::Alone => Some(0),
                    Form::Delta(base) => depth(base)
                        .map(|depth| depth + 1)
                        .filter(|depth| *depth <= codec::MAX_DEPTH),
                    Form::Dense(bases) => {
                        bases.iter().all(|base| depth(base) == Some(0)).then_some(1)
                    }
                };
                match fits {
                    Some(depth) => {
                        depths.insert(key, depth);
                        emit(key, len, &record)?
                    }
                    None => {
                        let raw = self.read(key, len)?;
                        let alone = match self.compact {
                            true => codec::independent(&raw).unwrap_or(raw),
                            false => raw,
                        };
                        depths.insert(key, 0);
                        emit(key, len, &alone)?
                    }
                }
            }
            if later.len() == before {
                return Err(bad("chunks build on each other in a circle"));
            }
            todo = later
        }
        Ok(())
    }
    /// Take the records that `feed` hands over into new packs in `dir`: the half of
    /// `adopt` that writes. Returns the packs, and how many chunks and stored bytes they
    /// got.
    ///
    /// Nothing is believed. A record that builds on what is not here, or too deeply, is
    /// refused, and sealing reads every new chunk back and compares it with its ID. After
    /// an error the new packs are removed.
    pub(crate) fn accept(
        &mut self,
        dir: &Path,
        tmp: &Path,
        feed: impl FnOnce(&mut dyn FnMut(Id, u32, Buffer) -> Result<()>) -> Result<()>,
    ) -> Result<(Vec<Id>, u64, u64)> {
        let longest = self.max_chunk();
        let mut depths: std::collections::HashMap<Id, u8> = std::collections::HashMap::new();
        let mut bytes = 0u64;
        let packs = self.receive(dir, tmp, |writer| {
            let mut take = |key: Id, len: u32, payload: Buffer| -> Result<()> {
                if len as usize > longest || payload.len() > len as usize {
                    return Err(bad("a chunk came longer than a chunk can be"));
                }
                // No chunk is stored twice.
                if depths.contains_key(&key) || writer.store.contains(&key)? {
                    return Ok(());
                }
                let form = match payload.len() == len as usize {
                    true => Form::Alone,
                    false => codec::form(&payload[..payload.len().min(codec::START)])?,
                };
                let depth = |base: &Id| -> Result<Option<u8>> {
                    match depths.get(base) {
                        Some(depth) => Ok(Some(*depth)),
                        None if writer.store.contains(base)? => writer.store.depth(*base).map(Some),
                        None => Ok(None),
                    }
                };
                let fits = match &form {
                    Form::Alone => Some(0),
                    Form::Delta(base) => depth(base)?
                        .map(|depth| depth + 1)
                        .filter(|depth| *depth <= codec::MAX_DEPTH),
                    Form::Dense(bases) => {
                        let mut alone = true;
                        for base in bases.iter() {
                            alone &= depth(base)? == Some(0)
                        }
                        alone.then_some(1)
                    }
                };
                let Some(depth) = fits else {
                    return Err(bad(
                        "a chunk came in a form that builds on what is not here",
                    ));
                };
                depths.insert(key, depth);
                bytes += payload.len() as u64;
                writer.append(key, len, payload)
            };
            feed(&mut take)
        })?;
        Ok((packs, depths.len() as u64, bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_repair_discards_only_the_incoming_copy() {
        let original = tempfile::tempdir().unwrap();
        let incoming = tempfile::tempdir().unwrap();
        let dir = original.path();
        let tmp = incoming.path();
        let key = id(b'B', b"data");
        let mut store = Store::load(dir, &[], Profile::Fixed, true).unwrap();
        let send = |take: &mut dyn FnMut(Id, u32, Buffer) -> Result<()>| {
            take(key, 4, b"data".to_vec().into())
        };
        let (packs, _, _) = store.accept(dir, dir, send).unwrap();
        let mut repair = crate::pack::Repairs::default().receiving(&store, tmp, &[key]);
        // Even a replacement with the same pack ID belongs to this attempt.
        let result = repair.receive(tmp, tmp, |writer| {
            writer.append(key, 4, b"data".to_vec().into())?;
            writer.seal()?;
            assert_eq!(writer.packs, packs);
            writer.append(id(b'B', b"last"), 4, b"oops".to_vec().into())
        });
        assert!(result.is_err());
        assert!(repair.incoming.as_ref().unwrap().packs.is_empty());
        assert!(!repair.contains(&key).unwrap());
        assert_eq!(fs::read_dir(tmp).unwrap().count(), 0);
        assert_eq!(&*store.read(key, 4).unwrap(), b"data");
        assert_eq!(repair.accept(tmp, tmp, send).unwrap().0, packs);
        assert_eq!(&*repair.read(key, 4).unwrap(), b"data");
    }

    #[test]
    fn a_failed_transfer_can_be_retried_on_the_same_store() {
        for compact in [false, true] {
            for local in [false, true] {
                let receiving = tempfile::tempdir().unwrap();
                let dir = receiving.path();
                let mut store = Store::load(dir, &[], Profile::Fixed, compact).unwrap();
                let old = id(b'B', b"kept");
                store
                    .accept(dir, dir, |take| take(old, 4, b"kept".to_vec().into()))
                    .unwrap();
                let first = id(b'B', b"next");
                let last = id(b'B', b"last");
                let transfer = |store: &mut Store, bytes: &[u8]| {
                    let send = |take: &mut dyn FnMut(Id, u32, Buffer) -> Result<()>| {
                        take(first, 4, b"next".to_vec().into())?;
                        take(last, 4, bytes.to_vec().into())
                    };
                    if local {
                        let source = tempfile::tempdir().unwrap();
                        let src = source.path();
                        let other = Store::gather(
                            src,
                            src,
                            (Profile::Fixed, compact),
                            Limits::default(),
                            send,
                        )?;
                        store.adopt(&other, &[first, last], dir, dir)
                    } else {
                        store.accept(dir, dir, send)
                    }
                };
                assert!(transfer(&mut store, b"oops").is_err());
                assert_eq!(&*store.read(old, 4).unwrap(), b"kept");
                assert!(!store.contains(&first).unwrap());
                assert!(!store.contains(&last).unwrap());
                let (packs, chunks, _) = transfer(&mut store, b"last").unwrap();
                assert_eq!((packs.len(), chunks), (1, 2));
                assert_eq!(&*store.read(first, 4).unwrap(), b"next");
                assert_eq!(&*store.read(last, 4).unwrap(), b"last");
            }
        }
    }
}
