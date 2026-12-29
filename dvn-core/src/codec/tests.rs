use super::delta::shared_ends;
use super::*;

/// Rows of a table: each differs a little from the one before.
fn table(seed: u32, len: usize) -> Vec<u8> {
    let mut x = seed | 1;
    let mut bytes = Vec::with_capacity(len + 64);
    while bytes.len() < len {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        bytes.extend_from_slice(format!("{:08},{:5},row of a table\n", x, x % 977).as_bytes())
    }
    bytes.truncate(len);
    bytes
}

#[test]
fn frames_come_back_and_a_compressor_stays_within_its_memory() {
    // The longest chunk behind the longest bases.
    let bases = table(1, BASE_CHUNKS << 20);
    let raw = [&bases[300_000..900_000], &table(2, 448_576)[..]].concat();
    let alone = independent(&raw).unwrap();
    assert!(alone.len() < raw.len() / 2);
    let (back, depth) =
        decode_alone(&alone, raw.len() as u32, 0, |_, _| Err(bad("no base"))).unwrap();
    assert!(back[..] == raw[..] && depth == 0);
    PACK.with(|slot| assert!(slot.borrow().as_ref().unwrap().sizeof() <= WORK));
    let ids = [[7; 32], [8; 32]];
    let mut packer = Packer::default();
    let dense = packer.dense(&ids, &bases, &raw).unwrap();
    // What the bases hold costs next to nothing.
    assert!(
        dense.len() < alone.len() * 2 / 3,
        "{} {}",
        dense.len(),
        alone.len()
    );
    assert!(packer.0.as_ref().unwrap().sizeof() <= FAR_WORK);
    assert!(dense_back(&dense, &bases, raw.len()).unwrap()[..] == raw[..]);
    let halves = |id: Id, _| {
        let half = if id == ids[0] {
            &bases[..1 << 20]
        } else {
            &bases[1 << 20..]
        };
        Ok((Buffer::copy(half), 0))
    };
    let (back, depth) = decode_alone(&dense, raw.len() as u32, 1, halves).unwrap();
    assert!(back[..] == raw[..] && depth == 1);
    // Without the bases, or with other ones, the frame does not give the chunk.
    let other = table(3, bases.len());
    assert!(!dense_back(&dense, &other, raw.len()).is_ok_and(|b| b[..] == raw[..]));
    // Noise that the start of long bases holds is found there, in whatever order.
    let mut y = 99u64;
    let mut next = || {
        y = y
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (y >> 56) as u8
    };
    let far: Vec<u8> = (0..2 << 20).map(|_| next()).collect();
    let moved: Vec<u8> = far[..400 * 320]
        .chunks(320)
        .flat_map(|row| [&row[160..], &row[..100], &row[100..160]].concat())
        .collect();
    let dense = packer.dense(&ids, &far, &moved).unwrap();
    assert!(dense.len() < moved.len() / 20, "{}", dense.len());
    assert!(dense_back(&dense, &far, moved.len()).unwrap()[..] == moved[..]);
    // Noise is left as it is, and zeros take one byte.
    let mut x = 7u64;
    let noise: Vec<u8> = (0..100_000)
        .map(|_| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 56) as u8
        })
        .collect();
    assert!(independent(&noise).is_none());
    assert_eq!(independent(&[0; 5000]).unwrap()[..], [ZERO]);
}

#[test]
fn shared_ends_count_what_an_insertion_leaves() {
    let old: Vec<u8> = (0..5000u32).map(|n| (n * 31 % 251) as u8).collect();
    assert_eq!(shared_ends(&old, &old), old.len());
    assert_eq!(shared_ends(&old, &[]), 0);
    for at in [0, 1, 63, 64, 65, 2500, 4999, 5000] {
        for extra in [1, 7, 64, 300] {
            let mut new = old.clone();
            // No inserted byte equals a neighbour, so the count is exact.
            new.splice(at..at, std::iter::repeat_n(255, extra));
            assert_eq!(shared_ends(&old, &new), old.len(), "{at} {extra}");
            assert_eq!(shared_ends(&new, &old), old.len(), "{at} {extra}");
        }
    }
    let mut other = old.clone();
    other[10] = 255;
    other[4000] = 255;
    assert_eq!(shared_ends(&old, &other), 10 + 999);
}

#[test]
fn resemblance_is_found_wherever_the_content_starts() {
    let old: Vec<u8> = (0..300_000u32)
        .flat_map(|n| n.wrapping_mul(2_654_435_761).to_le_bytes())
        .collect();
    // The new chunk starts far inside the old one and has its own edits.
    let mut new = old[400_000..900_000].to_vec();
    new.splice(100_000..100_000, *b"inserted");
    new.drain(300_000..300_100);
    assert!(resembles(&old, &new));
    let other: Vec<u8> = (0..125_000u32)
        .flat_map(|n| (n.wrapping_mul(40_503) + 7).to_le_bytes())
        .collect();
    assert!(!resembles(&old, &other));
}

