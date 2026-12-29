use super::*;

#[test]
fn gear_boundaries_match_reference_across_reads() {
    use crate::{
        Profile,
        pages::{CDC_MAX, CDC_MIN},
        scan::stream,
    };
    // Independent specification oracle consumes complete slices one byte at a time.
    let table: [u64; 256] = std::array::from_fn(|b| {
        let mut seed = b"rdv-gear-v1".to_vec();
        seed.push(b as u8);
        u64::from_le_bytes(blake3::hash(&seed).as_bytes()[..8].try_into().unwrap())
    });
    let mut random = vec![0; 3 * CDC_MAX + 11];
    blake3::Hasher::new()
        .update(b"cdc fixture")
        .finalize_xof()
        .fill(&mut random);
    for bytes in [
        random,
        vec![0; 2 * CDC_MAX + 1],
        vec![99; CDC_MIN - 1],
        vec![42; CDC_MIN],
        vec![],
    ] {
        let mut expected = Vec::new();
        let mut pos = 0;
        while pos < bytes.len() {
            let start = pos;
            pos = (start + CDC_MIN).min(bytes.len());
            let mut h = 0u64;
            while pos < bytes.len() && pos - start < CDC_MAX {
                h = h.wrapping_mul(2).wrapping_add(table[bytes[pos] as usize]);
                pos += 1;
                let bits = if pos - start < BLOCK { 19 } else { 17 };
                if h.is_multiple_of(1 << bits) {
                    break;
                }
            }
            expected.push((id(b'B', &bytes[start..pos]), pos - start));
        }
        for max in [19, 65537, CDC_MAX] {
            let mut got = Vec::new();
            let n = stream(
                Fragmented {
                    bytes: &bytes,
                    max,
                    reads: 0,
                },
                Profile::Gear,
                |i, b| {
                    got.push((i, b.len()));
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(n, bytes.len() as u64);
            assert_eq!(got, expected)
        }
    }
}

#[test]
fn a_record_batch_is_limited_by_bytes_as_well_as_count() {
    let dir = tempfile::tempdir().unwrap();
    let limits = crate::Limits {
        memory_mib: 32,
        ..Default::default()
    };
    let records = Records::new(dir.path(), limits);
    let data = vec![7; limits.ahead() / 2];
    let first = records.put(b'T', &data).unwrap();
    assert_eq!(records.put(b'T', &data).unwrap(), first);
    assert!(!dir.path().join(hex(&first)).exists());
    // With their headers and IDs two halves no longer fit together.
    let second = records.put(b'F', &data).unwrap();
    assert_eq!(get(dir.path(), b'T', first).unwrap(), data);
    assert!(!dir.path().join(hex(&second)).exists());
    let large = vec![9; limits.ahead() + 1];
    let third = records.put(b'T', &large).unwrap();
    assert_eq!(get(dir.path(), b'F', second).unwrap(), data);
    assert_eq!(get(dir.path(), b'T', third).unwrap(), large);
    records.flush().unwrap();
}

#[test]
fn paged_tree_depth_sharing_and_corruption() {
    use crate::{
        Profile,
        pages::{Builder, visit},
    };
    let dir = std::env::temp_dir().join(format!("dvn-pages-{}", unique()));
    std::fs::create_dir(&dir).unwrap();
    // Just over two full levels. The logical file is over 16 GiB.
    let build = |changed: bool| {
        let records = Records::new(&dir, crate::Limits::default());
        let mut builder = Builder::new(Profile::Fixed, Some(&records));
        for n in 0..65537 {
            let i = if changed && n == 222 {
                [9; 32]
            } else {
                [7; 32]
            };
            builder.push(i, BLOCK as u32).unwrap();
        }
        let file = builder.finish().unwrap();
        records.flush().unwrap();
        file
    };
    let first = build(false);
    let second = build(true);
    assert_ne!(first, second);
    let changes = crate::pages::changes(&dir, Profile::Fixed, first, second, 1 << 20).unwrap();
    assert_eq!(changes.old_size, 65537 * BLOCK as u64);
    assert_eq!(changes.regions.len(), 1);
    let region = &changes.regions[0];
    assert_eq!(region.start, 222 * BLOCK as u64);
    assert_eq!(region.old.chunks, vec![([7; 32], BLOCK as u32)]);
    assert_eq!(region.new.chunks, vec![([9; 32], BLOCK as u32)]);
    let mut leaves = std::collections::BTreeSet::new();
    let mut chunks = 0;
    let size = visit(
        &dir,
        Profile::Fixed,
        second,
        None,
        |p| {
            leaves.insert(p);
        },
        |i, n| {
            assert_eq!(i, if chunks == 222 { [9; 32] } else { [7; 32] });
            assert_eq!(n, BLOCK as u32);
            chunks += 1;
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(size, 65537 * BLOCK as u64);
    assert_eq!(chunks, 65537);
    assert_eq!(leaves.len(), 6);
    let leaf = leaves
        .into_iter()
        .find(|i| read_small(&dir.join(hex(i))).unwrap()[5] == b'L')
        .unwrap();
    std::fs::remove_file(dir.join(hex(&leaf))).unwrap();
    assert!(visit(&dir, Profile::Fixed, second, None, |_| {}, |_, _| Ok(())).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[ignore = "logical 1 TiB manifest with no payload allocation"]
fn traverses_one_tib_manifest_with_a_distinct_partial_tail() {
    use crate::{
        Profile,
        pages::{Builder, Cursor},
    };
    let dir = std::env::temp_dir().join(format!("dvn-tib-{}", unique()));
    std::fs::create_dir(&dir).unwrap();
    let records = Records::new(&dir, crate::Limits::default());
    let mut builder = Builder::new(Profile::Fixed, Some(&records));
    let count = (1u64 << 40) / BLOCK as u64;
    for _ in 0..count {
        builder.push([7; 32], BLOCK as u32).unwrap();
    }
    builder.push([8; 32], 17).unwrap();
    let file = builder.finish().unwrap();
    records.flush().unwrap();
    let mut cursor = Cursor::open(&dir, Profile::Fixed, file).unwrap();
    assert_eq!(cursor.size, (1u64 << 40) + 17);
    for _ in 0..count {
        assert_eq!(cursor.next(|_| {}).unwrap(), Some(([7; 32], BLOCK as u32)));
    }
    assert_eq!(cursor.next(|_| {}).unwrap(), Some(([8; 32], 17)));
    assert!(cursor.next(|_| {}).unwrap().is_none());
    std::fs::remove_dir_all(dir).unwrap();
}
// Outside the reported regions both files must hold the same chunks, and replaying the
// regions over the old list must give the new one.
#[test]
fn manifest_changes_replay_across_pages() {
    use crate::{
        Profile,
        pages::{Builder, changes, chunk_ids},
    };
    let dir = std::env::temp_dir().join(format!("dvn-changes-{}", unique()));
    std::fs::create_dir(&dir).unwrap();
    let mut seed = 77u64;
    let mut next = |bound: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 9) as usize % bound
    };
    let make = |n: usize, len: usize| (id(b'B', &n.to_le_bytes()), len as u32);
    let store = |list: &[(Id, u32)]| {
        let records = Records::new(&dir, crate::Limits::default());
        let mut builder = Builder::new(Profile::Gear, Some(&records));
        for &(key, len) in list {
            builder.push(key, len).unwrap()
        }
        let file = builder.finish().unwrap();
        records.flush().unwrap();
        file
    };
    let mut fresh = 1_000_000;
    for round in 0..24 {
        let count = [0, 1, 255, 256, 257, 2000, 66_000][round % 7];
        let old: Vec<_> = (0..count)
            .map(|n| make(n % 1700, 70_000 + n % 1700))
            .collect();
        let mut new = old.clone();
        for _ in 0..next(5) {
            fresh += 1;
            let at = next(new.len() + 1);
            match next(4) {
                0 => new.insert(at, make(fresh, 65_536 + next(9000))),
                1 if at < new.len() => drop(new.remove(at)),
                2 if at < new.len() => new[at] = make(fresh, new[at].1 as usize),
                _ => new.truncate(at.max(new.len().saturating_sub(300))),
            }
        }
        let (a, b) = (store(&old), store(&new));
        let found = changes(&dir, Profile::Gear, a, b, 1 << 20).unwrap();
        let mut replayed = Vec::new();
        let (mut n, mut offset, mut written) = (0, 0u64, 0u64);
        let keep = |n: &mut usize, until: Option<u64>, offset: &mut u64| {
            let mut kept = Vec::new();
            while *n < old.len() && until.is_none_or(|end| *offset < end) {
                kept.push(old[*n]);
                *offset += u64::from(old[*n].1);
                *n += 1;
            }
            kept
        };
        for region in &found.regions {
            for chunk in keep(&mut n, Some(region.start), &mut offset) {
                written += u64::from(chunk.1);
                replayed.push(chunk);
            }
            assert_eq!((offset, written), (region.start, region.start));
            assert_eq!(old[n..n + region.old.chunks.len()], region.old.chunks);
            n += region.old.chunks.len();
            offset += region.old.size;
            written += region.new.size;
            replayed.extend(&region.new.chunks);
        }
        replayed.extend(keep(&mut n, None, &mut offset));
        assert!(replayed == new, "round {round}");
        let mut ids: Vec<_> = old.iter().chain(&new).map(|c| c.0).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(
            chunk_ids(&dir, Profile::Gear, &[a, b], 1 << 20).unwrap(),
            ids
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
#[allow(clippy::single_range_in_vec_init)]
fn places_are_known_in_both_versions() {
    use crate::{
        map::{Chunks, Look, Map, Old, STRETCH},
        table::{Samples, Shape},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    // Numbers of 8 bytes. A range of numbers is a block of content.
    let bytes = |blocks: &[std::ops::Range<u64>]| -> Vec<u8> {
        let number = |n: u64| crate::rows::mix(&n.to_le_bytes()).to_le_bytes();
        blocks.iter().cloned().flatten().flat_map(number).collect()
    };
    let sample = |samples: &mut Samples, count, at: u64, bytes: &[u8]| {
        samples.take(count, at, bytes, &Shape::Plain, &Shape::Plain.split(bytes))
    };
    let old = bytes(&[0..2_000_000]);
    const LEN: usize = 300_000;
    let mut start = 0;
    let chunks = old.chunks(LEN).enumerate().map(|(n, c)| {
        let mut id = [0; 32];
        id[..8].copy_from_slice(&(n as u64).to_le_bytes());
        let old = Old {
            start,
            id,
            len: c.len() as u32,
        };
        start += c.len() as u64;
        old
    });
    let chunks = Chunks(chunks.collect());
    // The new version, and places in it with the number that was there.
    type Case<'a> = (&'a [std::ops::Range<u64>], &'a [(u64, u64)]);
    let cases: [Case<'_>; 5] = [
        (&[0..2_000_000], &[(5, 5), (1_000_000, 1_000_000)]),
        // Two blocks went, and what is between them follows neither end.
        (
            &[0..300_000, 500_000..1_200_000, 1_500_000..2_000_000],
            &[
                (200_000, 200_000),
                (600_000, 800_000),
                (1_300_000, 1_800_000),
            ],
        ),
        // New content at the start and in the middle.
        (
            &[
                5_000_000..5_400_000,
                0..900_000,
                6_000_000..6_300_000,
                900_000..2_000_000,
            ],
            &[(700_000, 300_000), (2_000_000, 1_300_000)],
        ),
        // Blocks changed places.
        (
            &[
                0..400_000,
                1_000_000..1_600_000,
                400_000..1_000_000,
                1_600_000..2_000_000,
            ],
            &[
                (100_000, 100_000),
                (700_000, 1_300_000),
                (1_300_000, 700_000),
            ],
        ),
        (&[7_000_000..9_000_000], &[]),
    ];
    for (blocks, places) in cases {
        let new = bytes(blocks);
        let map = |threads| {
            let looks = AtomicUsize::new(0);
            let map = Map::new(&Look {
                threads,
                old: &chunks,
                size: new.len() as u64,
                start: (0, 0),
                ratio: (1, 1),
                samples: &|starts, count| {
                    let mut samples = Samples::new();
                    for &at in starts {
                        let from = at as usize;
                        sample(
                            &mut samples,
                            count,
                            at,
                            &new[from..new.len().min(from + STRETCH)],
                        )
                    }
                    Ok(samples.ready())
                },
                find: &|samples, chunk| {
                    looks.fetch_add(1, Ordering::Relaxed);
                    let bytes = &old[chunk.start as usize..][..chunk.len as usize];
                    let split = Shape::Plain.split(bytes);
                    Ok(samples.find(chunk.start, bytes, &Shape::Plain, &split))
                },
            });
            let (looks, all) = (looks.into_inner(), chunks.0.len());
            assert!(looks < 4 * all, "{looks} for {all} chunks");
            map
        };
        let (one, many) = (map(1), map(8));
        assert_eq!(one.is_some(), !places.is_empty());
        for at in (0..new.len() as u64).step_by(99_999) {
            let span = |map: &Option<Map>| map.as_ref().and_then(|m| m.span(at, 1000));
            assert_eq!(span(&one), span(&many));
        }
        for &(at, was) in places {
            let (start, _) = one.as_ref().unwrap().span(at * 8, 0).unwrap();
            assert!(start.abs_diff(was as i64 * 8) < 1 << 16, "{at}: {start}");
        }
    }
}
struct Fragmented<'a> {
    bytes: &'a [u8],
    max: usize,
    reads: usize,
}

impl Read for Fragmented<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.reads += 1;
        if self.reads % 17 == 1 {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = out.len().min(self.bytes.len()).min(self.max);
        out[..n].copy_from_slice(&self.bytes[..n]);
        self.bytes = &self.bytes[n..];
        Ok(n)
    }
}

#[test]
fn fixed_boundaries_ignore_short_reads_and_interruptions() {
    let input: Vec<_> = (0..2 * BLOCK + 31).map(|n| (n % 251) as u8).collect();
    for length in [0, 1, BLOCK - 1, BLOCK, BLOCK + 1, input.len()] {
        let bytes = &input[..length];
        let expected = chunk_stream(bytes, |_, _| Ok(())).unwrap();
        for max in [7, 64, 4093, BLOCK + 1] {
            let mut seen = 0;
            let m = chunk_stream(
                Fragmented {
                    bytes,
                    max,
                    reads: 0,
                },
                |i, chunk| {
                    assert_eq!(chunk, &bytes[seen..seen + chunk.len()]);
                    assert_eq!(i, id(b'B', chunk));
                    seen += chunk.len();
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(seen, length);
            assert_eq!((m.size, m.chunks), (expected.size, expected.chunks.clone()));
        }
    }
}

#[test]
fn checked_in_format_vector() {
    // A record as FORMAT.md describes it, spelled out without the code under test.
    // The record is a tree without entries: a count of zero.
    let data = 0u64.to_le_bytes();
    let mut hashed = b"RDV\0\x01T".to_vec();
    hashed.extend(8u64.to_le_bytes());
    hashed.extend(data);
    let mut written = b"RDV\0\x01T\0\0".to_vec();
    written.extend(8u64.to_le_bytes());
    written.extend(data);
    written.extend(blake3::hash(&hashed).as_bytes());
    let framed = frame(b'T', &data).unwrap();
    assert_eq!(framed, written);
    assert_eq!(unframe(&framed, b'T', None).unwrap(), data);
    let text: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(text, include_str!("../../tests/fixtures/record.hex").trim());
    assert!(unframe(&framed, b'F', None).is_err());
    for n in 0..framed.len() {
        assert!(unframe(&framed[..n], b'T', None).is_err())
    }
    // Every byte counts: the name, the version, the kind, the flags, the length, the
    // payload and the ID.
    for byte in 0..framed.len() {
        let mut bad = framed.clone();
        bad[byte] ^= 255;
        assert!(unframe(&bad, b'T', None).is_err(), "{byte}")
    }
}

#[test]
fn reused_cuts_match_a_fresh_scan() {
    use crate::{gear::Gear, reuse};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    let first_cut = |bytes: &[u8], target| Gear::new(target).first_cut(bytes);
    const TARGET: usize = 1024;
    type Chunks = Vec<(Id, u32)>;
    let fresh = |bytes: &[u8]| -> Chunks {
        let mut list = Vec::new();
        crate::gear_boundaries(bytes, TARGET, |b| {
            list.push((id(b'B', b), b.len() as u32));
            Ok(())
        })
        .unwrap();
        list
    };
    let mut seed = 0x5eed_u64;
    let mut random = move |n: usize| -> usize {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    // Returns how many stretches were searched for cuts.
    let check_with = |old: &Chunks, bytes: &[u8], workers: usize, room: usize| -> u64 {
        let expected = fresh(bytes);
        let mut entries = old.iter().copied();
        let (mut advanced, mut found) = (Vec::new(), Chunks::new());
        let searched = AtomicU64::new(0);
        let mut seen = 0;
        let size = reuse::scan(
            |_, buf, at| {
                // No chunk is as long as a stretch with its lead-in.
                searched.fetch_add(u64::from(buf.len() > 4 * TARGET), Relaxed);
                let rest = &bytes[at as usize..];
                let n = rest.len().min(buf.len());
                buf[..n].copy_from_slice(&rest[..n]);
                Ok(n)
            },
            bytes.len() as u64,
            reuse::Cuts::Gear(TARGET),
            (workers, room),
            || Ok(entries.next()),
            |_| None,
            |len| {
                advanced.push(len as u32);
                Ok(None)
            },
            |key, _, _, b| {
                assert_eq!(key, id(b'B', b));
                Ok(b.len())
            },
            |key, len, b| {
                assert_eq!(b[..], bytes[seen..seen + len]);
                seen += len;
                found.push((key, len as u32));
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(size, bytes.len() as u64);
        assert_eq!(found, expected);
        assert_eq!(advanced, expected.iter().map(|c| c.1).collect::<Vec<_>>());
        searched.into_inner()
    };
    let check = |old: &Chunks, bytes: &[u8], workers: usize| -> u64 {
        // Memory limits change neither the chunks nor their order, even without any room.
        check_with(old, bytes, workers, 0);
        check_with(old, bytes, workers, 200_000);
        check_with(old, bytes, workers, 64 << 20)
    };
    let base: Vec<u8> = (0..300_000).map(|_| random(256) as u8).collect();
    // Runs of one byte never cut naturally, so they exercise forced maximum chunks.
    let mut runs = base.clone();
    runs[60_000..160_000].fill(7);
    for data in [&base, &runs] {
        let old = fresh(data);
        let cuts: Vec<usize> = old
            .iter()
            .scan(0, |at, c| {
                *at += c.1 as usize;
                Some(*at)
            })
            .collect();
        for (n, &cut) in cuts.iter().enumerate().take(20) {
            assert_eq!(first_cut(&data[cut..], TARGET), Some(old[n + 1].1 as usize));
        }
        for workers in [1, 2, 8] {
            assert_eq!(
                check(&old, data, workers),
                0,
                "an unchanged file needs no scan"
            );
            for extra in [1, 63, 5000] {
                let mut grown = data.clone();
                grown.extend((0..extra).map(|n| (n * 31) as u8));
                check(&old, &grown, workers);
                check(&old, &data[..data.len() - extra], workers);
            }
            for end in [0, 1, 255, 256, 257, 4096, 4097, cuts[5], cuts[5] + 1] {
                check(&old, &data[..end], workers);
            }
            check(&Vec::new(), data, workers);
            check(&fresh(&vec![9; 40_000]), data, workers);
            check(&fresh(&data[1..]), data, workers);
            for round in 0..150 {
                let mut new = data.clone();
                for _ in 0..1 + random(4) {
                    // Half of the edits land within a few bytes of a cut.
                    let at = if random(2) == 0 {
                        (cuts[random(cuts.len())] + random(9)).saturating_sub(4)
                    } else {
                        random(new.len())
                    }
                    .min(new.len());
                    let n = random(if round % 3 == 0 { 20_000 } else { 12 });
                    let patch: Vec<u8> = (0..n).map(|_| random(256) as u8).collect();
                    let end = (at + n).min(new.len());
                    match random(4) {
                        0 => drop(new.splice(at..at, patch)),
                        1 => drop(new.drain(at..end)),
                        2 => new.truncate(at.max(1000)),
                        _ => new[at..end].copy_from_slice(&patch[..end - at]),
                    }
                }
                check(&old, &new, workers);
            }
        }
        // One insertion near the start must not force scanning the rest of the file.
        let mut shifted = data.clone();
        shifted.insert(100, 1);
        let scanned = check(&old, &shifted, 4);
        assert!(scanned < 10, "{scanned} searches for {} chunks", old.len());
    }
}
