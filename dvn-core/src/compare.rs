//! Compare equal-length spans and emit coalesced half-open mismatch ranges.
use std::{ops::Range, sync::LazyLock};

#[derive(Clone, Copy)]
pub(crate) struct Kernel {
    width: usize,
    mask: unsafe fn(*const u8, *const u8) -> u64,
}
fn scalar_mask(left: &[u8], right: &[u8]) -> u64 {
    left.iter()
        .zip(right)
        .enumerate()
        .fold(0, |mask, (i, (a, b))| mask | (u64::from(a != b) << i))
}
unsafe fn scalar(left: *const u8, right: *const u8) -> u64 {
    // SAFETY: the dispatcher supplies eight readable bytes for this kernel.
    unsafe {
        scalar_mask(
            std::slice::from_raw_parts(left, 8),
            std::slice::from_raw_parts(right, 8),
        )
    }
}
#[cfg(target_arch = "x86_64")]
mod x86 {
    use std::arch::x86_64::*;
    #[target_feature(enable = "sse2")]
    pub unsafe fn sse(a: *const u8, b: *const u8) -> u64 {
        // SAFETY: both input windows contain 16 bytes. Unaligned loads are intentional.
        let (x, y) = unsafe { (_mm_loadu_si128(a.cast()), _mm_loadu_si128(b.cast())) };
        u64::from(!(_mm_movemask_epi8(_mm_cmpeq_epi8(x, y)) as u16))
    }
    #[target_feature(enable = "avx2")]
    pub unsafe fn avx(a: *const u8, b: *const u8) -> u64 {
        // SAFETY: both windows contain 32 bytes.
        let (x, y) = unsafe { (_mm256_loadu_si256(a.cast()), _mm256_loadu_si256(b.cast())) };
        u64::from(!(_mm256_movemask_epi8(_mm256_cmpeq_epi8(x, y)) as u32))
    }
    #[target_feature(enable = "avx512bw,avx512f")]
    pub unsafe fn avx512(a: *const u8, b: *const u8) -> u64 {
        // SAFETY: both windows contain 64 bytes.
        let (x, y) = unsafe { (_mm512_loadu_si512(a.cast()), _mm512_loadu_si512(b.cast())) };
        _mm512_cmpneq_epi8_mask(x, y)
    }
}
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn neon(a: *const u8, b: *const u8) -> u64 {
    use std::arch::aarch64::*;
    let weights = [1u8, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
    // SAFETY: both inputs and weights contain 16 readable bytes.
    let (x, y, w) = unsafe { (vld1q_u8(a), vld1q_u8(b), vld1q_u8(weights.as_ptr())) };
    let neq = vandq_u8(vmvnq_u8(vceqq_u8(x, y)), w);
    u64::from(vaddv_u8(vget_low_u8(neq))) | u64::from(vaddv_u8(vget_high_u8(neq))) << 8
}
fn supported() -> Vec<Kernel> {
    let mut list = vec![Kernel {
        width: 8,
        mask: scalar,
    }];
    #[cfg(target_arch = "x86_64")]
    {
        list.push(Kernel {
            width: 16,
            mask: x86::sse,
        });
        if std::is_x86_feature_detected!("avx2") {
            list.push(Kernel {
                width: 32,
                mask: x86::avx,
            })
        }
        if std::is_x86_feature_detected!("avx512bw") && std::is_x86_feature_detected!("avx512f") {
            list.push(Kernel {
                width: 64,
                mask: x86::avx512,
            })
        }
    }
    #[cfg(target_arch = "aarch64")]
    if std::arch::is_aarch64_feature_detected!("neon") {
        list.push(Kernel {
            width: 16,
            mask: neon,
        })
    }
    list
}
pub(crate) static AUTO: LazyLock<Kernel> = LazyLock::new(|| *supported().last().unwrap());
impl Kernel {
    pub fn runs(self, a: &[u8], b: &[u8], mut emit: impl FnMut(Range<usize>) -> bool) -> bool {
        assert_eq!(a.len(), b.len());
        let mut offset = 0;
        let mut open = None;
        while offset < a.len() {
            let width = self.width.min(a.len() - offset);
            let mut mask = if width == self.width {
                // SAFETY: runtime detection selected this kernel and both slices have a full window.
                unsafe { (self.mask)(a[offset..].as_ptr(), b[offset..].as_ptr()) }
            } else {
                scalar_mask(&a[offset..], &b[offset..])
            };
            if mask & 1 == 0
                && let Some(start) = open.take()
                && !emit(start..offset)
            {
                return false;
            }
            while mask != 0 {
                let start = mask.trailing_zeros() as usize;
                let end = start + (mask >> start).trailing_ones() as usize;
                open.get_or_insert(offset + start);
                if end < width && !emit(open.take().unwrap()..offset + end) {
                    return false;
                }
                mask = if end == 64 {
                    0
                } else {
                    mask & (u64::MAX << end)
                };
            }
            offset += width;
        }
        open.is_none_or(|start| emit(start..offset))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn kernels_match_byte_oracle_for_alignments_and_tails() {
        let a = vec![0; 256];
        for kernel in supported() {
            for offset in 0..64 {
                for len in [0, 1, 7, 15, 16, 31, 32, 63, 64, 65, 129] {
                    for period in [1, 2, 3, 17, 65] {
                        let mut b = a.clone();
                        for (i, v) in b.iter_mut().enumerate() {
                            *v = u8::from(i % period != period / 2 || period == 1)
                        }
                        let start = 63 - offset;
                        let right = &b[start..start + len];
                        let mut actual = vec![];
                        kernel.runs(&a[offset..offset + len], right, |r| {
                            actual.push(r);
                            true
                        });
                        let mut expected = Vec::<Range<usize>>::new();
                        for (i, &v) in right.iter().enumerate() {
                            if v != 0 {
                                if let Some(last) = expected.last_mut()
                                    && last.end == i
                                {
                                    last.end += 1
                                } else {
                                    expected.push(i..i + 1)
                                }
                            }
                        }
                        assert_eq!(actual, expected)
                    }
                }
            }
        }
    }
}
