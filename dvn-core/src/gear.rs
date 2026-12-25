//! Fast search for Gear cuts.
//!
//! The hash shifts left by one bit per byte and the cut rules test only its low bits. For
//! a target of 2^k they test at most k + 1 bits, so a position depends on the k bytes
//! before it and its own byte. Any stretch of a file can therefore be searched before
//! earlier cuts are known. Only the first k positions after a chunk's minimum length
//! differ, because the hash restarts there.
use std::sync::LazyLock;

pub(crate) static TABLE: LazyLock<[u64; 256]> = LazyLock::new(|| {
    std::array::from_fn(|b| {
        let mut h = blake3::Hasher::new();
        // The name that dvn had when this table was fixed. It is part of the format.
        h.update(b"rdv-gear-v1");
        h.update(&[b as u8]);
        u64::from_le_bytes(h.finalize().as_bytes()[..8].try_into().unwrap())
    })
});
/// Positions tested by one call of `quiet`.
const STRIDE: usize = 8192;

pub(crate) struct Gear {
    pub target: usize,
    /// Table entries moved up so that only the bits of the looser rule remain.
    high: [u32; 256],
}
impl Gear {
    pub fn new(target: usize) -> Self {
        assert!(target.is_power_of_two() && (1024..1 << 30).contains(&target));
        let shift = 33 - target.trailing_zeros();
        Self {
            target,
            high: std::array::from_fn(|b| (TABLE[b] as u32) << shift),
        }
    }
    pub fn min(&self) -> usize {
        self.target / 4
    }
    pub fn max(&self) -> usize {
        self.target * 4
    }
    /// Bytes before a position that its hash depends on.
    pub fn lead(&self) -> usize {
        self.target.trailing_zeros() as usize
    }
    fn strict(&self) -> u64 {
        self.target as u64 * 2 - 1
    }
    /// Pass every possible cut after the lead-in to `found`, in order, until it returns
    /// false. The flag tells whether the position also meets the stricter early rule.
    pub fn marks(&self, bytes: &[u8], mut found: impl FnMut(usize, bool) -> bool) {
        let lead = self.lead();
        let loose = self.target as u64 / 2 - 1;
        for start in (lead..bytes.len()).step_by(STRIDE) {
            let block = &bytes[start - lead..bytes.len().min(start + STRIDE)];
            if block.len() == lead + STRIDE && quiet(&self.high, block, lead) {
                continue;
            }
            let mut hash = 0u64;
            for (n, &b) in block.iter().enumerate() {
                hash = (hash << 1).wrapping_add(TABLE[usize::from(b)]);
                if n >= lead
                    && hash & loose == 0
                    && !found(start - lead + n, hash & self.strict() == 0)
                {
                    return;
                }
            }
        }
    }
    /// Search the positions just after the minimum length, where the hash restarts.
    pub fn restart(&self, bytes: impl IntoIterator<Item = u8>) -> Option<usize> {
        let mut hash = 0u64;
        bytes.into_iter().position(|b| {
            hash = (hash << 1).wrapping_add(TABLE[usize::from(b)]);
            hash & self.strict() == 0
        })
    }
    /// Whether a possible cut at this position of a chunk ends the chunk.
    pub fn ends(&self, position: usize, strict: bool) -> bool {
        strict || position >= self.target - 1
    }
    /// Length of the first chunk in `bytes`, or None if the chunk needs more input.
    pub fn first_cut(&self, bytes: &[u8]) -> Option<usize> {
        let (min, max) = (self.min(), self.max());
        let window = bytes.get(min..bytes.len().min(max))?;
        let head = &window[..window.len().min(self.lead())];
        if let Some(n) = self.restart(head.iter().copied()) {
            return Some(min + n + 1);
        }
        let mut cut = None;
        self.marks(window, |n, strict| {
            if self.ends(min + n, strict) {
                cut = Some(min + n + 1);
            }
            cut.is_none()
        });
        cut.or((bytes.len() >= max).then_some(max))
    }
}
/// Whether no position after the lead-in has a zero hash. Four interleaved stretches keep
/// the CPU busy while each waits for its own previous hash. AVX2 versions built on gather
/// and on byte shuffles were no more than 15% faster.
fn quiet(table: &[u32; 256], bytes: &[u8], lead: usize) -> bool {
    const LANE: usize = STRIDE / 4;
    let lane = |n: usize| &bytes[n * LANE..][..lead + LANE];
    let lanes = [lane(0), lane(1), lane(2), lane(3)];
    let step = |hash: u32, b: u8| (hash << 1).wrapping_add(table[usize::from(b)]);
    let mut hash = lanes.map(|l| l[..lead].iter().fold(0, |h, &b| step(h, b)));
    let mut zero = 0;
    let [a, b, c, d] = lanes.map(|l| &l[lead..][..LANE]);
    for n in 0..LANE {
        hash = [
            step(hash[0], a[n]),
            step(hash[1], b[n]),
            step(hash[2], c[n]),
            step(hash[3], d[n]),
        ];
        // The top bit of `h - 1 & !h` is set only for zero.
        for h in hash {
            zero |= h.wrapping_sub(1) & !h;
        }
    }
    zero >> 31 == 0
}
#[cfg(test)]
mod tests {
    use super::*;
    /// The rule as the format defines it, one byte at a time.
    fn reference(bytes: &[u8], target: usize) -> Option<usize> {
        let mut hash = 0u64;
        for (n, &b) in bytes.iter().enumerate().skip(target / 4).take(target * 4) {
            if n == target * 4 {
                break;
            }
            hash = hash.wrapping_shl(1).wrapping_add(TABLE[usize::from(b)]);
            let len = n + 1;
            let mask = if len < target { target * 2 } else { target / 2 } as u64 - 1;
            if hash & mask == 0 || len == target * 4 {
                return Some(len);
            }
        }
        None
    }
    #[test]
    fn lanes_find_the_same_cuts_as_the_byte_rule() {
        let mut noise = vec![0; 3 << 20];
        blake3::Hasher::new().finalize_xof().fill(&mut noise);
        let text: Vec<u8> = (0..1u32 << 17)
            .flat_map(|n| format!("{},", n / 7).into_bytes())
            .collect();
        for target in [1024, 4096, 65536, 262144] {
            let gear = Gear::new(target);
            for data in [&noise[..], &text, &vec![0; 1 << 20], &vec![b'x'; 1 << 20]] {
                let mut at = 0;
                while at < data.len() {
                    let expected = reference(&data[at..], target);
                    assert_eq!(gear.first_cut(&data[at..]), expected, "{target} at {at}");
                    at += expected.unwrap_or(data.len());
                }
            }
            for len in (0..=target / 4 + 40).chain(target - 3..target + 3) {
                assert_eq!(
                    gear.first_cut(&noise[..len]),
                    reference(&noise[..len], target)
                );
            }
        }
    }
}
