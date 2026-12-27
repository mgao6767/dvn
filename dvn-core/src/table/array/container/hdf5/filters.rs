//! The filters shipped with h5py and common HDF5 plugins. Use the same
//! chunk limit for each codec. No plugin is loaded from the filesystem.
use hdf5_reader::{error::Error, filters::FilterRegistry};

pub(super) fn registry(limit: usize) -> FilterRegistry {
    let mut registry = FilterRegistry::new();
    registry.register(
        32000,
        Box::new(move |filter, raw, _| {
            let size = *filter.client_data.get(2).ok_or_else(bad)? as usize;
            if size > limit {
                return Err(bad());
            }
            lzf(raw, size).ok_or_else(bad)
        }),
    );
    registry.register(
        32004,
        Box::new(move |_, raw, _| lz4(raw, limit).ok_or_else(bad)),
    );
    registry.register(
        32015,
        Box::new(move |_, raw, _| {
            let size = zstd_safe::get_frame_content_size(raw)
                .ok()
                .flatten()
                .filter(|&n| n <= limit as u64)
                .ok_or_else(bad)?;
            let mut out = vec![0; size as usize];
            let mut context = zstd_safe::DCtx::try_create().ok_or_else(bad)?;
            if context.decompress(out.as_mut_slice(), raw).ok() != Some(out.len()) {
                return Err(bad());
            }
            Ok(out)
        }),
    );
    registry
}

fn bad() -> Error {
    Error::DecompressionError("invalid or oversized HDF5 chunk".into())
}

// LZF encodes short runs of literal bytes and (length, distance) pairs.
// A match can overlap its destination, as in a run of a single byte.
fn lzf(mut raw: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(size.min(raw.len()));
    while let Some((&ctrl, tail)) = raw.split_first() {
        raw = tail;
        if ctrl < 32 {
            let (data, tail) = raw.split_at_checked(ctrl as usize + 1)?;
            if data.len() > size - out.len() {
                return None;
            }
            out.extend(data);
            raw = tail;
        } else {
            let mut len = usize::from(ctrl >> 5);
            if len == 7 {
                len += usize::from(*raw.split_off_first()?);
            }
            let distance = (usize::from(ctrl & 31) << 8) + usize::from(*raw.split_off_first()?) + 1;
            let from = out.len().checked_sub(distance)?;
            if len + 2 > size - out.len() {
                return None;
            }
            for i in from..from + len + 2 {
                out.push(out[i])
            }
        }
    }
    (out.len() == size).then_some(out)
}

// The LZ4 filter stores one block size, then a length for each block.
// The last block is often shorter. Incompressible blocks are literal.
fn lz4(mut raw: &[u8], limit: usize) -> Option<Vec<u8>> {
    fn take<const N: usize>(raw: &mut &[u8]) -> Option<[u8; N]> {
        let (v, tail) = raw.split_first_chunk()?;
        *raw = tail;
        Some(*v)
    }
    let size = usize::try_from(u64::from_be_bytes(take(&mut raw)?)).ok()?;
    let block = u32::from_be_bytes(take(&mut raw)?) as usize;
    if block == 0 || size > limit || size > raw.len().saturating_mul(256) {
        return None;
    }
    let mut out = vec![0; size];
    for dst in out.chunks_mut(block) {
        let n = u32::from_be_bytes(take(&mut raw)?) as usize;
        let (data, rest) = raw.split_at_checked(n)?;
        raw = rest;
        if n == dst.len() {
            dst.copy_from_slice(data)
        } else if lz4_flex::block::decompress_into(data, dst).ok() != Some(dst.len()) {
            return None;
        }
    }
    raw.is_empty().then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_lzf_runs_stop_at_the_chunk_boundary() {
        let bytes = [0, b'x', 0x40, 0];
        assert_eq!(lzf(&bytes, 5).unwrap(), b"xxxxx");
        assert!(lzf(&bytes, 4).is_none());
        assert!(lzf(&bytes[..3], 5).is_none());
        assert!(lzf(&[0x40, 0], 4).is_none());
    }

    #[test]
    fn a_short_lz4_block_must_fill_the_rest_of_the_chunk() {
        let mut bytes = 5u64.to_be_bytes().to_vec();
        bytes.extend(4u32.to_be_bytes());
        bytes.extend(4u32.to_be_bytes());
        bytes.extend(b"abcd");
        bytes.extend(1u32.to_be_bytes());
        bytes.push(b'e');
        assert_eq!(lz4(&bytes, 5).unwrap(), b"abcde");
        assert!(lz4(&bytes, 4).is_none());
        bytes.pop();
        assert!(lz4(&bytes, 5).is_none());
    }
}
