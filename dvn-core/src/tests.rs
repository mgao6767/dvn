mod corruption;
mod intent;
mod parallel;
mod state;
mod storage;

use super::{format::*, model::*, scan::chunk_stream};
use std::io::{self, Read};

#[test]
fn commit_and_verification_read_each_reused_chunk_once() {
    use crate::{Drive, Limits, Profile, Repo, Watch};
    let dir = tempfile::tempdir().unwrap();
    Repo::init_with_storage(dir.path(), Profile::Fixed, false).unwrap();
    let mut repo = Repo::open(dir.path(), true).unwrap();
    // Seal the new pack on another thread, still under the same watch.
    let mut limits = Limits::with_threads(2);
    limits.drive = Drive::Ssd;
    repo.set_limits(limits).unwrap();
    let path = dir.path().join("data");
    let mut data = vec![1; 12 * BLOCK];
    std::fs::write(&path, &data).unwrap();
    std::fs::write(dir.path().join("part"), &data[..BLOCK]).unwrap();
    repo.track(&["data".into(), "part".into()], true).unwrap();
    repo.commit("first").unwrap();
    data[0] = 2;
    std::fs::write(&path, &data).unwrap();
    let watch = Watch::new();
    watch.run(|| repo.commit("second")).unwrap();
    // Both scans, the new chunk read back at sealing, and one old chunk
    // used eleven times in data and once in part.
    let scanned = data.len() + BLOCK;
    assert_eq!(watch.bytes(), (scanned + 2 * BLOCK) as u64);
    // Checking the two versions and the staged files should still read
    // each of the two distinct chunks once, even with work in flight.
    let watch = Watch::new();
    let verified = watch.run(|| repo.verify()).unwrap();
    assert_eq!(verified.chunks, 2);
    assert_eq!(watch.bytes(), (2 * BLOCK) as u64);
}

#[test]
fn a_sparse_csv_diff_reads_only_near_the_change() {
    use crate::{DiffOptions, Profile, Repo, Watch};
    let dir = tempfile::tempdir().unwrap();
    Repo::init_with_profile(dir.path(), Profile::Fixed).unwrap();
    let mut repo = Repo::open(dir.path(), true).unwrap();
    let path = dir.path().join("loans.csv");
    let row = "1234,4.89,\"checked, OK\"\n";
    let mut data = String::from("loan,rate,note\n");
    data.push_str(&row.repeat(64_000));
    let at = data.len() + 5;
    data.push_str(&row.repeat(200_000));
    std::fs::write(&path, &data).unwrap();
    repo.track(&["loans.csv".into()], true).unwrap();
    repo.commit("first").unwrap();
    data.replace_range(at..at + 4, "4.98");
    std::fs::write(&path, &data).unwrap();
    repo.commit("correction").unwrap();
    // A summary needs neither line numbers nor portable IDs for the two files.
    let opts = DiffOptions {
        limit: Some(0),
        ..Default::default()
    };
    let watch = Watch::new();
    let mut out = Vec::new();
    watch
        .run(|| repo.diff(&["HEAD~1".into(), "HEAD".into()], &[], &opts, &mut out))
        .unwrap();
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("0 added, 0 removed, 1 changed"), "{out}");
    assert!(watch.bytes() < 4 << 20, "{} bytes read", watch.bytes());
}

