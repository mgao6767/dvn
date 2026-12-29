//! Locate a chunk in the pack indexes and open the pack that holds it.
use super::{
    COMPACT, END, Entry, INDEX_PAGE, IndexCache, LANES, MAGIC, OPEN_PACKS, Segment, Store, lane,
    multi::Multi, read,
};
use crate::{Result, bad, format::*};
use std::{
    fs::File,
    io::{Seek, SeekFrom},
    path::Path,
    sync::Arc,
};

impl Store {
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
        let kind = if self.compact { b'K' } else { b'I' };
        let mut r = Reader(unframe(&raw, kind, Some(i))?);
        let digest = if self.compact { Some(r.id()?) } else { None };
        let count = r.u64()?;
        if count.checked_mul(48) != Some(r.0.len() as u64) {
            return Err(bad("invalid index size"));
        }
        let mut end = 8u64;
        let mut last = None;
        let mut intervals = Vec::new();
        let mut buckets = Box::new([0u32; 257]);
        if index.as_mut().is_some_and(|m| !m.reserve(count as usize)) {
            *index = None;
        }
        for position in 0..count {
            let object = r.id()?;
            let offset = r.u64()?;
            let stored = r.u32()?;
            let len = r.u32()?;
            if stored == 0
                || stored > len
                || (!self.compact && stored != len)
                || len == 0
                || len as usize > self.max_chunk()
                || last.is_some_and(|x| x >= object)
            {
                return Err(bad("invalid index entry"));
            }
            if let Some(multi) = index.as_mut() {
                multi.push(object, position as u32, offset, stored, len);
            }
            last = Some(object);
            intervals.push((offset, stored));
            buckets[usize::from(object[0]) + 1] += 1;
        }
        intervals.sort_unstable();
        for (off, n) in intervals {
            if off != end {
                return Err(bad("overlapping or missing pack record"));
            }
            end = end
                .checked_add(36 + u64::from(n))
                .ok_or_else(|| bad("pack length overflow"))?;
        }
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
            record_bytes: end - 8,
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
                let mut r = Reader(&page[offset..offset + 48]);
                match r.id()?.cmp(id) {
                    std::cmp::Ordering::Less => low = mid + 1,
                    std::cmp::Ordering::Greater => high = mid,
                    std::cmp::Ordering::Equal => {
                        let offset = r.u64()?;
                        let stored = r.u32()?;
                        let len = r.u32()?;
                        if len == 0
                            || len as usize > self.max_chunk()
                            || stored == 0
                            || stored > len
                            || (!self.compact && stored != len)
                        {
                            return Err(bad("invalid cached index entry"));
                        }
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
