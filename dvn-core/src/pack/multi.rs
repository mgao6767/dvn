//! One sorted index for the immutable prefix of a catalogue. Build it during
//! validation, without opening another file. New packs stay ahead of it.
use super::{Entry, Id, Segment};
use std::sync::Arc;

struct Location {
    id: Id,
    segment: u32,
    position: u32,
    offset: u64,
    stored: u32,
    len: u32,
}

pub(super) struct Multi {
    entries: Vec<Location>,
    buckets: [usize; 257],
    pub packs: usize,
    room: usize,
}
impl Multi {
    pub fn new(room: usize) -> Self {
        Self {
            entries: Vec::new(),
            buckets: [0; 257],
            packs: 0,
            room,
        }
    }
    pub fn reserve(&mut self, count: usize) -> bool {
        let max = self.room / size_of::<Location>();
        if self.entries.len() + count > max {
            return false;
        }
        if self.entries.capacity() - self.entries.len() < count {
            let want = (self.entries.capacity() * 2)
                .max(self.entries.len() + count)
                .min(max);
            if self
                .entries
                .try_reserve_exact(want - self.entries.len())
                .is_err()
            {
                return false;
            }
        }
        true
    }
    pub fn push(&mut self, id: Id, position: u32, offset: u64, stored: u32, len: u32) {
        self.entries.push(Location {
            id,
            segment: self.packs as u32,
            position,
            offset,
            stored,
            len,
        });
    }
    pub fn finish(mut self) -> Self {
        self.entries
            .sort_unstable_by(|a, b| a.id.cmp(&b.id).then_with(|| b.segment.cmp(&a.segment)));
        // The ordinary search chooses the newest copy, including during repair.
        self.entries.dedup_by_key(|e| e.id);
        for entry in &self.entries {
            self.buckets[usize::from(entry.id[0]) + 1] += 1;
        }
        for i in 1..257 {
            self.buckets[i] += self.buckets[i - 1];
        }
        self
    }
    pub fn find(&self, id: &Id, segments: &[Arc<Segment>]) -> Option<Entry> {
        let bucket = usize::from(id[0]);
        let entries = &self.entries[self.buckets[bucket]..self.buckets[bucket + 1]];
        let location = &entries[entries.binary_search_by_key(id, |e| e.id).ok()?];
        let segment = location.segment as usize;
        Some(Entry {
            pack: segments[segment].pack,
            segment,
            position: location.position,
            offset: location.offset,
            stored: location.stored,
            len: location.len,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::Group;

    #[test]
    fn a_multi_pack_search_uses_the_newest_copy_and_respects_the_budget() {
        let mut index = Multi::new(5 * size_of::<Location>());
        let mut segments = Vec::new();
        for i in 0..5u8 {
            assert!(index.reserve(1));
            index.push([if i == 0 { 255 } else { i % 2 }; 32], 0, i.into(), 1, 2);
            segments.push(Arc::new(Segment {
                pack: [i; 32],
                buckets: Box::new([0; 257]),
                count: 1,
                digest: None,
                record_bytes: 37,
            }));
            index.packs += 1;
        }
        assert!(!index.reserve(1));
        let index = index.finish();
        for (id, pack) in [(255, 0), (0, 4), (1, 3)] {
            let entry = index.find(&[id; 32], &segments).unwrap();
            assert_eq!(entry.pack, [pack; 32]);
            assert_eq!(entry.offset, u64::from(pack));
        }
        assert!(index.find(&[2; 32], &segments).is_none());
    }

    #[test]
    fn the_multi_pack_index_matches_a_search_of_each_pack() {
        use crate::{Limits, Profile, format::id, pack::Store};
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        let mut packs = Vec::new();
        let mut keys = Vec::new();
        for n in 0u32..16 {
            let bytes = n.to_le_bytes();
            let key = id(b'B', &bytes);
            let made = Store::gather(
                dir,
                dir,
                (Profile::Fixed, true),
                Limits::default(),
                |take| take(key, 4, bytes.to_vec().into()),
            )
            .unwrap();
            packs.push(made.segments[0].pack);
            keys.push(key);
        }
        let mut store = Store::load(dir, &packs[..15], Profile::Fixed, true).unwrap();
        assert!(store.multi.is_some());
        let mut search = store.share();
        search.multi = None;
        assert!(!store.contains(&keys[15]).unwrap());
        store.include(dir, packs[15]).unwrap();
        search.include(dir, packs[15]).unwrap();
        for (n, key) in keys.iter().enumerate() {
            let a = store.find(key).unwrap().unwrap();
            let b = search.find(key).unwrap().unwrap();
            assert_eq!(
                (a.segment, a.position, a.offset),
                (b.segment, b.position, b.offset)
            );
            assert_eq!(store.read(*key, 4).unwrap()[..], (n as u32).to_le_bytes());
        }
        let mut repair = crate::pack::Repairs::default().receiving(&store, dir, &keys[..1]);
        assert!(!repair.contains(&keys[0]).unwrap());
        repair.include(dir, packs[0]).unwrap();
        assert_eq!(repair.find(&keys[0]).unwrap().unwrap().segment, packs.len());
        assert_eq!(store.find(&keys[0]).unwrap().unwrap().segment, 0);
    }

    #[test]
    fn geometric_groups_keep_old_packs_until_the_tail_catches_up() {
        let mut groups = Vec::new();
        for (i, count) in [16, 4, 1, 1].into_iter().enumerate() {
            Group::append(&mut groups, i, count, count * 100);
        }
        assert_eq!(groups.len(), 3);
        assert_eq!(groups[2].packs, [2, 3]);
        Group::append(&mut groups, 4, 2, 200);
        assert_eq!(groups[0].packs, [0]);
        assert_eq!(groups[1].packs, [1, 2, 3, 4]);
        Group::append(&mut groups, 5, 1, super::super::TARGET);
        assert_eq!(groups.len(), 3);
    }
}