#[test]
fn gc_keeps_no_chunk_that_no_file_is_made_of() {
    use crate::{Profile, Repo};
    use std::fs;
    let dir = std::env::temp_dir().join(format!("dvn-gc-{}", unique()));
    fs::create_dir(&dir).unwrap();
    Repo::init_with_profile(&dir, Profile::Fixed).unwrap();
    let mut repo = Repo::open(&dir, true).unwrap();
    let mut a = vec![0; BLOCK];
    let mut b = vec![0; BLOCK];
    blake3::Hasher::new()
        .update(b"base")
        .finalize_xof()
        .fill(&mut a);
    blake3::Hasher::new()
        .update(b"orphan")
        .finalize_xof()
        .fill(&mut b);
    fs::write(dir.join("a"), &a).unwrap();
    fs::write(dir.join("b"), &b).unwrap();
    repo.track(&["a".into(), "b".into()], true).unwrap();
    repo.commit("initial").unwrap();
    repo.track(&["b".into()], false).unwrap();
    let first = id(b'B', &a);
    a[1024] ^= 1;
    fs::write(dir.join("a"), &a).unwrap();
    repo.commit("delta").unwrap();
    // Build a valid, independent history root referencing the existing delta.
    // The base is now reachable only through that delta; b is wholly unreachable. This is
    // a history from which the first version was forgotten: the chunk that was stored as
    // a difference from it has to stand alone, or the forgotten bytes would stay.
    let mut tip = repo.commit_obj(repo.state.tip.unwrap()).unwrap();
    tip.parent = None;
    let mut state = repo.state.clone();
    state.set_tip(Some(tip.save(&repo.db.join("commits")).unwrap()));
    let key = repo.stage_state(&mut state).unwrap();
    repo.switch(key, state).unwrap();
    // The reflog would keep what was before.
    repo.reflog_expire(crate::Expire::Now).unwrap();
    repo.gc(false).unwrap();
    assert_eq!(repo.state.packs.len(), 1);
    assert!(!repo.store().unwrap().contains(&id(b'B', &b)).unwrap());
    assert!(!repo.store().unwrap().contains(&first).unwrap());
    let mut recovered = Vec::new();
    repo.write_revision_file("HEAD", "a", &mut recovered)
        .unwrap();
    assert_eq!(recovered, a);
    assert_eq!(repo.verify().unwrap().chunks, 1);
    assert_eq!(repo.gc(true).unwrap().packed_bytes, 0);
    drop(repo);
    fs::remove_dir_all(dir).unwrap()
}

#[test]
fn an_add_interrupted_by_its_caller_leaves_the_index_alone() {
    use crate::{AddOptions, Repo};
    use std::{
        fs,
        ops::ControlFlow,
        panic::{AssertUnwindSafe, catch_unwind},
    };

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    Repo::init(root).unwrap();
    let mut repo = Repo::open(root, true).unwrap();
    fs::write(root.join("a"), b"staged").unwrap();
    repo.add(root, &["a".into()], AddOptions::default(), |_| {
        ControlFlow::Continue(())
    })
    .unwrap();
    fs::write(root.join("b"), b"new").unwrap();
    let before = repo.state.encode().unwrap();
    let mut called = false;
    let result = catch_unwind(AssertUnwindSafe(|| {
        repo.add(root, &["b".into()], AddOptions::default(), |_| {
            called = true;
            panic!("the caller stopped")
        })
    }));
    assert!(called && result.is_err());
    assert_eq!(repo.state.encode().unwrap(), before);
    repo.commit_staged("only a").unwrap();
    assert_eq!(repo.index().unwrap().keys().collect::<Vec<_>>(), ["a"]);
}

