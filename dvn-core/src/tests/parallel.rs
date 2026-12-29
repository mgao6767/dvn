use super::*;

#[cfg(feature = "cuda")]
#[test]
fn cuda_commits_match_the_cpu_and_survive_device_failure() {
    use crate::{Device, Profile, Repo};
    if let Err(e) = dvn_cuda::Hasher::open(1, 1 << 20, 1) {
        return eprintln!("skipped without a usable device: {e}");
    }
    // Every profile commits the same versions: new, edited, shifted, cut short and grown.
    let mut state = 99u64;
    let mut base = vec![0u8; 40 << 20];
    for word in base.as_chunks_mut::<8>().0 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *word = state.to_le_bytes();
    }
    base[10 << 20..13 << 20].fill(0);
    let mut versions = vec![base];
    let mut edited = versions[0].clone();
    for at in (0..edited.len()).step_by(3 << 20) {
        edited[at] ^= 1;
    }
    versions.push(edited.clone());
    edited.splice(5_000_000..5_000_000, [1, 2, 3]);
    versions.push(edited.clone());
    edited.truncate(33_333_333);
    versions.push(edited.clone());
    edited.extend_from_slice(&versions[0][..1_000_000]);
    versions.push(edited);
    let device = |required| Device::Cuda {
        required,
        batch_mib: 8,
    };
    // Fail on submission number N of a commit, or never.
    let plans = [
        (Device::Cpu, None),
        (device(true), None),
        (device(false), Some("1")),
        (device(false), Some("3")),
    ];
    for profile in [Profile::Fixed, Profile::Gear] {
        let mut expected: Option<Vec<Tree>> = None;
        for (device, fail) in plans {
            let dir = std::env::temp_dir().join(format!("dvn-cuda-{}", unique()));
            std::fs::create_dir(&dir).unwrap();
            Repo::init_with_profile(&dir, profile).unwrap();
            let mut trees = Vec::new();
            for version in &versions {
                std::fs::write(dir.join("data"), version).unwrap();
                let mut repo = Repo::open(&dir, true).unwrap();
                if trees.is_empty() {
                    repo.track(&["data".into()], true).unwrap();
                }
                repo.set_device(device);
                if let Some(n) = fail {
                    // SAFETY: only this test reads or writes this variable.
                    unsafe { std::env::set_var("DVN_TEST_GPU", n) };
                }
                repo.commit_with_limits("version", 4, 256).unwrap();
                if fail == Some("1") {
                    repo.set_device(Device::Cuda {
                        required: true,
                        batch_mib: 8,
                    });
                    if cfg!(feature = "fault-injection") {
                        let error = repo.commit_with_limits("version", 4, 256).unwrap_err();
                        assert!(error.message.contains("injected"), "{error}");
                    }
                }
                // SAFETY: as above.
                unsafe { std::env::remove_var("DVN_TEST_GPU") };
                trees.push(repo.tree(repo.state.tip).unwrap());
            }
            let repo = Repo::open(&dir, false).unwrap();
            repo.verify().unwrap();
            for (n, version) in versions.iter().rev().enumerate() {
                let mut out = Vec::new();
                repo.write_revision_file(&format!("HEAD~{n}"), "data", &mut out)
                    .unwrap();
                assert!(out == *version, "version {n} back differs");
            }
            assert_eq!(*expected.get_or_insert(trees.clone()), trees);
            drop(repo);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}

#[test]
fn parallel_packs_hold_every_chunk_once() {
    use crate::{
        Profile,
        pack::{Lanes, Store, Writer},
    };
    let root = std::env::temp_dir().join(format!("dvn-lanes-{}", unique()));
    let (dir, tmp) = (root.join("packs"), root.join("tmp"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::create_dir(&tmp).unwrap();
    // The entry limit of 65,536 also closes packs in the middle of the run.
    let chunk = |n: u32| n.to_le_bytes().repeat(1 + n as usize % 5);
    let count = 150_000u32;
    let mut packs = Vec::new();
    // Two lanes fill two packs, and the rest is enough to open two more.
    for (most, expected) in [(1, 3), (2, 4), (3, 3)] {
        let mut store = Store::load(&dir, &[], Profile::Fixed, true).unwrap();
        let lanes = Lanes {
            most,
            after: 5000,
            stripe: 700,
            scattered: most > 1,
            parts: 6,
        };
        let mut writer = Writer::new(&dir, &tmp, &mut store, (4, 64 << 20), lanes);
        let mut repeated = 0;
        for n in 0..count {
            writer
                .add(id(b'B', &chunk(n)), chunk(n).into(), Default::default())
                .unwrap();
            // Repeat chunks from packs that are open and from packs that are complete.
            if n % 100 == 99 {
                let old = chunk(n / 7);
                repeated += old.len() as u64;
                writer
                    .add(id(b'B', &old), old.into(), Default::default())
                    .unwrap();
            }
        }
        writer.seal().unwrap();
        assert_eq!(writer.reused_pending, repeated);
        packs = writer.packs.clone();
        assert_eq!(packs.len(), expected, "{most} lanes");
        drop(writer);
        assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);
        store.verify_physical().unwrap();
    }
    let store = Store::load(&dir, &packs, Profile::Fixed, true).unwrap();
    for n in 0..count {
        let bytes = chunk(n);
        assert_eq!(
            store.read(id(b'B', &bytes), bytes.len() as u32).unwrap()[..],
            bytes
        );
    }
    // Abandoned packs leave no temporary files.
    let mut fresh = Store::load(&dir, &[], Profile::Fixed, true).unwrap();
    let lanes = Lanes {
        most: 2,
        after: 0,
        stripe: 0,
        scattered: true,
        parts: 2,
    };
    let mut writer = Writer::new(&dir, &tmp, &mut fresh, (4, 64 << 20), lanes);
    for n in 0..10 {
        writer
            .add(id(b'B', &chunk(n)), chunk(n).into(), Default::default())
            .unwrap();
    }
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 2);
    drop(writer);
    assert_eq!(std::fs::read_dir(&tmp).unwrap().count(), 0);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn drive_query_answers_for_real_and_missing_paths() {
    // The answer depends on the machine. This checks that asking is safe.
    println!("{}", crate::space::seeks_freely(&std::env::temp_dir()));
    assert!(!crate::space::seeks_freely(std::path::Path::new(
        "Q:/no/such/dir"
    )));
    // A Mac with a processor of Apple keeps its temporary files on the SSD that is built in.
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    assert!(crate::space::seeks_freely(&std::env::temp_dir()));
}

/// Single-core speed of each hot step. Run in release mode with `--ignored --nocapture`.
#[test]
#[ignore = "prints timings"]
fn kernel_speeds() {
    use crate::{codec, compare, format, gear::Gear};
    let mut data = vec![0u8; 1 << 24];
    blake3::Hasher::new().finalize_xof().fill(&mut data);
    let zeros = vec![0u8; 1 << 24];
    let mut sparse = data.clone();
    sparse.iter_mut().step_by(1 << 18).for_each(|b| *b ^= 1);
    let dense: Vec<u8> = data.iter().map(|b| b ^ 0x5a).collect();
    let time = |name: &str, f: &mut dyn FnMut() -> usize| {
        let mut best = f64::MAX;
        for _ in 0..12 {
            let clock = std::time::Instant::now();
            std::hint::black_box(f());
            best = best.min(clock.elapsed().as_secs_f64());
        }
        println!(
            "{name:<24}{:8.1} GiB/s",
            (1 << 24) as f64 / best / (1u64 << 30) as f64
        );
    };
    let each = |data: &[u8], f: &dyn Fn(&[u8]) -> usize| data.chunks(1 << 18).map(f).sum::<usize>();
    time("hash", &mut || {
        each(&data, &|c| usize::from(format::id(b'B', c)[0]))
    });
    time("gear cuts", &mut || {
        let (mut at, mut n) = (0, 0);
        let gear = Gear::new(1 << 18);
        while let Some(cut) = gear.first_cut(&data[at..]) {
            at += cut;
            n += 1;
        }
        n
    });
    for (name, other) in [
        ("compare, sparse edits", &sparse),
        ("compare, all changed", &dense),
    ] {
        time(name, &mut || {
            let mut n = 0;
            compare::AUTO.runs(&data, other, |r| {
                n += r.len();
                true
            });
            n
        });
    }
    let encode = |c: &[u8]| codec::independent(c).map_or(0, |v| v.len());
    time("encode, zeros", &mut || each(&zeros, &encode));
}

#[test]
fn reading_ahead_changes_no_traversal() {
    use crate::{
        Profile,
        pages::{Builder, ahead, visit},
    };
    let dir = &std::env::temp_dir().join(format!("dvn-ahead-{}", unique()));
    std::fs::create_dir(dir).unwrap();
    let records = Records::new(dir, crate::Limits::default());
    // One page, two levels and three levels of pages, and an empty file.
    let files: Vec<Id> = [0u32, 1, 3, 300, 70_000]
        .into_iter()
        .map(|count| {
            let mut builder = Builder::new(Profile::Fixed, Some(&records));
            for n in 0..count {
                let key = id(b'B', &(count + n).to_le_bytes());
                builder.push(key, 256 << 10).unwrap();
            }
            builder.finish().unwrap()
        })
        .collect();
    records.flush().unwrap();
    let walk = |file, loaded: Option<&_>| {
        let (mut pages, mut chunks) = (Vec::new(), Vec::new());
        let size = visit(
            dir,
            Profile::Fixed,
            file,
            loaded,
            |p| pages.push(p),
            |i, n| {
                chunks.push((i, n));
                Ok(())
            },
        )?;
        Ok::<_, crate::Error>((size, pages, chunks))
    };
    let loaded = ahead(dir, Profile::Fixed, &files, 64 << 20);
    for &file in &files {
        assert!(loaded.contains_key(&(b'F', file)));
        let plain = walk(file, None).unwrap();
        assert_eq!(walk(file, Some(&loaded)).unwrap(), plain);
        assert!(
            plain
                .1
                .iter()
                .all(|p| { loaded.contains_key(&(b'L', *p)) || loaded.contains_key(&(b'N', *p)) })
        );
    }
    // A damaged page is left out, so the traversal still reports it.
    let page = walk(files[2], None).unwrap().1[0];
    std::fs::write(dir.join(hex(&page)), b"damaged").unwrap();
    let loaded = ahead(dir, Profile::Fixed, &files, 64 << 20);
    assert!(walk(files[2], Some(&loaded)).is_err());
    assert!(walk(files[1], Some(&loaded)).is_ok());
    std::fs::remove_dir_all(dir).unwrap();
}
