//! Locate a chunk in the pack indexes and open the pack that holds it.
use super::{
    COMPACT, END, Entry, INDEX_PAGE, IndexCache, LANES, MAGIC, OPEN_PACKS, Segment, Store,
    TARGET_ENTRIES, lane, multi::Multi, read,
};
use crate::{
    Profile, Result, bad,
    buffer::{Buffer, HEAD},
    format::*,
};
use std::{
    fs::File,
    io::{Seek, SeekFrom},
    path::Path,
    sync::Arc,
};

/// The largest index we request over HTTP, including frame, digest and count.
pub(crate) const INDEX_LIMIT: u64 = 16 + 32 + 8 + 48 * TARGET_ENTRIES as u64 + 32;
const FIRST_RECORD: u64 = MAGIC.len() as u64;

/// One row of the on-disk index. The ID names the decoded bytes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Record {
    pub id: Id,
    pub offset: u64,
    pub stored: u32,
    pub len: u32,
}

impl Record {
    fn parse(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            id: r.id()?,
            offset: r.u64()?,
            stored: r.u32()?,
            len: r.u32()?,
        })
    }

    fn end(&self) -> Result<u64> {
        self.offset
            .checked_add(HEAD as u64 + u64::from(self.stored))
            .ok_or_else(|| bad("pack length overflow"))
    }

    pub(super) fn read(&self, store: &Store, pack: Id) -> Result<Buffer> {
        let mut bytes = Buffer::new(HEAD + self.stored as usize);
        read_at(&*store.pack_file(pack)?, &mut bytes, self.offset)?;
        if !header_matches(&bytes, &self.id, self.len) {
            return Err(bad("invalid chunk header"));
        }
        bytes.skip(HEAD);
        Ok(bytes)
    }
}

pub(crate) fn header_matches(record: &[u8], id: &Id, len: u32) -> bool {
    record.len() >= HEAD && record[..32] == *id && record[32..HEAD] == len.to_le_bytes()
}

impl Entry {
    pub(super) fn record(self, id: Id) -> Record {
        Record {
            id,
            offset: self.offset,
            stored: self.stored,
            len: self.len,
        }
    }

    pub(super) fn read(self, store: &Store, id: Id) -> Result<Buffer> {
        self.record(id).read(store, self.pack)
    }
}

/// Validate local and downloaded indexes in the same order. The local
/// reader can build its lookup tables without keeping a second index.
struct Index<'a> {
    digest: Option<Id>,
    count: usize,
    entries: Reader<'a>,
    profile: Profile,
}

impl<'a> Index<'a> {
    fn open(raw: &'a [u8], pack: Id, profile: Profile, compact: bool) -> Result<Self> {
        let kind = if compact { b'K' } else { b'I' };
        let mut entries = Reader(unframe(raw, kind, Some(pack))?);
        let digest = compact.then(|| entries.id()).transpose()?;
        let count = entries.u64()?;
        if count.checked_mul(48) != Some(entries.0.len() as u64) {
            return Err(bad("invalid index size"));
        }
        Ok(Self {
            digest,
            count: count as usize,
            entries,
            profile,
        })
    }

    /// Return the footer offset. IDs are ordered in the index, while
    /// offsets must cover the pack exactly in physical order.
    fn scan(mut self, mut visit: impl FnMut(u32, Record)) -> Result<u64> {
        let mut last = None;
        let mut intervals = Vec::with_capacity(self.count);
        for position in 0..self.count {
            let record = Record::parse(&mut self.entries)?;
            if !super::valid_lengths(
                self.profile,
                self.digest.is_some(),
                record.stored as usize,
                record.len,
            ) || last.is_some_and(|id| id >= record.id)
            {
                return Err(bad("invalid index entry"));
            }
            last = Some(record.id);
            intervals.push((record.offset, record.end()?));
            visit(position as u32, record);
        }
        intervals.sort_unstable();
        let mut end = FIRST_RECORD;
        for (offset, next) in intervals {
            if offset != end {
                return Err(bad("overlapping or missing pack record"));
            }
            end = next;
        }
        Ok(end)
    }
}

impl Store {
    /// Read a remote index without downloading the pack. Keep the
    /// transfer limit separate from support for older local packs.
    pub(crate) fn listed(
        raw: &[u8],
        pack: Id,
        profile: Profile,
        compact: bool,
    ) -> Result<(u64, Vec<Record>)> {
        let index = Index::open(raw, pack, profile, compact)?;
        if index.count > TARGET_ENTRIES {
            return Err(bad("invalid index size"));
        }
        let mut records = Vec::with_capacity(index.count);
        let end = index.scan(|_, record| records.push(record))?;
        Ok((end + 48, records))
    }

