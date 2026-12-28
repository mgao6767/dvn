use super::{format::*, model::*, scan::chunk_stream};
use std::io::{self, Read};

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
fn paged_tree_depth_sharing_and_corruption() {
    use crate::{
        Profile,
        pages::{Builder, visit},
    };
    let dir = std::env::temp_dir().join(format!("dvn-pages-{}", unique()));
    std::fs::create_dir(&dir).unwrap();
    // Just over two full levels. The logical file is over 16 GiB.
    let build = |changed: bool| {
        let records = Records::new(&dir);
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
fn ranges_and_merge_bases_agree_with_complete_walks() {
    use crate::Repo;
    use std::collections::BTreeSet;
    let dir = tempfile::tempdir().unwrap();
    Repo::init(dir.path()).unwrap();
    let repo = Repo::open(dir.path(), true).unwrap();
    // Unrelated roots, a diamond, criss-cross merges, a third parent
    // and clocks that run backwards. Parents are listed in Git order.
    let parents: &[&[usize]] = &[
        &[],
        &[],
        &[0],
        &[0],
        &[2, 3],
        &[3, 2],
        &[4],
        &[4, 5],
        &[6, 3],
        &[7, 1, 8],
        &[8, 7],
        &[9, 10],
        &[10],
        &[12],
        &[13],
    ];
    let mut ids = Vec::new();
    for (n, from) in parents.iter().enumerate() {
        let commit = Commit {
            parent: from.first().map(|&p| ids[p]),
            merged: from.iter().skip(1).map(|&p| ids[p]).collect(),
            tree: [0; 32],
            time: (n % 3) as i64,
            message: n.to_string(),
            notes: Default::default(),
        };
        ids.push(commit.save(&repo.db.join("commits")).unwrap());
    }
    for &a in &ids {
        for &b in &ids {
            let left: BTreeSet<_> = repo.before(&[a]).unwrap().into_iter().collect();
            let right: BTreeSet<_> = repo.before(&[b]).unwrap().into_iter().collect();
            assert_eq!(
                crate::history::History::is_ancestor(&repo, a, b).unwrap(),
                right.contains(&a)
            );
            let common: BTreeSet<_> = left.intersection(&right).copied().collect();
            assert_eq!(
                crate::history::History::ahead_behind(&repo, a, b).unwrap(),
                (left.len() - common.len(), right.len() - common.len())
            );
            let mut best = common.clone();
            for &c in &common {
                for ancestor in repo.before(&[c]).unwrap().into_iter().skip(1) {
                    best.remove(&ancestor);
                }
            }
            let bases: BTreeSet<_> = repo.bases(a, b).unwrap().into_iter().collect();
            assert_eq!(bases, best);
            let range = crate::history::History::range(&repo, a, b).unwrap();
            let expected = right.difference(&left).copied().collect::<BTreeSet<_>>();
            assert_eq!(range.len(), expected.len());
            assert_eq!(range.into_iter().collect::<BTreeSet<_>>(), expected);
        }
    }
}

#[test]
fn long_logs_stop_at_the_page_and_check_cached_commits() {
    use crate::{Paint, Repo};
    use std::fs;
    let dir = tempfile::tempdir().unwrap();
    Repo::init(dir.path()).unwrap();
    let mut repo = Repo::open(dir.path(), true).unwrap();
    let commits = repo.db.join("commits");
    let graphs = repo.db.join("commit-graphs");
    let chain = graphs.join("commit-graph-chain");
    let trees = [[1; 32], [2; 32]].map(|file| {
        let files = Tree::from([("data".to_string(), file)]);
        save_tree(&repo.db.join("manifests"), &files).unwrap()
    });
    // More than a page between the two changes. Write ordinary framed
    // commits directly so the fixture doesn't need hundreds of syncs.
    let mut tip = None;
    let mut ids = Vec::new();
    for n in 0..600i64 {
        let mut data = Vec::new();
        opt(&mut data, tip);
        data.extend(trees[usize::from(n == 599)]);
        data.extend(n.to_le_bytes());
        string(&mut data, &n.to_string()).unwrap();
        let key = id(b'C', &data);
        fs::write(commits.join(hex(&key)), frame(b'C', &data).unwrap()).unwrap();
        ids.push(key);
        tip = Some(key);
    }
    repo.state.set_tip(tip);
    let short = repo.log_page(None, 5, &[], &[], true).unwrap();
    assert_eq!(short.commits.len(), 5);
    assert!(!chain.exists());
    let log = repo
        .log_matching(None, Some(5), &[], &[], None, true)
        .unwrap();
    assert_eq!(log.all, 600);
    assert_eq!(short.oneline(Paint(false)), log.oneline(Paint(false)));
    assert!(chain.exists());
    // Both endpoints have indexed parents. The older tip must wait while
    // the newer one catches up, without descending into the shared history.
    let range = crate::history::History::log(&repo, Some("HEAD~200..HEAD~50"), false).unwrap();
    assert_eq!(range.commits.len(), 150);
    assert_eq!(
        crate::history::History::ahead_behind(&repo, ids[399], ids[549]).unwrap(),
        (0, 150)
    );
    let name = hex(&ids[100]);
    assert_eq!(repo.resolve(&name[..12]).unwrap(), ids[100]);
    let deep = repo.log_page(Some("HEAD~499"), 1, &[], &[], false).unwrap();
    assert_eq!(deep.commits[0].id, name);
    let paths = ["data".to_string()];
    let page = repo.log_page(None, 1, &paths, &[], true).unwrap();
    let all = repo
        .log_matching(None, Some(1), &paths, &[], None, true)
        .unwrap();
    assert_eq!(all.all, 2);
    assert_eq!(page.oneline(Paint(false)), all.oneline(Paint(false)));
    // Even a well-framed index cannot supply a different commit.
    let layer = fs::read_to_string(&chain).unwrap();
    let graph = graphs.join(format!("graph-{}.graph", layer.trim()));
    let original = fs::read(&graph).unwrap();
    // Read a previous-format layer without losing its filters or records.
    let mut reader = Reader(unframe(&original, b'H', None).unwrap());
    assert_eq!(reader.take(1).unwrap(), [3]);
    let mut legacy = vec![2];
    while !reader.0.is_empty() {
        legacy.extend(reader.take(8).unwrap());
        reader.u32().unwrap();
        let len = reader.u32().unwrap();
        let filter = u16::from_le_bytes(reader.take(2).unwrap().try_into().unwrap());
        legacy.extend(len.to_le_bytes());
        legacy.extend(filter.to_le_bytes());
        legacy.extend(reader.take(len as usize + filter as usize).unwrap());
    }
    let key = hex(&id(b'H', &legacy));
    fs::write(
        graphs.join(format!("graph-{key}.graph")),
        frame(b'H', &legacy).unwrap(),
    )
    .unwrap();
    fs::write(&chain, format!("{key}\n")).unwrap();
    let range = crate::history::History::log(&repo, Some("HEAD~200..HEAD~50"), false).unwrap();
    assert_eq!(range.commits.len(), 150);
    assert_eq!(repo.log(None, &[]).unwrap().all, 600);
    assert_eq!(fs::read_to_string(&chain).unwrap(), layer);
    let old = commits.join(name);
    let record = fs::read(&old).unwrap();
    let mut body = unframe(&original, b'H', None).unwrap().to_vec();
    let at = body
        .windows(record.len())
        .position(|w| w == record)
        .unwrap();
    body[at + record.len() - 33] ^= 1;
    let altered = hex(&id(b'H', &body));
    fs::write(
        graphs.join(format!("graph-{altered}.graph")),
        frame(b'H', &body).unwrap(),
    )
    .unwrap();
    fs::write(&chain, format!("{altered}\n")).unwrap();
    assert_eq!(repo.log(None, &[]).unwrap().commits[499].message, "100");
    fs::write(&chain, &layer).unwrap();
    // A truncated index can be rebuilt. A damaged original is an error.
    fs::write(&graph, &original[..original.len() / 2]).unwrap();
    assert_eq!(repo.log(None, &[]).unwrap().all, 600);
    assert_eq!(fs::read(&graph).unwrap(), original);
    fs::write(&old, b"broken").unwrap();
    assert!(repo.log(None, &[]).is_err());
    fs::remove_file(&old).unwrap();
    assert!(repo.log(None, &[]).is_err());
    assert_eq!(
        repo.log_page(None, 5, &[], &[], false)
            .unwrap()
            .commits
            .len(),
        5
    );
    assert_eq!(
        repo.log_of(Some("HEAD~5..HEAD"), None, &[], &[])
            .unwrap()
            .all,
        5
    );
    // None of this history is reachable from the initial, empty state.
    drop(repo);
    let mut repo = Repo::open(dir.path(), true).unwrap();
    repo.gc(true).unwrap();
    assert!(graph.exists());
    repo.gc(false).unwrap();
    assert!(!graph.exists());
}

#[test]
fn changed_paths_follow_the_same_merge_parents_as_tree_comparisons() {
    use crate::{
        Paint, Repo,
        history::{Cache, Key, Trees},
    };
    let dir = tempfile::tempdir().unwrap();
    Repo::init(dir.path()).unwrap();
    let mut repo = Repo::open(dir.path(), true).unwrap();
    let tree = |a, b| {
        let files = Tree::from([("dir/a".to_string(), [a; 32]), ("b".to_string(), [b; 32])]);
        save_tree(&repo.db.join("manifests"), &files).unwrap()
    };
    let mut commits = Vec::new();
    let mut save = |parent, merged, tree| {
        let commit = Commit {
            parent,
            merged,
            tree,
            time: commits.len() as i64,
            message: format!("version {}", commits.len()),
            notes: Default::default(),
        };
        let id = commit.save(&repo.db.join("commits")).unwrap();
        commits.push((id, commit));
        id
    };
    let root = save(None, vec![], tree(1, 1));
    let left = save(Some(root), vec![], tree(1, 2));
    let right = save(Some(root), vec![], tree(2, 1));
    let merge = save(Some(left), vec![right], tree(2, 2));
    let mut tip = merge;
    // Put the merge past the short prefix read without the graph.
    for n in 3..43 {
        tip = save(Some(tip), vec![], tree(2, n));
    }
    repo.state.set_tip(Some(tip));
    let logs = || {
        [&["dir/a"][..], &["b"], &["dir/a", "b"]].map(|names| {
            let paths: Vec<_> = names.iter().copied().map(String::from).collect();
            let all = repo
                .log_matching(None, None, &paths, &[], None, true)
                .unwrap();
            let page = repo.log_page(None, 1, &paths, &[], true).unwrap();
            (
                all.json(),
                all.oneline(Paint(false)),
                page.oneline(Paint(false)),
            )
        })
    };
    let before = logs();
    Cache::fetched(&repo, &commits, Trees::default());
    let graph = Cache::open(&repo, true);
    assert!(graph.unchanged(merge, &[Key::new("b")]));
    assert!(!graph.unchanged(merge, &[Key::new("dir/a")]));
    assert!(!graph.unchanged(merge, &[Key::new("dir")]));
    assert_eq!(before, logs());
    assert!(repo.log(None, &["absent".to_string()]).is_err());
}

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

#[test]
#[ignore = "logical 1 TiB manifest with no payload allocation"]
fn traverses_one_tib_manifest_with_a_distinct_partial_tail() {
    use crate::{
        Profile,
        pages::{Builder, Cursor},
    };
    let dir = std::env::temp_dir().join(format!("dvn-tib-{}", unique()));
    std::fs::create_dir(&dir).unwrap();
    let records = Records::new(&dir);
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
        let records = Records::new(&dir);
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
        let records = Records::new(&repo.db.join("manifests"));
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
        state.set_tip(Some(repo.new_commit(tree, "synthetic").unwrap()));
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
    assert_eq!(text, include_str!("../tests/fixtures/record.hex").trim());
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
fn exclusive_rename_never_replaces() {
    let dir = std::env::temp_dir().join(format!("dvn-rename-{}", unique()));
    std::fs::create_dir(&dir).unwrap();
    let (a, b, c) = (dir.join("a"), dir.join("b"), dir.join("c"));
    std::fs::write(&a, b"new").unwrap();
    std::fs::write(&b, b"keep").unwrap();
    let error = rename_entry(&a, &b, false).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&b).unwrap(), b"keep");
    rename_entry(&a, &c, false).unwrap();
    rename_entry(&c, &b, true).unwrap();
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
    let records = Records::new(dir);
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
/// A state with staged files is written in one way.
#[test]
fn a_state_with_an_index_is_pinned() {
    use crate::model::State;
    let (one, file) = ([0x11; 32], [0x33; 32]);
    let mut state = State {
        generation: 7,
        ..State::default()
    };
    state.set_tip(Some(one));
    state.tracked.insert("a.csv".into(), None);
    state.tracked.insert("b.csv".into(), Some((9, 8, 7, 6)));
    let plain = state.encode().unwrap();
    assert!(state.plain());
    // b.csv is staged with a content of its own, and HEAD is on main.
    state.staged.insert("b.csv".into(), file);
    assert!(!state.plain());
    let mut index = 1u64.to_le_bytes().to_vec();
    index.extend(5u32.to_le_bytes());
    index.extend(b"b.csv");
    index.extend(file);
    let mut written = plain.clone();
    written.push(2);
    written.extend((index.len() as u64).to_le_bytes());
    written.extend(&index);
    assert_eq!(state.encode().unwrap(), written);
    let read = State::decode(&written).unwrap();
    assert_eq!(read.staged, state.staged);
    assert_eq!((read.head.as_deref(), read.tip), (Some("main"), Some(one)));
    let framed = frame(b'S', &written).unwrap();
    let text: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        text,
        include_str!("../tests/fixtures/state-index.hex").trim()
    );
    // With names it comes after them.
    state.set_head(None, Some(one));
    let both = state.encode().unwrap();
    assert!(both.ends_with(&written[plain.len()..]));
    assert_eq!(State::decode(&both).unwrap().staged, state.staged);
    // An index of nothing is not written, and only a tracked file is staged.
    let mut empty = plain.clone();
    empty.push(2);
    empty.extend(8u64.to_le_bytes());
    empty.extend(0u64.to_le_bytes());
    assert!(State::decode(&empty).is_err());
    state.staged.insert("c.csv".into(), file);
    assert!(state.encode().is_err());
    let mut other = index.clone();
    other[12] = b'c';
    let mut untracked = plain.clone();
    untracked.push(2);
    untracked.extend((other.len() as u64).to_le_bytes());
    untracked.extend(&other);
    assert!(State::decode(&untracked).is_err());
    // What the index holds: the staged content, or else that of the commit.
    state.staged.remove("c.csv");
    let head: crate::model::Tree =
        [("a.csv".to_string(), one), ("gone.csv".to_string(), one)].into();
    assert_eq!(state.indexed(&head, "a.csv"), Some(one));
    assert_eq!(state.indexed(&head, "b.csv"), Some(file));
    assert_eq!(state.indexed(&head, "gone.csv"), None);
    let index = state.index(&head);
    assert_eq!(index.len(), 2);
    let mut again = state.clone();
    again.set_index(&index, &head, &index);
    assert_eq!(again.staged, state.staged);
    assert_eq!(again.tracked, state.tracked);
    again.set_index(&index, &head, &head);
    assert!(again.staged.is_empty() && again.tracked.contains_key("gone.csv"));
    assert!(!again.tracked.contains_key("b.csv"));
}
/// A state with names is written in one way, and one without them as it always was.
#[test]
fn a_state_with_names_is_pinned() {
    use crate::model::State;
    let (one, two) = ([0x11; 32], [0x22; 32]);
    let mut state = State {
        generation: 7,
        ..State::default()
    };
    state.set_tip(Some(one));
    // Before there were names: the generation, the tip, no tracked files and no packs.
    let mut plain = 7u64.to_le_bytes().to_vec();
    plain.push(1);
    plain.extend(one);
    plain.extend([0; 16]);
    assert_eq!(state.encode().unwrap(), plain);
    assert!(State::decode(&plain).unwrap().plain());
    // `HEAD` names the commit and no branch, and two branches have theirs.
    state.set_head(None, Some(two));
    state.refs.insert("refs/heads/side".into(), two);
    let mut names = vec![0u8];
    names.extend(2u64.to_le_bytes());
    for (name, id) in [("refs/heads/main", one), ("refs/heads/side", two)] {
        names.extend((name.len() as u32).to_le_bytes());
        names.extend(name.as_bytes());
        names.extend(id)
    }
    let mut written = 7u64.to_le_bytes().to_vec();
    written.push(1);
    written.extend(two);
    written.extend([0; 16]);
    written.push(1);
    written.extend((names.len() as u64).to_le_bytes());
    written.extend(&names);
    assert_eq!(state.encode().unwrap(), written);
    let read = State::decode(&written).unwrap();
    assert_eq!((read.head.clone(), read.tip), (None, Some(two)));
    assert_eq!(read.refs, state.refs);
    let framed = frame(b'S', &written).unwrap();
    let text: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        text,
        include_str!("../tests/fixtures/state-names.hex").trim()
    );
    // A part that is not known, a part twice, and names that need not be written.
    let mut unknown = written.clone();
    unknown.push(9);
    unknown.extend(0u64.to_le_bytes());
    assert!(State::decode(&unknown).is_err());
    let mut twice = written.clone();
    twice.push(1);
    twice.extend((names.len() as u64).to_le_bytes());
    twice.extend(&names);
    assert!(State::decode(&twice).is_err());
    let mut needless = plain.clone();
    let mut main = vec![1u8];
    main.extend(4u32.to_le_bytes());
    main.extend(b"main");
    main.extend(1u64.to_le_bytes());
    main.extend(15u32.to_le_bytes());
    main.extend(b"refs/heads/main");
    main.extend(one);
    needless.push(1);
    needless.extend((main.len() as u64).to_le_bytes());
    needless.extend(&main);
    assert!(State::decode(&needless).is_err());
    // The branch of `HEAD` has the commit of `HEAD`, and a name is one of a known kind.
    state.refs.insert("refs/heads/main".into(), two);
    state.head = Some("main".into());
    state.tip = Some(one);
    assert!(state.encode().is_err());
    for bad in [
        "refs/heads/",
        "refs/tags/v1",
        "refs/heads/a..b",
        "refs/remotes/x",
        "main",
    ] {
        assert!(crate::names::full(bad).is_err(), "{bad}")
    }
    for good in [
        "refs/heads/main",
        "refs/heads/fix/a-1",
        "refs/remotes/origin/main",
    ] {
        assert!(crate::names::full(good).is_ok(), "{good}")
    }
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
/// A commit with two parents is a record of its own kind, written in one way. A commit
/// with one parent is written as it always was.
#[test]
fn a_commit_of_a_merge_is_pinned() {
    use crate::model::Commit;
    let dir = tempfile::tempdir().unwrap();
    let (one, two, tree) = ([0x11; 32], [0x22; 32], [0x33; 32]);
    let mut commit = Commit {
        parent: Some(one),
        merged: vec![two],
        tree,
        time: 1_800_000_000,
        message: "Merge branch 'topic'".into(),
        notes: std::collections::BTreeMap::new(),
    };
    let mut written = 2u64.to_le_bytes().to_vec();
    written.extend(one);
    written.extend(two);
    written.extend(tree);
    written.extend(1_800_000_000i64.to_le_bytes());
    written.extend(20u32.to_le_bytes());
    written.extend(b"Merge branch 'topic'");
    let id = commit.save(dir.path()).unwrap();
    assert_eq!(id, crate::format::id(b'M', &written));
    assert_eq!(get(dir.path(), b'M', id).unwrap(), written);
    let framed = frame(b'M', &written).unwrap();
    let text: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        text,
        include_str!("../tests/fixtures/commit-merge.hex").trim()
    );
    let read = Commit::load(dir.path(), id).unwrap();
    assert_eq!((read.parent, &read.merged), (Some(one), &vec![two]));
    assert_eq!(read.parents().collect::<Vec<_>>(), [one, two]);
    // Notes follow as in any commit.
    commit.notes.insert("author".into(), "Ann".into());
    let noted = Commit::load(dir.path(), commit.save(dir.path()).unwrap()).unwrap();
    assert_eq!(noted.notes["author"], "Ann");
    // One parent: the record of before, with the ID of before.
    commit.merged.clear();
    commit.notes.clear();
    let plain = commit.save(dir.path()).unwrap();
    let mut old = vec![1];
    old.extend(one);
    old.extend(&written[72..]);
    assert_eq!(plain, crate::format::id(b'C', &old));
    assert!(Commit::load(dir.path(), plain).unwrap().merged.is_empty());
    // A parent is there once, and a merge has a first parent.
    commit.merged = vec![one];
    assert!(commit.save(dir.path()).is_err());
    commit.merged = vec![two, two];
    assert!(commit.save(dir.path()).is_err());
    commit.merged = vec![two];
    commit.parent = None;
    assert!(commit.save(dir.path()).is_err());
    let mut twice = 2u64.to_le_bytes().to_vec();
    twice.extend(one);
    twice.extend(one);
    twice.extend(&written[72..]);
    let key = put(dir.path(), b'M', &twice).unwrap();
    assert!(Commit::load(dir.path(), key).is_err());
    let mut single = 1u64.to_le_bytes().to_vec();
    single.extend(one);
    single.extend(&written[72..]);
    let key = put(dir.path(), b'M', &single).unwrap();
    assert!(Commit::load(dir.path(), key).is_err());
}
/// The settings of a repository are written in one way.
#[test]
fn a_state_with_settings_is_pinned() {
    use crate::model::State;
    let mut state = State {
        generation: 11,
        ..State::default()
    };
    let plain = state.encode().unwrap();
    let settings = &mut state.settings;
    settings.name = "Ann".into();
    settings.email = "ann@example.org".into();
    let origin = "file:///srv/loans.dvn";
    settings.remotes.insert("origin".into(), origin.into());
    settings
        .remotes
        .insert("backup".into(), "/srv/backup.dvn".into());
    settings
        .upstreams
        .insert("main".into(), ("origin".into(), "main".into()));
    assert!(!state.plain());
    let text = |part: &mut Vec<u8>, text: &str| {
        part.extend((text.len() as u32).to_le_bytes());
        part.extend(text.as_bytes())
    };
    let mut part = vec![0];
    text(&mut part, "Ann");
    text(&mut part, "ann@example.org");
    part.extend(2u64.to_le_bytes());
    for word in ["backup", "/srv/backup.dvn", "origin", origin] {
        text(&mut part, word)
    }
    part.extend(1u64.to_le_bytes());
    for word in ["main", "origin", "main"] {
        text(&mut part, word)
    }
    let mut written = plain.clone();
    written.push(4);
    written.extend((part.len() as u64).to_le_bytes());
    written.extend(&part);
    assert_eq!(state.encode().unwrap(), written);
    assert_eq!(State::decode(&written).unwrap().settings, state.settings);
    let framed = frame(b'S', &written).unwrap();
    let hex: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        include_str!("../tests/fixtures/state-settings.hex").trim()
    );
    // It comes last.
    state.staged.insert("a.csv".into(), [0x33; 32]);
    state.tracked.insert("a.csv".into(), None);
    let both = state.encode().unwrap();
    assert!(both.ends_with(&written[plain.len()..]));
    assert_eq!(State::decode(&both).unwrap().settings, state.settings);
    // A bare repository has no index, and a branch follows a remote that is there.
    let mut wrong = state.clone();
    wrong.settings.bare = true;
    assert!(wrong.encode().is_err());
    wrong.tracked.clear();
    wrong.staged.clear();
    let bare = wrong.encode().unwrap();
    assert!(State::decode(&bare).unwrap().settings.bare);
    let mut wrong = state.clone();
    wrong.settings.remotes.remove("origin");
    assert!(wrong.encode().is_err());
    let mut wrong = state.clone();
    wrong.settings.name = "two\nlines".into();
    assert!(wrong.encode().is_err());
    let mut wrong = written.clone();
    let flag = plain.len() + 9;
    wrong[flag] = 2;
    assert!(State::decode(&wrong).is_err());
}
/// A state with a merge that is open is written in one way.
#[test]
fn a_state_with_a_merge_is_pinned() {
    use crate::model::{Merging, State};
    let (one, two) = ([0x11; 32], [0x22; 32]);
    let (base, ours, theirs) = ([0x33; 32], [0x44; 32], [0x55; 32]);
    let mut state = State {
        generation: 9,
        ..State::default()
    };
    state.set_tip(Some(one));
    state.tracked.insert("a.csv".into(), None);
    let plain = state.encode().unwrap();
    let mut conflicts = std::collections::BTreeMap::new();
    conflicts.insert("a.csv".to_string(), [Some(base), Some(ours), Some(theirs)]);
    conflicts.insert("b.csv".to_string(), [None, None, Some(theirs)]);
    state.merge = Some(Merging {
        theirs: two,
        message: "Merge branch 'topic'".into(),
        conflicts,
    });
    assert!(!state.plain());
    let mut part = two.to_vec();
    part.extend(20u32.to_le_bytes());
    part.extend(b"Merge branch 'topic'");
    part.extend(2u64.to_le_bytes());
    part.extend(5u32.to_le_bytes());
    part.extend(b"a.csv");
    for side in [base, ours, theirs] {
        part.push(1);
        part.extend(side)
    }
    part.extend(5u32.to_le_bytes());
    part.extend(b"b.csv");
    part.extend([0, 0, 1]);
    part.extend(theirs);
    let mut written = plain.clone();
    written.push(3);
    written.extend((part.len() as u64).to_le_bytes());
    written.extend(&part);
    assert_eq!(state.encode().unwrap(), written);
    let read = State::decode(&written).unwrap();
    assert_eq!(read.merge, state.merge);
    let framed = frame(b'S', &written).unwrap();
    let text: String = framed.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        text,
        include_str!("../tests/fixtures/state-merge.hex").trim()
    );
    // It comes after the index.
    state.staged.insert("a.csv".into(), theirs);
    let both = state.encode().unwrap();
    assert!(both.ends_with(&written[plain.len()..]));
    assert_eq!(State::decode(&both).unwrap().merge, state.merge);
    // A merge is of two commits, and the two sides of a conflict differ.
    let mut wrong = state.clone();
    wrong.merge.as_mut().unwrap().theirs = one;
    assert!(wrong.encode().is_err());
    let mut wrong = state.clone();
    let sides = [Some(base), Some(ours), Some(ours)];
    wrong
        .merge
        .as_mut()
        .unwrap()
        .conflicts
        .insert("a.csv".into(), sides);
    assert!(wrong.encode().is_err());
    let mut wrong = state.clone();
    wrong.set_tip(None);
    assert!(wrong.encode().is_err());
}
/// A state with a rebase that is under way, and one with a stash, are written in one way.
#[test]
fn a_state_with_a_sequence_and_one_with_a_stash_are_pinned() {
    use crate::model::{Sequence, State};
    let (one, two, three, four) = ([0x11; 32], [0x22; 32], [0x33; 32], [0x44; 32]);
    let hexed = |state: &State| -> String {
        let framed = frame(b'S', &state.encode().unwrap()).unwrap();
        framed.iter().map(|b| format!("{b:02x}")).collect()
    };
    let mut state = State {
        generation: 12,
        head: None,
        ..State::default()
    };
    state.set_tip(Some(one));
    state.refs.insert("refs/heads/topic".into(), two);
    state.tracked.insert("a.csv".into(), None);
    let before = state.encode().unwrap();
    state.sequence = Some(Sequence {
        from: two,
        rebase: Some((Some("topic".into()), four)),
        done: 1,
        todo: vec![three, two],
        how: Vec::new(),
        now: PICK,
    });
    assert!(!state.plain());
    let mut part = vec![2, 1];
    part.extend(5u32.to_le_bytes());
    part.extend(b"topic");
    part.extend(four);
    part.extend(two);
    part.extend(1u64.to_le_bytes());
    part.extend(2u64.to_le_bytes());
    part.extend(three);
    part.extend(two);
    let mut written = before.clone();
    written.push(5);
    written.extend((part.len() as u64).to_le_bytes());
    written.extend(&part);
    assert_eq!(state.encode().unwrap(), written);
    assert_eq!(State::decode(&written).unwrap().sequence, state.sequence);
    assert_eq!(
        hexed(&state),
        include_str!("../tests/fixtures/state-sequence.hex").trim()
    );
    // A rebase that was told what to do with its commits says so for each of them.
    let mut told = state.clone();
    told.sequence = Some(Sequence {
        from: two,
        rebase: Some((Some("topic".into()), four)),
        done: 1,
        todo: vec![three, two],
        how: vec![SQUASH, EDIT],
        now: PICK,
    });
    let mut part = vec![3, 1];
    part.extend(5u32.to_le_bytes());
    part.extend(b"topic");
    part.extend(four);
    part.extend(two);
    part.extend(1u64.to_le_bytes());
    part.push(PICK);
    part.extend(2u64.to_le_bytes());
    part.push(SQUASH);
    part.extend(three);
    part.push(EDIT);
    part.extend(two);
    let mut steps = before.clone();
    steps.push(5);
    steps.extend((part.len() as u64).to_le_bytes());
    steps.extend(&part);
    assert_eq!(told.encode().unwrap(), steps);
    assert_eq!(State::decode(&steps).unwrap().sequence, told.sequence);
    if std::env::var_os("DVN_BLESS").is_some() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/state-steps.hex"
        );
        std::fs::write(path, hexed(&told) + "\n").unwrap()
    }
    assert_eq!(
        hexed(&told),
        include_str!("../tests/fixtures/state-steps.hex").trim()
    );
    // Steps that tell nothing are not written, an unknown step is none, and only an
    // open commit has a step of its own.
    let at = steps.len() - 2 * 33;
    let mut wrong = steps.clone();
    (wrong[at], wrong[at + 33]) = (PICK, PICK);
    assert!(State::decode(&wrong).is_err());
    let mut wrong = steps.clone();
    wrong[at] = 4;
    assert!(State::decode(&wrong).is_err());
    let mut wrong = steps.clone();
    wrong[at - 9] = FIXUP;
    assert!(State::decode(&wrong).is_err());
    // A cherry-pick says only where it began and what is left of it.
    let mut pick = state.clone();
    pick.sequence = None;
    pick.head = Some("topic".into());
    pick.set_tip(Some(two));
    let before = pick.encode().unwrap();
    pick.sequence = Some(Sequence {
        from: two,
        rebase: None,
        done: 0,
        todo: vec![three],
        how: Vec::new(),
        now: PICK,
    });
    let mut part = vec![1];
    part.extend(two);
    part.extend(0u64.to_le_bytes());
    part.extend(1u64.to_le_bytes());
    part.extend(three);
    let mut written = before.clone();
    written.push(5);
    written.extend((part.len() as u64).to_le_bytes());
    written.extend(&part);
    assert_eq!(pick.encode().unwrap(), written);
    assert_eq!(State::decode(&written).unwrap().sequence, pick.sequence);
    // A rebase goes on with HEAD on no branch, and a sequence needs a commit.
    let mut wrong = state.clone();
    wrong.head = Some("topic".into());
    wrong.set_tip(Some(two));
    assert!(wrong.encode().is_err());
    let mut wrong = written.clone();
    let kind = written.len() - part.len();
    wrong[kind] = 3;
    assert!(State::decode(&wrong).is_err());
    // The stash: the commits of what was put aside, the newest first.
    let mut state = State {
        generation: 13,
        ..State::default()
    };
    state.set_tip(Some(one));
    state.tracked.insert("a.csv".into(), None);
    let before = state.encode().unwrap();
    state.stash = vec![three, two];
    assert!(!state.plain());
    let mut written = before.clone();
    written.push(6);
    written.extend(72u64.to_le_bytes());
    written.extend(2u64.to_le_bytes());
    written.extend(three);
    written.extend(two);
    assert_eq!(state.encode().unwrap(), written);
    assert_eq!(State::decode(&written).unwrap().stash, state.stash);
    assert_eq!(
        hexed(&state),
        include_str!("../tests/fixtures/state-stash.hex").trim()
    );
    // Each commit once, and a part that is there names one at least.
    let mut wrong = state.clone();
    wrong.stash = vec![two, two];
    assert!(wrong.encode().is_err());
    let mut wrong = before.clone();
    wrong.push(6);
    wrong.extend(8u64.to_le_bytes());
    wrong.extend(0u64.to_le_bytes());
    assert!(State::decode(&wrong).is_err());
    // A bare repository has no working files to put aside.
    let mut wrong = state.clone();
    wrong.settings.bare = true;
    wrong.tracked.clear();
    assert!(wrong.encode().is_err());
}
/// A line of the reflog is written in one way.
#[test]
fn a_line_of_the_reflog_is_pinned() {
    use crate::reflog::Entry;
    let entry = Entry {
        old: None,
        new: Some([0x11; 32]),
        time: 1_800_000_000_000_000_000,
        what: "commit (initial): First version".into(),
    };
    let line = entry.line();
    assert_eq!(line, include_str!("../tests/fixtures/reflog.txt"));
    assert_eq!(Entry::read(line.trim_end_matches('\n')), Some(entry));
    // The file of the reflog of a branch.
    assert_eq!(crate::reflog::file_name("Fix/a_b-1.x"), "=%46ix%2Fa_b-1.x");
    for wrong in [
        "",
        "11 22 1\tx",
        &line.trim_end().replace('\t', " "),
        &line.trim_end().replace("1800", "+1800"),
        &format!("{}\ttwo", line.trim_end()).replace("First", "Fir\u{7}st"),
    ] {
        assert_eq!(Entry::read(wrong), None, "{wrong}");
    }
}