#[test]
fn cancelled_commit_can_be_retried_with_different_worker_count() {
    use crate::Repo;
    use std::{fs, ops::ControlFlow};
    let dir = std::env::temp_dir().join(format!("dvn-cancel-{}", unique()));
    fs::create_dir(&dir).unwrap();
    Repo::init(&dir).unwrap();
    let mut repo = Repo::open(&dir, true).unwrap();
    fs::write(dir.join("data"), b"previous").unwrap();
    repo.track(&["data".into()], true).unwrap();
    repo.commit("first").unwrap();
    let prior = repo.state.tip;
    let mut data = vec![0; 5 * BLOCK];
    blake3::Hasher::new()
        .update(b"cancel")
        .finalize_xof()
        .fill(&mut data);
    fs::write(dir.join("data"), &data).unwrap();
    let mut calls = 0;
    let error = repo
        .commit_with_progress("cancel", 4, 128, |progress| {
            assert_eq!(progress.path, "data");
            assert!(progress.logical_bytes > 0);
            calls += 1;
            ControlFlow::Break(())
        })
        .unwrap_err();
    assert!(error.message.contains("cancelled"));
    assert_eq!(calls, 1);
    assert_eq!(prior, repo.state.tip);
    drop(repo);
    let mut repo = Repo::open(&dir, true).unwrap();
    assert_eq!(prior, repo.state.tip);
    repo.commit("retry").unwrap();
    repo.gc(false).unwrap();
    let mut restored = Vec::new();
    repo.write_revision_file("HEAD", "data", &mut restored)
        .unwrap();
    assert_eq!(restored, data);
    drop(repo);
    fs::remove_dir_all(dir).unwrap();
}
// Manifests only: 409,600 distinct chunk IDs per revision, no payload anywhere.
#[test]
#[ignore = "timing report for a logical 100 GiB historical summary"]
fn summarises_100_gib_history_without_payload() {
    use crate::{DiffOptions, Profile, Repo, pages::Builder};
    let dir = std::env::temp_dir().join(format!("dvn-summary-{}", unique()));
    std::fs::create_dir(&dir).unwrap();
    Repo::init_with_profile(&dir, Profile::Fixed).unwrap();
    let mut repo = Repo::open(&dir, true).unwrap();
    const COUNT: u64 = 409_600;
    for (n, every) in [0, 4096, 1].into_iter().enumerate() {
        let records = Records::new(&repo.db.join("manifests"), repo.limits);
        let mut builder = Builder::new(Profile::Fixed, Some(&records));
        for i in 0..COUNT {
            let changed = every != 0 && i % every == 0;
            let version = if changed { n as u64 } else { 0 };
            let seed = [i.to_le_bytes(), version.to_le_bytes()].concat();
            builder.push(id(b'B', &seed), BLOCK as u32).unwrap();
        }
        let file = builder.finish().unwrap();
        records.flush().unwrap();
        let tree = Tree::from([("data".to_owned(), file)]);
        let tree = save_tree(&repo.db.join("manifests"), &tree).unwrap();
        let mut state = repo.state.clone();
        state.set_tip(Some(repo.new_commit(tree, "synthetic", None).unwrap().0));
        let key = repo.stage_state(&mut state).unwrap();
        repo.switch(key, state).unwrap();
    }
    for (a, b, changed) in [("HEAD~2", "HEAD~1", 100), ("HEAD~2", "HEAD", COUNT)] {
        let mut times = Vec::new();
        for _ in 0..12 {
            let mut out = Vec::new();
            let start = std::time::Instant::now();
            repo.diff(
                &[a.into(), b.into()],
                &[],
                &DiffOptions {
                    stat: true,
                    ..Default::default()
                },
                &mut out,
            )
            .unwrap();
            times.push(start.elapsed());
            let text = String::from_utf8(out).unwrap();
            let bytes = changed * BLOCK as u64;
            let bytes = crate::rows::group(bytes);
            let chunks = crate::rows::group(changed);
            assert!(
                text.contains(&format!("{bytes} replaced by {bytes}, {chunks} chunks")),
                "{text}"
            );
        }
        times.sort();
        println!("{changed} changed chunks: median {:?}", times[6]);
    }
    drop(repo);
    std::fs::remove_dir_all(dir).unwrap();
}