    /// A cached page may have been read after the original index check.
    /// Check its full range against the original pack before allocating or seeking.
    pub(super) fn cached_record(&self, segment: &Segment, row: &[u8]) -> Result<Record> {
        let r = Record::parse(&mut Reader(row))?;
        if !super::valid_lengths(self.profile, self.compact, r.stored as usize, r.len)
            || r.offset < FIRST_RECORD
            || r.end()? > FIRST_RECORD + segment.record_bytes
        {
            return Err(bad("invalid cached index entry"));
        }
        Ok(r)
    }

    pub(super) fn page(
        &self,
        segment: &Segment,
        page: u32,
        cache: &mut IndexCache,
    ) -> Result<Arc<[u8]>> {
        let pages = self.limits.index_pages(INDEX_PAGE * 48);
        let most = if self.multi.is_some() {
            pages / 2
        } else {
            pages
        };
        segment.page(self.directory(&segment.pack), page, cache, most)
    }
    pub(super) fn include(&mut self, dir: &Path, i: Id) -> Result<()> {
        self.add_segment(dir, i, &mut None)
    }
    pub(super) fn add_segment(
        &mut self,
        dir: &Path,
        i: Id,
        index: &mut Option<Multi>,
    ) -> Result<()> {
        let raw = read_small(&dir.join(format!("{}.idx", hex(&i))))?;
        let rows = Index::open(&raw, i, self.profile, self.compact)?;
        let digest = rows.digest;
        let count = rows.count as u64;
        let mut buckets = Box::new([0u32; 257]);
        if index.as_mut().is_some_and(|m| !m.reserve(rows.count)) {
            *index = None;
        }
        let end = rows.scan(|position, r| {
            if let Some(multi) = index.as_mut() {
                multi.push(r.id, position, r.offset, r.stored, r.len);
            }
            buckets[usize::from(r.id[0]) + 1] += 1;
        })?;
        let mut f = self.open_pack(dir, i)?;
        let mut magic = [0; 8];
        read(&mut f, &mut magic)?;
        if &magic != (if self.compact { COMPACT } else { MAGIC })
            || Some(f.metadata()?.len()) != end.checked_add(48)
        {
            return Err(bad("pack header or length mismatch"));
        }
        f.seek(SeekFrom::Start(end))?;
        let mut footer = [0; 48];
        read(&mut f, &mut footer)?;
        if &footer[..8] != END || footer[8..16] != count.to_le_bytes() || footer[16..] != i {
            return Err(bad("bad pack footer"));
        }
        for b in 1..257 {
            buckets[b] += buckets[b - 1]
        }
        if let Some(incoming) = &mut self.incoming {
            incoming.packs.insert(i);
            // A single incoming pack can reproduce an old pack ID exactly.
            self.pack_files
                .get_mut()
                .unwrap()
                .retain(|((id, _), _)| *id != i);
        }
        if let Some(multi) = index.as_mut() {
            multi.packs += 1;
        }
        self.segments.push(Arc::new(Segment {
            pack: i,
            buckets,
            count: count as u32,
            digest,
            record_bytes: end - FIRST_RECORD,
        }));
        Ok(())
    }
    pub(super) fn find(&self, id: &Id) -> Result<Option<Entry>> {
        let first = match &self.incoming {
            Some(incoming) if incoming.missing.contains(id) => incoming.first,
            _ => 0,
        };
        let indexed = self.multi.as_ref().map_or(0, |index| index.packs);
        let start = indexed.max(first);
        if start == self.segments.len() && indexed > 0 && first == 0 {
            return Ok(self.multi.as_ref().and_then(|m| m.find(id, &self.segments)));
        }
        let mut cache = self.cache.lock().unwrap();
        let bucket = usize::from(id[0]);
        for (index, segment) in self.segments.iter().enumerate().skip(start).rev() {
            let (mut low, mut high) = (segment.buckets[bucket], segment.buckets[bucket + 1]);
            while low < high {
                let mid = low + (high - low) / 2;
                let page = self.page(segment, mid / INDEX_PAGE as u32, &mut cache)?;
                let offset = (mid as usize % INDEX_PAGE) * 48;
                let row = &page[offset..offset + 48];
                match row[..32].cmp(id) {
                    std::cmp::Ordering::Less => low = mid + 1,
                    std::cmp::Ordering::Greater => high = mid,
                    std::cmp::Ordering::Equal => {
                        let Record {
                            offset,
                            stored,
                            len,
                            ..
                        } = self.cached_record(segment, row)?;
                        return Ok(Some(Entry {
                            pack: segment.pack,
                            segment: index,
                            position: mid,
                            stored,
                            offset,
                            len,
                        }));
                    }
                }
            }
        }
        Ok(self
            .multi
            .as_ref()
            .and_then(|m| m.find(id, &self.segments))
            .filter(|e| e.segment >= first))
    }
    pub(super) fn open_pack(&self, dir: &Path, pack: Id) -> Result<File> {
        if dir == self.dir
            && let Some(path) = self.replacements.get(&pack)
        {
            return open_record(path);
        }
        open_record(&dir.join(format!("{}.pack", hex(&pack))))
    }
    // Keep the patch pack and its base packs open across alternating reads.
    pub(super) fn pack_file(&self, pack: Id) -> Result<Arc<File>> {
        let wanted = (pack, lane());
        let mut handles = self.pack_files.lock().unwrap();
        let entry = if let Some(index) = handles.iter().position(|(key, _)| *key == wanted) {
            handles.remove(index).unwrap()
        } else {
            let file = self.open_pack(self.directory(&pack), pack)?;
            if handles.len() == OPEN_PACKS * LANES {
                handles.pop_back();
            }
            (wanted, Arc::new(file))
        };
        let file = entry.1.clone();
        handles.push_front(entry);
        Ok(file)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_changed_index_cannot_point_outside_the_pack_records() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let key = id(b'B', &[0; 4]);
        let mut store = Store::load(dir, &[], Profile::Fixed, true).unwrap();
        let (packs, _, _) = store
            .accept(dir, dir, |take| {
                take(key, 4, crate::codec::independent(&[0; 4]).unwrap())
            })
            .unwrap();
        let path = dir.join(format!("{}.idx", hex(&packs[0])));
        let original = fs::read(&path).unwrap();
        // A single compact record starts at 8 and ends exactly at the footer.
        for offset in [u64::MAX, 7, 9] {
            fs::write(&path, &original).unwrap();
            let reopened = Store::load(dir, &packs, Profile::Fixed, true).unwrap();
            // Change the offset after validation, before the first page lookup.
            let mut changed = original.clone();
            changed[56 + 32..56 + 40].copy_from_slice(&offset.to_le_bytes());
            fs::write(&path, changed).unwrap();
            assert!(reopened.shape_of(key).is_err(), "offset {offset}");
            assert!(reopened.contains(&key).is_err(), "offset {offset}");
        }
    }

