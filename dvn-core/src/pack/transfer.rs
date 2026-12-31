//! Choose which chunks to send and accept them into the receiving store.
use super::{Store, Writer, compact::FAR, index::Record, write::Lanes};
use crate::{
    Limits, Profile, Result, bad,
    buffer::Buffer,
    codec::{self, Form},
    format::*,
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
};

type Emit<'a> = dyn FnMut(Id, u32, &[u8]) -> Result<()> + 'a;

/// A local copy can read missing bases from either store. A sender
/// only knows the depths advertised by its peer and must expand locally.
enum Destination<'a, 'store> {
    Local(&'a mut Writer<'store>),
    Remote {
        known: &'a HashMap<Id, u8>,
        emit: &'a mut Emit<'a>,
    },
}

impl Destination<'_, '_> {
    fn depth(&self, base: &Id) -> Result<Option<u8>> {
        match self {
            Self::Local(writer) => writer.store.depth_if_present(base),
            Self::Remote { known, .. } => Ok(known.get(base).copied()),
        }
    }

    fn independent(&self, from: &Store, key: Id, len: u32) -> Result<Buffer> {
        let (raw, compact) = match self {
            Self::Local(writer) => (
                Store::across(&[from, writer.store], key, Some(len), FAR)?,
                writer.store.compact,
            ),
            Self::Remote { .. } => (from.read(key, len)?, from.compact),
        };
        Ok(if compact {
            codec::independent(&raw).unwrap_or(raw)
        } else {
            raw
        })
    }

    fn send(&mut self, key: Id, len: u32, payload: Buffer) -> Result<()> {
        match self {
            Self::Local(writer) => writer.append(key, len, payload),
            Self::Remote { emit, .. } => emit(key, len, &payload),
        }
    }
}

fn transfer_depth(
    form: &Form,
    sent: &HashMap<Id, u8>,
    depth: impl Fn(&Id) -> Result<Option<u8>>,
) -> Result<Option<u8>> {
    form.depth_with(|base| match sent.get(base) {
        Some(d) => Ok(Some(*d)),
        None => depth(base),
    })
}

