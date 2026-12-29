use super::align::myers;
use super::*;

#[test]
fn a_summary_reads_each_changed_working_file_once() {
    let dir = tempfile::tempdir().unwrap();
    for profile in [crate::Profile::Gear, crate::Profile::Fixed] {
        let root = dir.path().join(format!("{profile:?}"));
        std::fs::create_dir(&root).unwrap();
        Repo::init_with_profile(&root, profile).unwrap();
        let mut repo = Repo::open(&root, true).unwrap();
        let names: Vec<_> = (0..12).map(|n| format!("{n}.csv")).collect();
        for p in &names {
            std::fs::write(root.join(p), b"id,x\n1,2\n").unwrap();
        }
        repo.track(&names, true).unwrap();
        repo.commit("base").unwrap();
        let changed = b"id,x\n1,3\n";
        for p in &names {
            std::fs::write(root.join(p), changed).unwrap();
        }
        let opts = DiffOptions {
            stat: true,
            ..Default::default()
        };
        let watch = crate::Watch::new();
        let outcome = watch
            .run(|| repo.diff(&[], &[], &opts, std::io::sink()))
            .unwrap();
        assert_eq!(outcome.different, names.len() as u64);
        assert_eq!(watch.bytes(), (names.len() * changed.len()) as u64);
    }
}

#[test]
fn stopping_at_the_first_file_leaves_the_next_unread() {
    let dir = tempfile::tempdir().unwrap();
    Repo::init(dir.path()).unwrap();
    let mut repo = Repo::open(dir.path(), true).unwrap();
    let paths = ["a.csv".to_string(), "b.csv".to_string()];
    for p in &paths {
        std::fs::write(dir.path().join(p), b"id,x\n1,2\n").unwrap();
    }
    repo.track(&paths, true).unwrap();
    repo.commit("base").unwrap();
    std::fs::write(dir.path().join("a.csv"), b"id,x\n1,3\n").unwrap();
    std::fs::write(dir.path().join("b.csv"), vec![1; 100_000]).unwrap();
    let stopped = |selected: &[String]| {
        let watch = crate::Watch::new();
        let result = watch.run(|| {
            repo.diff_items(&[], selected, &DiffOptions::default(), |item| {
                assert!(matches!(item, DiffItem::File(f) if f.path == "a.csv"));
                ControlFlow::Break(())
            })
        });
        assert_eq!(result.unwrap_err().kind(), crate::ErrorKind::Cancelled);
        watch.bytes()
    };
    assert_eq!(stopped(&[]), stopped(&paths[..1]));
}

#[test]
fn bounded_myers_replays_generated_repeated_chunks() {
    let mut x = 541u32;
    let mut next = || {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        x >> 24
    };
    for _ in 0..1500 {
        let mut fixture = || {
            let chunks: Vec<_> = (0..next() % 24)
                .map(|_| ([((next() % 4) as u8); 32], 1))
                .collect();
            Manifest {
                size: chunks.len() as u64,
                chunks,
            }
        };
        let a = fixture();
        let b = fixture();
        let (n, m) = (a.chunks.len(), b.chunks.len());
        let edits = myers(&a.chunks, &b.chunks, 0..n, 0..m, 1_000_000).unwrap();
        let (mut i, mut j, mut reused) = (0, 0, 0);
        for (x, y) in edits {
            assert_eq!(a.chunks[i..x.start], b.chunks[j..y.start]);
            reused += x.start - i;
            i = x.end;
            j = y.end;
        }
        assert_eq!(a.chunks[i..], b.chunks[j..]);
        reused += n - i;
        let mut row = vec![0; m + 1];
        for item in &a.chunks {
            let prev = row.clone();
            for k in 1..=m {
                row[k] = if *item == b.chunks[k - 1] {
                    prev[k - 1] + 1
                } else {
                    row[k - 1].max(prev[k])
                }
            }
        }
        assert_eq!(reused, row[m]);
    }
}

#[test]
fn joined_parts_equal_one_pass() {
    // Spans of 1–3 bytes with gaps of 0–2 bytes, cut into parts at every width.
    let mut spans = Vec::new();
    let mut at = 0;
    for n in 0..60u64 {
        let len = 1 + n * 7 % 3;
        spans.push((at..at + len, at + 5..at + 5 + len));
        at += len + n * 5 % 3;
    }
    for limit in [0, 1, 2, 5, 30, usize::MAX] {
        let mut whole = Edits::default();
        spans.iter().for_each(|s| whole.push(s.clone(), limit));
        for width in 1..20 {
            let mut joined = Edits::default();
            for group in spans.chunks(width) {
                let mut part = Edits::default();
                let kept = limit.saturating_add(1);
                group.iter().for_each(|s| part.push(s.clone(), kept));
                joined.join(part, limit);
            }
            assert_eq!(joined.spans, whole.spans, "limit {limit}, width {width}");
            assert_eq!((joined.old, joined.new), (whole.old, whole.new));
            assert_eq!(joined.truncated, whole.truncated);
        }
    }
}