/// Every row of the table by which files are merged, and the same with the sides swapped.
#[test]
fn merging_by_file_follows_the_table() {
    use crate::merge::three_way;
    let (a, b, c) = ([0xaa; 32], [0xbb; 32], [0xcc; 32]);
    let tree =
        |id: Option<Id>| -> Tree { id.map(|id| ("f.csv".to_string(), id)).into_iter().collect() };
    // Base, ours, theirs, and the result: Ok with what the file is, or Err for a conflict.
    type Row = (
        Option<Id>,
        Option<Id>,
        Option<Id>,
        std::result::Result<Option<Id>, ()>,
    );
    let rows: [Row; 14] = [
        (Some(a), Some(a), Some(b), Ok(Some(b))),
        (Some(a), Some(b), Some(a), Ok(Some(b))),
        (Some(a), Some(b), Some(b), Ok(Some(b))),
        (Some(a), Some(b), Some(c), Err(())),
        (None, Some(b), None, Ok(Some(b))),
        (None, None, Some(b), Ok(Some(b))),
        (None, Some(b), Some(c), Err(())),
        (None, Some(b), Some(b), Ok(Some(b))),
        (Some(a), None, Some(a), Ok(None)),
        (Some(a), Some(a), None, Ok(None)),
        (Some(a), None, Some(c), Err(())),
        (Some(a), Some(c), None, Err(())),
        (Some(a), None, None, Ok(None)),
        (Some(a), Some(a), Some(a), Ok(Some(a))),
    ];
    for (base, ours, theirs, expected) in rows {
        let (result, conflicts) = three_way(&[tree(base)], &tree(ours), &tree(theirs));
        match expected {
            Ok(file) => {
                assert!(conflicts.is_empty(), "{base:?} {ours:?} {theirs:?}");
                assert_eq!(result, tree(file), "{base:?} {ours:?} {theirs:?}")
            }
            Err(()) => {
                // The file stays as ours has it, and the three sides are kept.
                assert_eq!(result, tree(ours));
                assert_eq!(conflicts["f.csv"], [base, ours, theirs])
            }
        }
    }
    // With several bases, a side is unchanged only if all of them have what it has.
    let (result, conflicts) = three_way(
        &[tree(Some(a)), tree(Some(a))],
        &tree(Some(a)),
        &tree(Some(b)),
    );
    assert!(conflicts.is_empty());
    assert_eq!(result, tree(Some(b)));
    let (result, conflicts) = three_way(
        &[tree(Some(a)), tree(Some(b))],
        &tree(Some(a)),
        &tree(Some(b)),
    );
    assert_eq!(result, tree(Some(a)));
    assert_eq!(conflicts["f.csv"], [Some(a), Some(a), Some(b)]);
    let (_, conflicts) = three_way(&[tree(None), tree(Some(c))], &tree(Some(a)), &tree(Some(b)));
    assert_eq!(conflicts["f.csv"], [Some(c), Some(a), Some(b)]);
    // Other files go their own way.
    let mut ours = tree(Some(b));
    ours.insert("mine.csv".into(), c);
    let mut theirs = tree(Some(a));
    theirs.insert("yours.csv".into(), c);
    let (result, conflicts) = three_way(&[tree(Some(a))], &ours, &theirs);
    assert!(conflicts.is_empty());
    let names: Vec<&str> = result.keys().map(|p| &p[..]).collect();
    assert_eq!(names, ["f.csv", "mine.csv", "yours.csv"]);
    assert_eq!(result["f.csv"], b);
}

#[test]
fn unstaging_a_tracked_file_without_content_reports_it_once() {
    use crate::{FileState, Repo};
    let dir = tempfile::tempdir().unwrap();
    Repo::init(dir.path()).unwrap();
    let mut repo = Repo::open(dir.path(), true).unwrap();
    let file = dir.path().join("new.csv");
    std::fs::write(&file, b"working").unwrap();
    repo.track(&["new.csv".into()], true).unwrap();
    let paths = ["*.csv".into(), "new.csv".into()];
    assert_eq!(
        repo.unstage(None, &paths).unwrap(),
        [("new.csv".into(), FileState::Removed)]
    );
    assert_eq!(std::fs::read(file).unwrap(), b"working");
    assert_eq!(repo.unstage(None, &paths).unwrap_err().name, "unknown-path");
}

#[test]
fn ordered_path_selection_matches_a_full_scan() {
    use crate::{model::Tree, paths::Pathspec};
    let paths = [
        "a-1",
        "a.csv",
        "a/b.csv",
        "a/sub/x",
        "a0",
        "a[1]/x",
        "β/x",
        "β/one.csv",
    ];
    let specs = [
        "", "a", "a/b.csv", "a/sub", "a[1]", "β", "missing", "a*", "*/x", "a/?.csv",
    ];
    let specs: Vec<_> = specs.iter().map(|p| Pathspec::new(p).unwrap()).collect();
    let file = Pathspec::file("a").unwrap();
    for mask in 0..1 << paths.len() {
        let mut tree = Tree::new();
        for (i, name) in paths.iter().enumerate() {
            if mask & (1 << i) != 0 {
                tree.insert(name.to_string(), [i as u8; 32]);
            }
        }
        for spec in specs.iter().chain([&file]) {
            let expected: Vec<_> = tree.keys().filter(|p| spec.matches(p)).collect();
            let mut actual = Vec::new();
            spec.select(&tree, &mut actual);
            assert_eq!(actual, expected, "mask {mask}, path {}", spec.name);
            assert_eq!(
                spec.in_tree(&tree),
                spec.name.is_empty() || !expected.is_empty()
            );
        }
    }
}
