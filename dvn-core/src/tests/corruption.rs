use super::*;

// Every parser sees damaged payloads behind a valid checksum, which is the only way
// damage can reach it. It must return an error or a value: no panic, no huge allocation.
#[test]
fn mutated_records_never_panic() {
    use crate::{Profile, Repo, codec, pack::Store, pages};
    let dir = std::env::temp_dir().join(format!("dvn-fuzz-{}", unique()));
    std::fs::create_dir(&dir).unwrap();
    Repo::init_with_profile(&dir, Profile::Fixed).unwrap();
    let mut repo = Repo::open(&dir, true).unwrap();
    let mut data = vec![0; 300 * BLOCK];
    for (n, block) in data.chunks_mut(BLOCK).enumerate() {
        block[..8].copy_from_slice(&(n as u64).to_le_bytes())
    }
    std::fs::write(dir.join("data"), &data).unwrap();
    std::fs::write(dir.join("other"), b"small").unwrap();
    repo.track(&["data".into(), "other".into()], true).unwrap();
    repo.commit("fuzz").unwrap();

    let mut seed = 0x9e37u64;
    let mut next = move |bound: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as usize % bound.max(1)
    };
    let mut mutate = move |bytes: &[u8]| {
        let mut out = bytes.to_vec();
        for _ in 0..1 + next(3) {
            let at = next(out.len());
            match next(6) {
                0 => out.truncate(at),
                1 => out.push(next(256) as u8),
                2 if at + 8 <= out.len() => out[at..at + 8].fill(255),
                3 if at + 8 <= out.len() => out[at..at + 8].fill(0),
                _ if !out.is_empty() => out[at] ^= 1 << next(8),
                _ => {}
            }
        }
        out
    };
    let store_raw = |sub: &str, kind: u8, payload: &[u8]| {
        let key = id(kind, payload);
        let path = repo.db.join(sub).join(hex(&key));
        std::fs::write(path, frame(kind, payload).unwrap()).unwrap();
        key
    };
    let manifests = repo.db.join("manifests");
    let mut kinds = std::collections::BTreeSet::new();
    let mut records = Vec::new();
    for item in std::fs::read_dir(&manifests).unwrap() {
        let raw = read_small(&item.unwrap().path()).unwrap();
        kinds.insert(raw[5]);
        records.push((raw[5], unframe(&raw, raw[5], None).unwrap().to_vec()));
    }
    assert_eq!(kinds.into_iter().collect::<Vec<_>>(), b"FLNT");
    let state = repo.state.encode().unwrap();
    let commit = get(&repo.db.join("commits"), b'C', repo.state.tip.unwrap()).unwrap();
    let pack = repo.state.packs[0];
    let index_path = |key: &Id| repo.db.join("packs").join(format!("{}.idx", hex(key)));
    let index = read_small(&index_path(&pack)).unwrap();
    let index = unframe(&index, b'K', None).unwrap().to_vec();
    let patch = [&[2u8, 1][..], &[7; 32], &[2, 3, 1, 42, 0, 2, 1, 2]].concat();
    let compressed = codec::independent(&vec![5; 4096]).unwrap();
    let mut packer = codec::Packer::default();
    let dense = packer
        .dense(&[[7; 32]], &data[..4096], &data[4096..5120])
        .unwrap();
    // A chunk of text and one of rows, each on a base of its own shape.
    use crate::table::{Shape, fixed, text};
    let lines: String = (0..200u32)
        .map(|n| format!("{n},{},\"a,b\",{}\n", n * 7919 % 1000, n % 9))
        .collect();
    let rows = |row, at| {
        Shape::Fixed(fixed::Fixed {
            page: 0,
            lead: 0,
            rows: 0,
            row,
            at,
            runs: [fixed::Run {
                width: row / 4,
                count: 4,
            }]
            .into(),
        })
    };
    let shape = Shape::Text(text::detect(lines.as_bytes()).unwrap());
    let tables: Vec<_> = [
        (lines.as_bytes(), shape.clone(), shape),
        (&data[..4000], rows(32, 5), rows(32, 9)),
        (&data[..4000], rows(32, 5), rows(40, 9)),
    ]
    .into_iter()
    .map(|(raw, shape, base)| {
        let split = shape.split(raw);
        assert!(codec::rejoins(raw, &shape, &split));
        let record = packer
            .table(
                &shape,
                &split,
                &[([7; 32], base.clone())],
                &base.split(raw).bytes,
            )
            .unwrap();
        let read = |record: &[u8]| {
            codec::decode_alone(record, raw.len() as u32, 2, |_, _| {
                Ok((raw.to_vec().into(), 0))
            })
        };
        assert_eq!(read(&record).unwrap().0[..], *raw);
        assert_eq!(codec::shape(&record), Some(shape));
        (raw.to_vec(), record)
    })
    .collect();
    let mut rejected = 0;
    for round in 0..250 {
        for (raw, record) in &tables {
            let changed = mutate(record);
            let _ = codec::form(&changed);
            let _ = codec::shape(&changed);
            let read = codec::decode_alone(&changed, raw.len() as u32, 2, |_, _| {
                Ok((raw.clone().into(), 0))
            });
            assert!(read.is_err() || read.is_ok_and(|(back, _)| back.len() == raw.len()));
        }
        rejected += usize::from(State::decode(&mutate(&state)).is_err());
        let _ = codec::decode_alone(&mutate(&patch), 16, 2, |_, _| Ok((vec![0; 16].into(), 0)));
        let _ = codec::decode_alone(&mutate(&compressed), 4096, 2, |_, _| {
            Err(crate::bad("no base"))
        });
        let _ = codec::decode_alone(&mutate(&dense), 1024, 2, |_, _| {
            Ok((data[..4096].to_vec().into(), 0))
        });
        for record in [&patch, &dense[..]] {
            let _ = codec::form(&mutate(record));
        }
        let _ = Profile::from_header(&mutate(
            &Profile::Gear.header(true, crate::pages::Level::Notes),
        ));
        let _ = Profile::from_header(&mutate(
            &Profile::Fixed.header(false, crate::pages::Level::Plain),
        ));
        let key = store_raw("commits", b'C', &mutate(&commit));
        let _ = Commit::load(&repo.db.join("commits"), key);
        let (kind, payload) = &records[round % records.len()];
        let key = store_raw("manifests", *kind, &mutate(payload));
        match kind {
            b'T' => {
                let _ = load_tree(&manifests, key);
            }
            b'F' => {
                let _ = pages::visit(&manifests, Profile::Fixed, key, None, |_| {}, |_, _| Ok(()));
                let _ = pages::changes(&manifests, Profile::Fixed, key, id(b'F', payload), 1 << 20);
            }
            _ => {
                // Wrap the damaged page in an otherwise plausible root.
                let count = if *kind == b'L' { 256u64 } else { 300 };
                let mut root = 1u32.to_le_bytes().to_vec();
                root.extend((count * BLOCK as u64).to_le_bytes());
                root.extend(count.to_le_bytes());
                root.extend(key);
                let root = store_raw("manifests", b'F', &root);
                let _ = pages::visit(
                    &manifests,
                    Profile::Fixed,
                    root,
                    None,
                    |_| {},
                    |_, _| Ok(()),
                );
            }
        }
        let damaged = mutate(&index);
        let key = id(b'K', &damaged);
        std::fs::write(index_path(&key), frame(b'K', &damaged).unwrap()).unwrap();
        std::fs::copy(
            repo.db.join("packs").join(format!("{}.pack", hex(&pack))),
            repo.db.join("packs").join(format!("{}.pack", hex(&key))),
        )
        .unwrap();
        if key != pack {
            let packs = repo.db.join("packs");
            rejected += usize::from(Store::load(&packs, &[key], Profile::Fixed, true).is_err());
            std::fs::remove_file(packs.join(format!("{}.pack", hex(&key)))).unwrap();
        }
    }
    assert!(rejected > 250, "{rejected}");
    repo.verify().unwrap();
    drop(repo);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn an_unchanged_empty_file_still_needs_a_sound_manifest() {
    use crate::{AddOptions, ErrorKind, Limits, Profile, Repo};
    use std::{fs, ops::ControlFlow};

    for (profile, compact) in [
        (Profile::Fixed, false),
        (Profile::Fixed, true),
        (Profile::Gear, false),
        (Profile::Gear, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        Repo::init_with_storage(root, profile, compact).unwrap();
        let mut repo = Repo::open(root, true).unwrap();
        let names = ["a".into(), "b".into()];
        fs::write(root.join("a"), b"").unwrap();
        fs::write(root.join("b"), b"old").unwrap();
        repo.track(&names, true).unwrap();
        repo.commit("first").unwrap();

        // No historical chunk is reused. Only a's file record and empty leaf are.
        fs::write(root.join("b"), b"new").unwrap();
        let empty = repo.tree(repo.state.tip).unwrap()["a"];
        let head = repo.db.join("HEAD");
        let before = fs::read(&head).unwrap();
        for key in [empty, id(b'L', &0u64.to_le_bytes())] {
            let path = repo.db.join("manifests").join(hex(&key));
            let good = fs::read(&path).unwrap();
            fs::write(&path, b"damaged").unwrap();
            for threads in [1, 2] {
                repo.set_limits(Limits {
                    threads,
                    memory_mib: 256,
                    ..Limits::default()
                })
                .unwrap();
                let add = repo.add(root, &names, AddOptions::default(), |_| {
                    ControlFlow::Continue(())
                });
                assert_eq!(add.unwrap_err().kind(), ErrorKind::Integrity);
                assert_eq!(
                    repo.commit("second").unwrap_err().kind(),
                    ErrorKind::Integrity
                );
                assert_eq!(fs::read(&head).unwrap(), before);
                assert!(repo.state.staged.is_empty());
            }
            fs::write(&path, good).unwrap();
        }
        assert!(repo.commit("second").unwrap().new);
        repo.verify().unwrap();
    }
}

// Payload damage below the checksums: verify or decoding must notice every flipped bit.
#[test]
fn any_flipped_pack_byte_fails_verification() {
    use crate::Repo;
    let dir = std::env::temp_dir().join(format!("dvn-flip-{}", unique()));
    std::fs::create_dir(&dir).unwrap();
    Repo::init(&dir).unwrap();
    let mut repo = Repo::open(&dir, true).unwrap();
    std::fs::write(dir.join("data"), b"thirty-two bytes of file content").unwrap();
    repo.track(&["data".into()], true).unwrap();
    repo.commit("one").unwrap();
    repo.verify().unwrap();
    let path = |ext: &str| {
        let name = hex(&repo.state.packs[0]);
        repo.db.join("packs").join(format!("{name}.{ext}"))
    };
    for ext in ["pack", "idx"] {
        let good = std::fs::read(path(ext)).unwrap();
        for n in 0..good.len() {
            let mut damaged = good.clone();
            damaged[n] ^= 1 << (n % 8);
            std::fs::write(path(ext), damaged).unwrap();
            assert_eq!(repo.verify().unwrap_err().code, 4, "{ext} byte {n}");
        }
        std::fs::write(path(ext), good).unwrap();
    }
    repo.verify().unwrap();
    drop(repo);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn exclusive_rename_never_replaces() {
    let dir = std::env::temp_dir().join(format!("dvn-rename-{}", unique()));
    std::fs::create_dir(&dir).unwrap();
    let (a, b, c) = (dir.join("a"), dir.join("b"), dir.join("c"));
    std::fs::write(&a, b"new").unwrap();
    std::fs::write(&b, b"keep").unwrap();
    let error = install_file(&a, &b, false).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&b).unwrap(), b"keep");
    install_file(&a, &c, false).unwrap();
    install_file(&c, &b, true).unwrap();
    assert_eq!(std::fs::read(&b).unwrap(), b"new");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn malformed_state_lengths_and_flags() {
    let empty = State::default().encode().unwrap();
    for n in 0..empty.len() {
        assert!(State::decode(&empty[..n]).is_err());
    }
    for byte in [8, 9, 16, 17] {
        let mut bad = empty.clone();
        bad[byte] = 255;
        assert!(State::decode(&bad).is_err());
    }
}
