//! Changed paths as in Git's version 2 commit-graph Bloom filters.
//! Each path and its directories count once, relative to parent one.
use crate::model::Tree;
use murmur3::murmur3_32_of_slice;
use std::collections::HashSet;

const MAX: usize = 512;
const BITS: usize = 10;
pub(super) const BYTES: usize = (MAX * BITS).div_ceil(8);

/// Hash a path once for the entire walk. Git combines the two hashes
/// with 32-bit wraparound before reducing to the size of each filter.
pub(crate) struct Key([u32; 7]);
impl Key {
    pub fn new(path: &str) -> Self {
        let a = murmur3_32_of_slice(path.as_bytes(), 0x293a_e76f);
        let b = murmur3_32_of_slice(path.as_bytes(), 0x7e64_6e2c);
        Self(std::array::from_fn(|i| {
            a.wrapping_add(b.wrapping_mul(i as u32))
        }))
    }
    fn bits(&self, len: usize) -> impl Iterator<Item = (usize, u8)> {
        self.0.into_iter().map(move |hash| {
            let bit = hash as usize % (len * 8);
            (bit / 8, 1 << (bit % 8))
        })
    }
    pub fn possible(&self, filter: &[u8]) -> bool {
        filter.is_empty()
            || self
                .bits(filter.len())
                .all(|(byte, mask)| filter[byte] & mask != 0)
    }
}

pub(super) fn changed(old: &Tree, new: &Tree) -> Box<[u8]> {
    let mut paths = HashSet::new();
    let changed = new
        .iter()
        .filter_map(|(path, file)| (old.get(path) != Some(file)).then_some(path));
    let removed = old.keys().filter(|path| !new.contains_key(*path));
    for path in changed.chain(removed) {
        let mut name = path.as_str();
        while paths.insert(name) {
            if paths.len() > MAX {
                return Box::new([0xff]);
            }
            let Some((dir, _)) = name.rsplit_once('/') else {
                break;
            };
            name = dir;
        }
    }
    let len = (paths.len() * BITS).div_ceil(8).max(1);
    let mut filter = vec![0; len];
    for path in paths {
        for (byte, mask) in Key::new(path).bits(len) {
            filter[byte] |= mask;
        }
    }
    filter.into_boxed_slice()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_match_git() {
        // BDAT bytes written by Git 2.56 with changedPathsVersion=2.
        let empty = Tree::new();
        for (path, expected) in [
            ("data.csv", &[0x55, 0x2a][..]),
            ("path/to/rates.csv", &[0xac, 0xe7, 0x22, 0x38]),
            ("étude.csv", &[1, 0]),
        ] {
            let files = Tree::from([(path.to_string(), [1; 32])]);
            assert_eq!(&*changed(&empty, &files), expected);
            assert_eq!(&*changed(&files, &empty), expected);
            assert_eq!(&*changed(&files, &files), &[0]);
            assert!(Key::new(path).possible(expected));
        }
        let many = (0..=MAX).map(|n| (n.to_string(), [2; 32])).collect();
        assert_eq!(&*changed(&empty, &many), &[0xff]);
        assert!(Key::new("any").possible(&[]));
    }
}
