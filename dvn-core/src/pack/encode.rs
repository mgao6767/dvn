use super::{Columns, Encoded, Entry, Known, MOVED_LEAST, SHAPE, Store, Tables, alone};
use crate::{
    Result, bad,
    buffer::Buffer,
    codec::{self, Form},
    format::*,
    map::{Near, Old},
    recent::Recent,
    table::{Samples, Shape, layout::Layout},
};
use std::{cell::LazyCell, sync::Arc};

impl Store {
    /// How a record is stored, from its first bytes.
    pub(super) fn form(&self, e: Entry) -> Result<Form> {
        if e.stored == e.len {
            return Ok(Form::Alone);
        }
        let mut start = vec![0; (e.stored as usize).min(codec::START)];
        read_at(&*self.pack_file(e.pack)?, &mut start, e.offset + 36)?;
        codec::form(&start)
    }
    /// The shape that the record of this chunk gives for it.
    pub(super) fn shape_of(&self, key: Id) -> Result<Option<Shape>> {
        let e = self
            .find(&key)?
            .ok_or_else(|| bad(format!("missing chunk {}", hex(&key))))?;
        if e.stored == e.len {
            return Ok(None);
        }
        let mut start = vec![0; (e.stored as usize).min(SHAPE)];
        read_at(&*self.pack_file(e.pack)?, &mut start, e.offset + 36)?;
        Ok(codec::shape(&start))
    }
    /// Do something that needs as much memory as a bench is counted for.
    pub fn at_bench<T>(&self, run: impl FnOnce() -> T) -> T {
        self.benches.with(self.limits.benches(), |_| run())
    }
    /// Where an old chunk has pieces of new content.
    pub fn find_in(
        &self,
        old: Old,
        samples: &Samples,
        layout: Option<&Layout>,
    ) -> Result<Vec<(u64, u64)>> {
        self.benches.with(self.limits.benches(), |_| {
            let bytes = match self.roots(old.id)?[..] == [old.id] {
                true => self.base(old.id, old.len)?,
                false => self.read_near(old.id, old.len, &self.benches.bases)?,
            };
            let shape = Tables::shape(layout, old.start, &bytes).unwrap_or(Shape::Plain);
            Ok(samples.find(old.start, &bytes, &shape, &shape.split(&bytes)))
        })
    }
    pub(super) fn columns(
        &self,
        bytes: &[u8],
        shape: impl FnOnce() -> Option<Shape>,
    ) -> Option<Columns> {
        if !self.dense || bytes.len() < MOVED_LEAST || codec::zero(bytes) {
            return None;
        }
        let shape = shape()?;
        let split = shape.split(bytes);
        let sound = codec::rejoins(bytes, &shape, &split);
        debug_assert!(sound, "columns do not give back their chunk");
        sound.then_some(Columns { shape, split })
    }
    /// Choose a physical form for one chunk that starts at this offset of its file. Several
    /// workers may call this together. `near` names the old chunks to compare it with. It is
    /// asked only for a chunk that is new.
    pub fn encode(
        &self,
        key: &Id,
        bytes: &[u8],
        offset: u64,
        near: impl FnOnce() -> Result<Option<Near>>,
        tables: Known<'_>,
        max_depth: u8,
    ) -> Result<Encoded> {
        let mut out = Encoded::default();
        if self.contains(key)? {
            out.known = true;
            return Ok(out);
        }
        if !self.compact {
            return Ok(out);
        }
        let len = bytes.len() as u32;
        // Splitting a chunk that changed in a few bytes would be for nothing, so it waits
        // until it is asked for.
        let table =
            LazyCell::new(|| self.columns(bytes, || Tables::shape(tables().new, offset, bytes)));
        let near = match max_depth > 0 && !codec::zero(bytes) {
            true => near()?,
            false => None,
        };
        let Some(near) = near else {
            return self.same_length(bytes, None, &table, tables, max_depth, out);
        };
        if let [(base, start)] = near.chunks[..] {
            let e = self
                .find(&base)?
                .ok_or_else(|| bad(format!("missing chunk {}", hex(&base))))?;
            if e.len == len {
                return self.same_length(
                    bytes,
                    Some((base, start)),
                    &table,
                    tables,
                    max_depth,
                    out,
                );
            }
        }
        if !self.dense || bytes.len() < MOVED_LEAST {
            out.payload = alone(bytes, table.as_ref());
            return Ok(out);
        }
        self.moved(bytes, &near, table.as_ref(), tables, out)
    }
    /// The form for a chunk whose base, if any, has its length and starts at this place.
    fn same_length(
        &self,
        bytes: &[u8],
        base: Option<(Id, u64)>,
        table: &LazyCell<Option<Columns>, impl FnOnce() -> Option<Columns>>,
        tables: Known<'_>,
        max_depth: u8,
        mut out: Encoded,
    ) -> Result<Encoded> {
        let len = bytes.len() as u32;
        let load = |(base, dense): (Id, bool)| -> Result<_> {
            let read = || self.whole(base, len, &self.benches.bases);
            let (old, depth) = if dense {
                self.benches.with(self.limits.benches(), |_| read())?
            } else {
                read()?
            };
            Ok((base, old, depth))
        };
        let start = base.map_or(0, |(_, start)| start);
        let base = match base {
            Some((base, _)) => self.shallow_base(base, len, max_depth)?,
            None => None,
        };
        let mut held = None;
        if let Some(base) = base
            && codec::tiny(bytes.len()).is_some()
        {
            // A tiny patch wins without compressing the chunk for comparison.
            let (base, old, depth) = held.insert(load(base)?);
            out.base_bytes = u64::from(len);
            out.payload = codec::tiny_patch(bytes, old, *base, *depth);
            if out.payload.is_some() {
                out.delta = Some(true);
                return Ok(out);
            }
        }
        out.payload = alone(bytes, table.as_ref());
        if let Some(base) = base
            && out.payload.as_ref().is_none_or(|v| v.len() > codec::BARE)
        {
            let (base, old, depth) = held.map_or_else(|| load(base), Ok)?;
            out.base_bytes = u64::from(len);
            let best = out.payload.as_ref().map_or(bytes.len(), |p| p.len());
            let delta = codec::delta(bytes, &old, base, depth, best / codec::SHORT);
            out.delta = Some(delta.is_some());
            // In a table, columns that changed or changed places can leave a patch that is
            // much longer than copies of whole columns.
            let long = delta
                .as_ref()
                .is_some_and(|d| d.len() > codec::slight(bytes.len()));
            let done = delta.is_some() && !(long && table.is_some());
            if delta.is_some() {
                out.payload = delta
            }
            if !done
                && self.dense
                && bytes.len() >= MOVED_LEAST
                && (table.is_some() || codec::resembles(&old, bytes))
            {
                // An insertion and a removal of equal length moved what lies between them,
                // or a column of a table changed.
                if depth == 0 {
                    self.benches.bases.keep(&base, &old)
                } else {
                    drop(old)
                }
                let near = Near::one(base, start);
                if !long {
                    return self.moved(bytes, &near, table.as_ref(), tables, out);
                }
                let tried = Encoded::default();
                let made = self.moved(bytes, &near, table.as_ref(), tables, tried)?;
                let len = |e: &Encoded| e.payload.as_ref().map_or(usize::MAX, |p| p.len());
                if len(&made) < len(&out) {
                    return Ok(made);
                }
            }
        }
        Ok(out)
    }
    /// Where a chunk is, which must have this length and come before this place.
    pub(super) fn entry(
        &self,
        i: &Id,
        expected: Option<u32>,
        before: (usize, u64),
    ) -> Result<Entry> {
        let e = self
            .find(i)?
            .ok_or_else(|| bad(format!("missing chunk {}", hex(i))))?;
        if expected.is_some_and(|n| n != e.len) || (e.segment, e.offset) >= before {
            return Err(bad("manifest and index disagree on length"));
        }
        Ok(e)
    }
    /// A chunk and its depth. One that was read lately is not read again.
    pub(super) fn decode(
        &self,
        i: Id,
        e: Entry,
        remaining: u8,
        visit: &mut dyn FnMut(Entry),
        recent: &Recent,
    ) -> Result<(Arc<Buffer>, u8)> {
        if let Some(bytes) = recent.find(&i, e.len) {
            visit(e);
            return Ok((bytes, 0));
        }
        let (bytes, depth) = self.unpack(i, e, remaining, visit, recent)?;
        if depth == 0 {
            recent.read(&i, &bytes)
        }
        Ok((bytes, depth))
    }
    /// The same from the pack. What it builds on may have been read lately.
    pub(super) fn unpack(
        &self,
        i: Id,
        e: Entry,
        remaining: u8,
        visit: &mut dyn FnMut(Entry),
        recent: &Recent,
    ) -> Result<(Arc<Buffer>, u8)> {
        let len = e.len;
        let mut record = Buffer::new(36 + e.stored as usize);
        read_at(&*self.pack_file(e.pack)?, &mut record, e.offset)?;
        if record[..32] != i || record[32..36] != len.to_le_bytes() {
            return Err(bad("invalid chunk header"));
        }
        let (data, depth) = if e.stored == len {
            record.skip(36);
            (record, 0)
        } else {
            if matches!(record.get(36), Some(&(codec::DENSE | codec::TABLE))) && !self.dense {
                return Err(bad("unsupported chunk codec"));
            }
            // A reader sets memory aside for bases of at most this length.
            let mut room = self.max_chunk() * codec::BASE_CHUNKS;
            codec::decode(&record[36..], len, remaining, |key, len, shape| {
                let base = self.entry(&key, len, (e.segment, e.offset))?;
                room = room
                    .checked_sub(base.len as usize)
                    .ok_or_else(|| bad("bases of a chunk are too long"))?;
                if len.is_some() {
                    return self.decode(key, base, remaining - 1, visit, recent);
                }
                // The others have to stand alone.
                let bytes = recent.get(&key, shape, base.len, || {
                    let bytes = match recent.find(&key, base.len) {
                        Some(bytes) => bytes,
                        None => self.unpack(key, base, 0, &mut |_| {}, recent)?.0,
                    };
                    Ok(match shape {
                        Some(shape) => Arc::new(shape.split(&bytes).bytes),
                        None => bytes,
                    })
                })?;
                visit(base);
                Ok((bytes, 0))
            })?
        };
        if id(b'B', &data) != i {
            return Err(bad("chunk checksum mismatch"));
        }
        visit(e);
        Ok((Arc::new(data), depth))
    }
}

impl Encoded {
    /// A chunk that the history already holds.
    pub fn known() -> Self {
        Self {
            known: true,
            ..Self::default()
        }
    }
}
