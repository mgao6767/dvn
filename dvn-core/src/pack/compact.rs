use super::{
    Columns, Encoded, Group, INDEX_PAGE, Known, SETTLED, STRETCHES, Store, TARGET, TARGET_ENTRIES,
    Writer, alone, write::Lanes,
};
use crate::{
    Result, bad,
    buffer::Buffer,
    codec::{self, Form},
    format::*,
    map::Near,
};
use std::{path::Path, sync::Arc};

/// A record in the store of another repository that is to be taken over: where it lies,
/// its pack, the chunk, and its stored and its own length.
pub(super) type Foreign = (usize, u64, Id, Id, u32, u32);

/// How many chunks may lie between a chunk and one that stands alone where it is read
/// across two repositories. Each stores none deeper than the codec allows.
pub(crate) const FAR: u8 = 16;
pub type Marks = Vec<Vec<u64>>;

/// The chunks that the files of the history are made of.
pub struct Live {
    pub direct: Marks,
    /// Whether one of them builds on a chunk that is none of them. A history has such
    /// chunks only after content was forgotten.
    pub orphans: bool,
}

pub struct Compaction {
    pub groups: Vec<Vec<usize>>,
    pub dead_bytes: u64,
}

impl Group {
    pub(super) fn append(groups: &mut Vec<Self>, index: usize, objects: u64, bytes: u64) {
        let mut next = Group {
            packs: vec![index],
            objects,
            bytes,
        };
        while let Some(last) = groups.last() {
            if last.objects >= 2 * next.objects
                || last.bytes + next.bytes + 56 > TARGET
                || last.objects + next.objects > TARGET_ENTRIES as u64
            {
                break;
            }
            let mut older = groups.pop().unwrap();
            older.objects += next.objects;
            older.bytes += next.bytes;
            older.packs.extend(next.packs);
            next = older;
        }
        groups.push(next);
    }
}
pub(super) fn marked(words: &[u64], index: u32) -> bool {
    words[(index / 64) as usize] & (1u64 << (index % 64)) != 0
}

