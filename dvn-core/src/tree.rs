//! The BLAKE3 hash of a long input whose parts were hashed separately.
use blake3::{
    Hasher,
    hazmat::{ChainingValue, HasherExt, Mode, merge_subtrees_non_root, merge_subtrees_root},
};

/// Every part except the last has this length. It must be a power of two.
pub(crate) const PART: usize = 1 << 20;

/// Hash one of several parts, starting at `index * PART`.
pub(crate) fn part(index: u64, bytes: &[u8]) -> ChainingValue {
    debug_assert!(!bytes.is_empty() && bytes.len() <= PART);
    Hasher::new()
        .set_input_offset(index * PART as u64)
        .update(bytes)
        .finalize_non_root()
}
/// Combine the parts of an input. There must be at least two.
pub(crate) fn root(parts: &[ChainingValue]) -> blake3::Hash {
    let (left, right) = split(parts);
    merge_subtrees_root(&join(left), &join(right), Mode::Hash)
}
fn join(parts: &[ChainingValue]) -> ChainingValue {
    if let [one] = parts {
        return *one;
    }
    let (left, right) = split(parts);
    merge_subtrees_non_root(&join(left), &join(right), Mode::Hash)
}
/// The left side takes the largest power of two that leaves something for the right.
fn split(parts: &[ChainingValue]) -> (&[ChainingValue], &[ChainingValue]) {
    parts.split_at(parts.len().next_power_of_two() / 2)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn separate_parts_give_the_ordinary_hash() {
        let mut data = vec![0; 9 * PART + 5];
        Hasher::new().update(b"tree").finalize_xof().fill(&mut data);
        for count in 1..=9 {
            for extra in [1, 1024, 1025, PART - 1, PART] {
                let data = &data[..((count * PART) + extra).min(data.len())];
                let parts: Vec<_> = data
                    .chunks(PART)
                    .enumerate()
                    .map(|(n, bytes)| part(n as u64, bytes))
                    .collect();
                assert_eq!(root(&parts), blake3::hash(data), "{count} {extra}");
            }
        }
    }
}