impl Store {
    /// Read in physical order. If a pack was gathered from another
    /// repository, a base can follow its child. Defer that child until
    /// the next pass. Each chunk is emitted once, after all its bases.
    fn transfer(&self, wanted: &[Id], mut to: Destination<'_, '_>) -> Result<u64> {
        let mut todo = Vec::new();
        let mut pending = HashSet::new();
        for &key in wanted {
            if let Destination::Local(writer) = &to
                && writer.store.contains(&key)?
            {
                continue;
            }
            if !pending.insert(key) {
                continue;
            }
            let entry = self
                .find(&key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&key))))?;
            todo.push((entry.segment, entry.record(key)));
        }
        todo.sort_unstable_by_key(|(segment, r)| (*segment, r.offset));
        let limits = match &to {
            Destination::Local(writer) => (writer.threads, writer.room),
            Destination::Remote { .. } => (1, 0),
        };
        let mut sent = HashMap::new();
        while !todo.is_empty() {
            let before = todo.len();
            let mut later = Vec::new();
            crate::parallel::ordered(
                limits,
                |(_, r): &(usize, Record)| crate::buffer::footprint(r.stored as usize),
                |(segment, r)| {
                    let payload = r.read(self, self.segments[segment].pack)?;
                    Ok((segment, r, payload))
                },
                |(segment, r, payload)| {
                    let form = Form::of(&payload, r.len)?;
                    if form.bases().iter().any(|base| pending.contains(base)) {
                        later.push((segment, r));
                        return Ok(());
                    }
                    let (depth, payload) =
                        match transfer_depth(&form, &sent, |base| to.depth(base))? {
                            Some(d) => (d, payload),
                            None => (0, to.independent(self, r.id, r.len)?),
                        };
                    to.send(r.id, r.len, payload)?;
                    sent.insert(r.id, depth);
                    pending.remove(&r.id);
                    Ok(())
                },
                |push| todo.into_iter().try_for_each(push),
            )?;
            if later.len() == before {
                return Err(bad("chunks build on each other in a circle"));
            }
            todo = later;
        }
        Ok(sent.len() as u64)
    }

    /// Copy missing chunks into verified local packs. On failure
    /// discard the new packs and leave the previous store usable.
    pub fn adopt(
        &mut self,
        from: &Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        self.receive(dir, tmp, |writer| {
            from.transfer(wanted, Destination::Local(writer))
        })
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
            let mut seen = HashSet::new();
            feed(&mut |key, len, payload| match seen.insert(key) {
                true => writer.append(key, len, payload),
                false => Ok(()),
            })?;
            Ok(seen.len() as u64)
        })?;
        Ok(store)
    }
    /// New packs must be visible to check chunks that build on earlier
    /// arrivals. Keep them only after the whole transfer succeeds.
    fn receive(
        &mut self,
        dir: &Path,
        tmp: &Path,
        write: impl FnOnce(&mut Writer<'_>) -> Result<u64>,
    ) -> Result<(Vec<Id>, u64, u64)> {
        let first = self.segments.len();
        let shares = self.limits.writing(dir);
        let lanes = Lanes::from(shares).in_order();
        let mut writer = Writer::new(dir, tmp, self, (shares.workers, shares.room), lanes);
        match write(&mut writer).and_then(|count| writer.seal().map(|()| count)) {
            Ok(count) => Ok((std::mem::take(&mut writer.packs), count, writer.payload)),
            Err(error) => {
                drop(writer);
                self.discard_from(dir, first);
                Err(error)
            }
        }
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
        let inside: HashSet<Id> = wanted.iter().copied().collect();
        let mut outside = std::collections::BTreeSet::new();
        for key in wanted {
            let e = self
                .find(key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(key))))?;
            let form = self.form(e)?;
            outside.extend(form.bases().iter().filter(|base| !inside.contains(*base)))
        }
        Ok(outside.into_iter().collect())
    }
    /// How deep each of these chunks is here: how many others lie between it and one that
    /// stands alone. None for a chunk that is not here.
    pub(crate) fn depths(&self, ids: &[Id]) -> Result<Vec<Option<u8>>> {
        ids.iter().map(|id| self.depth_if_present(id)).collect()
    }

    fn depth_if_present(&self, id: &Id) -> Result<Option<u8>> {
        if self.contains(id)? {
            self.depth(*id).map(Some)
        } else {
            Ok(None)
        }
    }

    /// Send the requested records in an order the receiver can append.
    pub(crate) fn offer(
        &self,
        wanted: &[Id],
        known: &HashMap<Id, u8>,
        mut emit: impl FnMut(Id, u32, &[u8]) -> Result<()>,
    ) -> Result<()> {
        self.transfer(
            wanted,
            Destination::Remote {
                known,
                emit: &mut emit,
            },
        )?;
        Ok(())
    }

    /// Accept records in wire order. A receiver cannot ask the sender
    /// to re-encode a patch here. Reject an unusable base before writing,
    /// and check each decoded chunk against its ID when sealing the pack.
    pub(crate) fn accept(
        &mut self,
        dir: &Path,
        tmp: &Path,
        feed: impl FnOnce(&mut dyn FnMut(Id, u32, Buffer) -> Result<()>) -> Result<()>,
    ) -> Result<(Vec<Id>, u64, u64)> {
        self.receive(dir, tmp, |writer| {
            let mut depths = HashMap::new();
            feed(&mut |key, len, payload| {
                // Even a duplicate must be a legal record for this store.
                if depths.contains_key(&key) || writer.store.contains(&key)? {
                    return writer.check_lengths(payload.len(), len);
                }
                let form = Form::of(&payload, len)?;
                let fits =
                    transfer_depth(&form, &depths, |base| writer.store.depth_if_present(base))?;
                let Some(depth) = fits else {
                    return Err(bad(
                        "a chunk came in a form that builds on what is not here",
                    ));
                };
                depths.insert(key, depth);
                writer.append(key, len, payload)
            })?;
            Ok(depths.len() as u64)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_depths_use_the_encoding_sent_in_this_transfer_first() {
        let a = [1; 32];
        let b = [2; 32];
        let patch = Form::Delta(a);
        let dense = Form::Dense(vec![a, b]);
        let mut sent = HashMap::new();
        for (known, expected) in [
            (None, None),
            (Some(0), Some(1)),
            (Some(1), Some(2)),
            (Some(2), None),
        ] {
            assert_eq!(
                transfer_depth(&patch, &sent, |_| Ok(known)).unwrap(),
                expected
            );
        }
        // Re-encoding a base as independent makes a dense child usable
        // only if every other base is independent too.
        sent.insert(a, 0);
        assert_eq!(
            transfer_depth(&patch, &sent, |_| unreachable!()).unwrap(),
            Some(1)
        );
        for known in [None, Some(0), Some(1)] {
            let actual = transfer_depth(&dense, &sent, |id| {
                assert_eq!(id, &b);
                Ok(known)
            })
            .unwrap();
            assert_eq!(actual, (known == Some(0)).then_some(1));
        }
    }

    #[test]
    fn invalid_lengths_never_publish_a_pack_or_its_index() {
        for (compact, len, bytes) in [(true, 0, &b""[..]), (false, 64, &[0][..])] {
            let root = tempfile::tempdir().unwrap();
            let dir = root.path();
            let mut store = Store::load(dir, &[], Profile::Fixed, compact).unwrap();
            let send = |take: &mut dyn FnMut(Id, u32, Buffer) -> Result<()>| {
                take(id(b'B', bytes), len, Buffer::copy(bytes))
            };
            assert!(store.accept(dir, dir, send).is_err());
            assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
            assert!(
                Store::gather(dir, dir, (Profile::Fixed, compact), Limits::default(), send)
                    .is_err()
            );
            assert_eq!(fs::read_dir(dir).unwrap().count(), 0);
        }
    }

    #[test]
    fn cyclic_records_cannot_escape_a_gathered_pack() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        let a = vec![3; 4096];
        let mut b = a.clone();
        b[64] = 4;
        let ka = id(b'B', &a);
        let kb = id(b'B', &b);
        let len = a.len() as u32;
        let gathered = Store::gather(
            src.path(),
            src.path(),
            (Profile::Fixed, true),
            Limits::default(),
            |take| {
                take(ka, len, codec::delta(&a, &b, kb, 0, a.len()).unwrap())?;
                take(kb, len, codec::delta(&b, &a, ka, 0, b.len()).unwrap())
            },
        )
        .unwrap();
        let wanted = [ka, kb];
        let mut store = Store::load(dst.path(), &[], Profile::Fixed, true).unwrap();
        let local = store
            .adopt(&gathered, &wanted, dst.path(), dst.path())
            .unwrap_err();
        let remote = gathered
            .offer(&wanted, &HashMap::new(), |_, _, _| {
                panic!("sent cyclic record")
            })
            .unwrap_err();
        assert_eq!(local.message, remote.message);
        assert!(local.message.contains("circle"));
        assert_eq!(fs::read_dir(dst.path()).unwrap().count(), 0);
    }

    #[test]
    fn local_and_streamed_transfers_order_bases_and_reencode_missing_ones() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let base = vec![42; 4096];
        let mut changed = base.clone();
        changed[123] = 9;
        let parent = id(b'B', &base);
        let child = id(b'B', &changed);
        let len = base.len() as u32;
        let patch = || codec::delta(&changed, &base, parent, 0, changed.len()).unwrap();
        for include_base in [true, false] {
            // Gathering can run ahead of a base. A source that has to
            // expand a patch must itself be readable in catalogue order.
            let src = Store::gather(
                dir,
                dir,
                (Profile::Fixed, true),
                Limits::default(),
                |take| {
                    if include_base {
                        take(child, len, patch())?;
                    }
                    take(parent, len, Buffer::copy(&base))?;
                    if !include_base {
                        take(child, len, patch())?;
                    }
                    Ok(())
                },
            )
            .unwrap();
            let wanted = if include_base {
                vec![child, parent, child]
            } else {
                vec![child, child]
            };
            let mut results = Vec::new();
            for local in [true, false] {
                let dst = tempfile::tempdir().unwrap();
                let out = dst.path();
                let mut store = Store::load(out, &[], Profile::Fixed, true).unwrap();
                let taken = if local {
                    store.adopt(&src, &wanted, out, out)
                } else {
                    store.accept(out, out, |take| {
                        src.offer(&wanted, &Default::default(), |key, n, payload| {
                            take(key, n, Buffer::copy(payload))
                        })
                    })
                }
                .unwrap();
                assert_eq!(taken.1, if include_base { 2 } else { 1 });
                assert_eq!(store.depth(child).unwrap(), u8::from(include_base));
                assert_eq!(&*store.read(child, len).unwrap(), changed);
                results.push(taken);
            }
            assert_eq!(results[0], results[1]);
            src.discard();
        }
    }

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
            writer.append(id(b'B', b"last"), 4, b"oops".to_vec().into())?;
            Ok(2)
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