impl Store {
    /// The chunks that stand alone behind this one: itself, or what it builds on, which
    /// resembles it.
    pub(super) fn roots(&self, mut key: Id) -> Result<Vec<Id>> {
        for _ in 0..=codec::MAX_DEPTH {
            let e = self
                .find(&key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&key))))?;
            match self.form(e)? {
                Form::Alone => return Ok(vec![key]),
                Form::Dense(bases) => return Ok(bases),
                Form::Delta(parent) => key = parent,
            }
        }
        Err(bad("delta chain exceeds its depth limit"))
    }
    /// Choose a form for a chunk whose content was at about the same place before, in old
    /// chunks of other lengths: an insertion or a removal moved it, or the cuts fell
    /// elsewhere. `near` lists those old chunks, and `tables` says what table their file
    /// was. Only the dense codec can refer to them.
    pub(super) fn moved(
        &self,
        bytes: &[u8],
        near: &Near,
        table: Option<&Columns>,
        tables: Known<'_>,
        mut out: Encoded,
    ) -> Result<Encoded> {
        let lead = near.lead.map(|lead| lead as isize);
        let near = &near.chunks[..];
        // Dense chunks build on chunks that stand alone: the old chunks themselves, or what
        // those build on.
        let missing = |key: &Id| bad(format!("missing chunk {}", hex(key)));
        let mut roots = Vec::with_capacity(near.len());
        let mut held = Vec::with_capacity(near.len());
        let (from, mut at) = (lead.unwrap_or(0) as i64, 0i64);
        let to = from + bytes.len() as i64;
        for (n, (key, _)) in near.iter().enumerate() {
            let len = i64::from(self.find(key)?.ok_or_else(|| missing(key))?.len);
            // Most first: the bytes of the place that this old chunk holds.
            held.push((std::cmp::Reverse((at + len).min(to) - at.max(from)), n));
            roots.push(self.roots(*key)?);
            at += len
        }
        // Where not all of them fit, the ones to go are those behind the old chunks that
        // hold the least of the place. Taken in the order of the file, the chunk that holds
        // nearly all of it could be the one that is left out.
        held.sort();
        let mut room = self.bases_room();
        let mut chosen: Vec<(Id, u32)> = Vec::new();
        let mut direct = true;
        for &(_, n) in &held {
            direct &= roots[n][..] == [near[n].0];
            for root in &roots[n] {
                if chosen.iter().any(|(id, _)| id == root) {
                    continue;
                }
                let e = self.find(root)?.ok_or_else(|| missing(root))?;
                if chosen.len() < codec::MAX_BASES && room.take(e.len) {
                    chosen.push((*root, e.len))
                } else {
                    direct = false
                }
            }
        }
        // They stand in the order of the file, which is what `lead` counts in.
        let mut bases: Vec<(Id, u32)> = Vec::with_capacity(chosen.len());
        for root in roots.iter().flatten() {
            let found = chosen.iter().find(|(id, _)| id == root);
            if let Some(base) = found.filter(|base| !bases.contains(base)) {
                bases.push(*base)
            }
        }
        let start: usize = bases.iter().map(|(_, len)| *len as usize).sum();
        out.base_bytes = start as u64;
        out.delta = Some(false);
        if bases.is_empty() {
            out.payload = alone(bytes, table);
            return Ok(out);
        }
        // The bases and the window take more than a chunk on its way is counted for, so
        // all of this happens at a bench.
        let made = self
            .benches
            .with(self.limits.benches(), |bench| -> Result<_> {
                let mut held = Vec::with_capacity(bases.len());
                for (key, len) in &bases {
                    held.push(self.base(*key, *len)?)
                }
                // The columns of the bases, unless plain copies turn out to be enough.
                let mut columns = Vec::new();
                if let Some(table) = table {
                    for ((id, _), old) in bases.iter().zip(&held) {
                        // A base that is one of the old chunks has its place in their file.
                        let place = || {
                            let (_, start) = near.iter().find(|(key, _)| key == id)?;
                            tables().old?.shape(*start, old.len())
                        };
                        let shape = self.shape_of(*id)?.or_else(place);
                        let shape = shape.unwrap_or_else(|| table.like(old));
                        columns.push(((*id, shape), old.len()))
                    }
                }
                let row = codec::row(held);
                // Compressing against unrelated content is wasted work, so ask first
                // whether much of it will be found. Where the old chunks build on others,
                // the content has other places in the bases than in the file, and only
                // the compressor can tell.
                let alike =
                    codec::resembles_from(&row, bytes, lead) || codec::scattered(&row, bytes);
                if direct && !alike && table.is_none() {
                    return Ok(None);
                }
                // Nothing else will hold these bytes, so see that they come back.
                let checked = |made: Option<Buffer>, row: &[u8]| {
                    let made = made?;
                    let back = codec::dense_back(&made, row, bytes.len());
                    let sound = back.is_ok_and(|back| back[..] == *bytes);
                    debug_assert!(sound, "dense chunk does not decode to its input");
                    sound.then_some(made)
                };
                // Between rows that only moved, copies of whole stretches are shortest. In
                // a table that is a matter of seeing them.
                let mut plain = None;
                if table.is_none() || alike {
                    let ids: Vec<Id> = bases.iter().map(|(id, _)| *id).collect();
                    plain = checked(bench.packer.dense(&ids, &row, bytes), &row);
                }
                let Some(table) = table else {
                    return Ok(plain);
                };
                let mut stored = 0;
                for (id, _) in &bases {
                    stored += u64::from(self.find(id)?.ok_or_else(|| missing(id))?.stored)
                }
                let enough = |made: &Buffer| {
                    let made = made.len() as u64 * STRETCHES;
                    made * start as u64 <= stored * bytes.len() as u64
                };
                if plain.as_ref().is_some_and(enough) {
                    return Ok(plain);
                }
                let (mut split, mut at) = (Vec::with_capacity(columns.len()), 0);
                for ((id, shape), len) in &columns {
                    let base = &row[at..at + len];
                    let made = || Ok(Arc::new(shape.split(base).bytes));
                    let recent = &self.benches.bases;
                    split.push(recent.get(id, Some(shape), *len as u32, made)?);
                    at += len
                }
                drop(row);
                let row = codec::row(split);
                let shapes: Vec<_> = columns.into_iter().map(|(base, _)| base).collect();
                let made = bench
                    .packer
                    .table(&table.shape, &table.split, &shapes, &row);
                Ok(match (plain, checked(made, &row)) {
                    (Some(plain), Some(made)) if plain.len() <= made.len() => Some(plain),
                    (plain, made) => made.or(plain),
                })
            })?;
        let Some(made) = made else {
            out.payload = alone(bytes, table);
            return Ok(out);
        };
        // A slight record is taken as it is. Beyond that, a chunk builds on others only
        // where that takes at most half of what it takes alone: a later version of its
        // content may pay for that part again.
        let len = bytes.len();
        if made.len() > codec::slight(len) {
            let alone = alone(bytes, table);
            let most = alone.as_ref().map_or(len, |a| a.len());
            let worth = match table {
                Some(_) => codec::worth(made.len(), most),
                None => made.len() * codec::SMALL <= most,
            };
            if !worth {
                out.payload = alone;
                return Ok(out);
            }
        }
        out.payload = Some(made);
        out.delta = Some(true);
        Ok(out)
    }
    // Follow base references until one leaves room for another edge. Reading only the
    // start of each record is enough to learn its depth.
    // Also tells whether reading the base means decoding a dense chunk.
    pub(super) fn shallow_base(
        &self,
        mut key: Id,
        len: u32,
        max_depth: u8,
    ) -> Result<Option<(Id, bool)>> {
        for _ in 0..=codec::MAX_DEPTH {
            let e = self
                .find(&key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&key))))?;
            if e.len != len {
                return Err(bad("manifest and index disagree on length"));
            }
            match self.form(e)? {
                Form::Delta(parent) if 1 + self.depth(parent)? >= max_depth => key = parent,
                // Its bases have other lengths, so none of them can stand in for it.
                Form::Dense(_) if max_depth < 2 => return Ok(None),
                form => return Ok(Some((key, matches!(form, Form::Dense(_))))),
            }
        }
        Err(bad("delta chain exceeds its depth limit"))
    }
    /// How many bases lie between a chunk and one that stands alone.
    pub(super) fn depth(&self, mut key: Id) -> Result<u8> {
        for depth in 0..=codec::MAX_DEPTH {
            let e = self
                .find(&key)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&key))))?;
            match self.form(e)? {
                Form::Alone => return Ok(depth),
                // Dense chunks build on ones that stand alone.
                Form::Dense(_) => return Ok(depth + 1),
                Form::Delta(parent) => key = parent,
            }
        }
        Err(bad("delta chain exceeds its depth limit"))
    }
    /// A chunk read from several stores: its record from one that has it, and what that
    /// builds on from wherever it is, at most `steps` records deep. A record that cannot
    /// be read in one store does not end the search: another may hold the chunk in
    /// another form.
    ///
    /// The stores of two repositories need not keep to one depth together, so the rule of
    /// the codec is not asked here. Every chunk on the way is compared with its ID.
    pub fn across(stores: &[&Store], i: Id, len: Option<u32>, steps: u8) -> Result<Buffer> {
        let mut failed = None;
        for store in stores {
            let Some(e) = store.find(&i)? else {
                continue;
            };
            if len.is_some_and(|len| len != e.len) {
                continue;
            }
            let read = || -> Result<Buffer> {
                let mut record = Buffer::new(36 + e.stored as usize);
                read_at(&*store.pack_file(e.pack)?, &mut record, e.offset)?;
                if record[..32] != i || record[32..36] != e.len.to_le_bytes() {
                    return Err(bad("invalid chunk header"));
                }
                let data = if e.stored == e.len {
                    record.skip(36);
                    record
                } else {
                    if steps == 0 {
                        return Err(bad("chunks build on each other too deeply"));
                    }
                    if matches!(record.get(36), Some(&(codec::DENSE | codec::TABLE)))
                        && !store.dense
                    {
                        return Err(bad("unsupported chunk codec"));
                    }
                    let mut room = store.max_chunk() * codec::BASE_CHUNKS;
                    // A base was compared with its ID where it was read, so the decoder
                    // is told that it stands alone.
                    let decoded = codec::decode(&record[36..], e.len, 1, |key, len, shape| {
                        let bytes = Self::across(stores, key, len, steps - 1)?;
                        room = room
                            .checked_sub(bytes.len())
                            .ok_or_else(|| bad("bases of a chunk are too long"))?;
                        let bytes = match shape {
                            Some(shape) => shape.split(&bytes).bytes,
                            None => bytes,
                        };
                        Ok((Arc::new(bytes), 0))
                    })?;
                    decoded.0
                };
                if id(b'B', &data) != i {
                    return Err(bad("chunk checksum mismatch"));
                }
                Ok(data)
            };
            match read() {
                Ok(done) => return Ok(done),
                Err(e) => failed = Some(e),
            }
        }
        Err(failed.unwrap_or_else(|| bad(format!("missing chunk {}", hex(&i)))))
    }
    // Preserve physical order so every delta still follows its base after consolidation.
    pub fn plan(&self, marks: &Marks) -> Result<Compaction> {
        let mut groups = Vec::new();
        let mut pending = Vec::new();
        let mut dead_bytes = 0u64;
        for (index, s) in self.segments.iter().enumerate() {
            let live: u64 = marks[index].iter().map(|w| u64::from(w.count_ones())).sum();
            if live == 0 {
                dead_bytes += s.record_bytes + 48 * u64::from(s.count);
                continue;
            }
            let mut size = s.record_bytes;
            if live != u64::from(s.count) {
                let mut cache = self.cache.lock().unwrap();
                for page in 0..s.count.div_ceil(INDEX_PAGE as u32) {
                    let data = self.page(s, page, &mut cache)?;
                    for (n, entry) in data.as_chunks::<48>().0.iter().enumerate() {
                        if !marked(&marks[index], page * INDEX_PAGE as u32 + n as u32) {
                            let stored = u32::from_le_bytes(entry[40..44].try_into().unwrap());
                            size -= 36 + u64::from(stored);
                            dead_bytes += 84 + u64::from(stored);
                        }
                    }
                }
            }
            // Preserve dependency order: a delta can only follow its bases.
            // Within each run, fold adjacent packs until each older pack
            // has at least twice as many objects as the next.
            if live == u64::from(s.count) && s.record_bytes >= SETTLED {
                groups.extend(pending.drain(..).map(|group: Group| group.packs));
                groups.push(vec![index]);
            } else {
                Group::append(&mut pending, index, live, size);
            }
        }
        groups.extend(pending.into_iter().map(|group| group.packs));
        Ok(Compaction { groups, dead_bytes })
    }
    /// Whether a record builds on a chunk that no file is made of. What it builds on is
    /// then content that was forgotten, and it has to go.
    fn builds_on_orphan(&self, start: &[u8], direct: &Marks) -> Result<bool> {
        let bases = match codec::form(&start[..start.len().min(codec::START)])? {
            Form::Alone => return Ok(false),
            Form::Delta(base) => vec![base],
            Form::Dense(bases) => bases,
        };
        for base in bases {
            let e = self
                .find(&base)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&base))))?;
            if !marked(&direct[e.segment], e.position) {
                return Ok(true);
            }
        }
        Ok(false)
    }
    pub fn consolidate(&self, groups: &[Vec<usize>], alive: &Live, tmp: &Path) -> Result<Vec<Id>> {
        let marks = &alive.direct;
        let mut target =
            Store::load(&self.dir, &[], self.profile, self.compact)?.limited(self.limits);
        target.dense = self.dense;
        let shares = self.limits.writing(&self.dir);
        let mut catalogue = Vec::new();
        for group in groups {
            if !alive.orphans
                && group.len() == 1
                && marks[group[0]].iter().map(|w| w.count_ones()).sum::<u32>()
                    == self.segments[group[0]].count
            {
                let key = self.segments[group[0]].pack;
                target.include(&self.dir, key)?;
                catalogue.push(key);
                continue;
            }
            let threads = shares.workers;
            let lanes = Lanes::from(shares).in_order();
            let mut writer =
                Writer::new(&self.dir, tmp, &mut target, (threads, shares.room), lanes);
            for &index in group {
                let seg = &self.segments[index];
                let mut live = Vec::new();
                {
                    let mut cache = self.cache.lock().unwrap();
                    for page in 0..seg.count.div_ceil(INDEX_PAGE as u32) {
                        let data = self.page(seg, page, &mut cache)?;
                        for (n, entry) in data.as_chunks::<48>().0.iter().enumerate() {
                            if marked(&marks[index], page * INDEX_PAGE as u32 + n as u32) {
                                let mut r = Reader(entry);
                                let (key, offset) = (r.id()?, r.u64()?);
                                live.push((offset, key, r.u32()?, r.u32()?));
                            }
                        }
                    }
                }
                live.sort_unstable();
                crate::parallel::ordered(
                    (threads, shares.room),
                    |(_, _, stored, _)| crate::buffer::footprint(*stored as usize),
                    |(offset, key, stored, len): (u64, Id, u32, u32)| {
                        let mut record = Buffer::new(36 + stored as usize);
                        read_at(&*self.pack_file(seg.pack)?, &mut record, offset)?;
                        if record[..32] != key || record[32..36] != len.to_le_bytes() {
                            return Err(bad("pack/index mismatch during compaction"));
                        }
                        record.skip(36);
                        if alive.orphans
                            && stored != len
                            && self.builds_on_orphan(&record, marks)?
                        {
                            // It stands alone from here on.
                            let raw = self.read(key, len)?;
                            let alone = codec::independent(&raw).unwrap_or(raw);
                            return Ok((key, len, alone));
                        }
                        Ok((key, len, record))
                    },
                    |(key, len, payload)| writer.append(key, len, payload),
                    |push| live.into_iter().try_for_each(push),
                )?;
            }
            writer.seal()?;
            catalogue.extend_from_slice(&writer.packs);
        }
        // The caller loads and verifies the complete catalogue before publishing it.
        Ok(catalogue)
    }
}