    #[test]
    fn a_local_and_a_downloaded_index_require_the_same_record_layout() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        for compact in [false, true] {
            let kind = if compact { b'K' } else { b'I' };
            let mut body = if compact { vec![0; 32] } else { Vec::new() };
            body.extend(2u64.to_le_bytes());
            let start = body.len();
            // IDs are sorted, but the second record is first in the pack.
            for (key, offset) in [(1, 48u64), (2, 8)] {
                body.extend([key; 32]);
                body.extend(offset.to_le_bytes());
                body.extend(4u32.to_le_bytes());
                body.extend(4u32.to_le_bytes());
            }
            let pack = id(kind, &body);
            let (length, rows) =
                Store::listed(&frame(kind, &body).unwrap(), pack, Profile::Fixed, compact).unwrap();
            assert_eq!(length, 8 + 2 * 40 + 48);
            assert_eq!((rows[0].offset, rows[1].offset), (48, 8));

            // Reframe each damaged body so the checksum alone cannot catch it.
            for (field, value) in [(0, 3), (32, 47), (32, 49), (40, 0), (40, 5), (44, 0)] {
                let mut damaged = body.clone();
                damaged[start + field] = value;
                let pack = id(kind, &damaged);
                let bytes = frame(kind, &damaged).unwrap();
                fs::write(dir.join(format!("{}.idx", hex(&pack))), &bytes).unwrap();
                let mut store = Store::load(dir, &[], Profile::Fixed, compact).unwrap();
                let local = store.include(dir, pack).unwrap_err();
                let remote = Store::listed(&bytes, pack, Profile::Fixed, compact).unwrap_err();
                assert_eq!(local.message, remote.message);
                assert!(store.segments.is_empty());
            }
        }
    }
}