#[test]
fn resemblance_survives_many_small_edits() {
    let text = |seed: u32| -> Vec<u8> {
        (0..30_000u32)
            .flat_map(|n| format!("{},{}\n", n, n.wrapping_mul(seed) % 9973).into_bytes())
            .collect()
    };
    let old = text(7919);
    let mut new = old.clone();
    // Insertions and removals every few thousand bytes, also right at both ends.
    for n in (0..60).rev() {
        let at = n * new.len() / 60;
        if n % 2 == 0 {
            new.splice(at..at, *b"inserted row\n");
        } else {
            new.drain(at..at + 9);
        }
    }
    assert!(shared_ends(&old, &new) < new.len() / 8);
    assert!(resembles(&old, &new) && resembles(&new, &old));
    assert!(!resembles(&old, &text(104_729)));
    let mut noise = vec![0; old.len()];
    blake3::Hasher::new().finalize_xof().fill(&mut noise);
    assert!(!resembles(&old, &noise) && !resembles(&noise, &old));
    assert!(!resembles(&old, b"short") && !resembles(b"short", &old));
}

#[test]
fn tiny_patches_equal_the_patch_of_the_full_choice() {
    let text: Vec<u8> = (0..400_000u32)
        .flat_map(|n| (n % 977).to_string().into_bytes())
        .collect();
    let mut noise = vec![0; 1 << 18];
    blake3::Hasher::new().finalize_xof().fill(&mut noise);
    let mut constant = vec![9; 1 << 18];
    constant[5] = 1;
    let (mut taken, mut left) = (0, 0);
    for data in [&text[..1 << 18], &noise, &constant] {
        for len in [9_000, 10_199, 10_200, 11_000, 70_001, 1 << 18] {
            for edits in [1, 5, 30, 120, 400] {
                let base = &data[..len];
                let mut raw = base.to_vec();
                for n in 0..edits {
                    raw[(n * 7919 + 13) % len] ^= 0x55
                }
                // The full choice makes the same patch, unless the chunk alone is
                // so short that it gives the patch no room.
                let full = delta(&raw, base, [4; 32], 0, len);
                let Some(tiny) = tiny_patch(&raw, base, [4; 32], 0) else {
                    left += 1;
                    continue;
                };
                taken += 1;
                assert_eq!(tiny[..], full.unwrap()[..], "{len} {edits}");
            }
        }
    }
    assert!(taken > 20 && left > 20, "{taken} {left}");
}

#[test]
fn codecs_round_trip_and_reject_malformed_inputs() {
    let mut noise = vec![0; 262144];
    blake3::Hasher::new()
        .update(b"codec-fixture")
        .finalize_xof()
        .fill(&mut noise);
    for data in [vec![0; 1024], vec![3; 8192]] {
        let encoded = independent(&data).unwrap();
        let (got, d) = decode_alone(&encoded, data.len() as u32, 2, |_, _| panic!()).unwrap();
        assert_eq!(got[..], data);
        assert_eq!(d, 0)
    }
    assert!(independent(&noise).is_none());
    let base_id = [7; 32];
    let mut sparse = noise.clone();
    sparse[3] ^= 1;
    sparse[1023] ^= 15;
    let dense: Vec<_> = noise.iter().map(|b| b ^ 0x5a).collect();
    for (tag, raw) in [(PATCH, sparse), (XOR, dense)] {
        let encoded = delta(&raw, &noise, base_id, 1, raw.len()).unwrap();
        assert_eq!(encoded[0], tag);
        let source = |i, _| {
            assert_eq!(i, base_id);
            Ok((noise.clone().into(), 1))
        };
        let (got, d) = decode_alone(&encoded, raw.len() as u32, 2, source).unwrap();
        assert_eq!(got[..], raw);
        assert_eq!(d, 2);
        assert!(decode_alone(&encoded, raw.len() as u32, 1, source).is_err());
        assert!(decode_alone(&encoded, raw.len() as u32, 0, |_, _| panic!()).is_err());
        assert!(delta(&raw, &noise, base_id, 2, raw.len()).is_none());
    }
    for body in [
        &[1, 0, 0][..],
        &[0x81, 0, 0, 1, 42],
        &[1, 8, 1, 42],
        &[1, 0, 1, 42, 0],
        &[255, 255, 255, 255, 31],
    ] {
        let mut encoded = vec![PATCH];
        encoded.extend(base_id);
        encoded.extend(body);
        assert!(decode_alone(&encoded, 8, 2, |_, _| Ok((vec![0; 8].into(), 0))).is_err());
    }
}
