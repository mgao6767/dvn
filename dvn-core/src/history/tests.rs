use crate::{format::*, model::*};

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
    // A pathspec for the root stands for every file, including those on
    // the other side of the merge. Each commit here changed at least one.
    let root = [repo.pathspec(dir.path(), ".").unwrap()];
    assert_eq!(repo.log(None, &root).unwrap().all, commits.len() as u64);
    Cache::fetched(&repo, &commits, Trees::default());
    let graph = Cache::open(&repo, true);
    assert!(graph.unchanged(merge, &[Key::new("b")]));
    assert!(!graph.unchanged(merge, &[Key::new("dir/a")]));
    assert!(!graph.unchanged(merge, &[Key::new("dir")]));
    assert_eq!(before, logs());
    assert_eq!(repo.log(None, &root).unwrap().all, commits.len() as u64);
    assert!(repo.log(None, &["absent".to_string()]).is_err());
}

#[test]
fn a_merge_can_inherit_different_rows_from_different_parents() {
    use crate::{
        Repo, ShowOptions,
        history::{Cache, Trees},
    };
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    Repo::init(dir.path()).unwrap();
    let mut repo = Repo::open(dir.path(), true).unwrap();
    let path = "data.csv";
    // Store four real tables. The merge combines two edits and makes a third.
    let tables = [(0, 0, 0), (1, 0, 1), (0, 2, 2), (1, 2, 3)].map(|(a, b, c)| {
        let text = format!("id,v\n1,{a}\n2,{b}\n3,{c}\n");
        fs::write(dir.path().join(path), text).unwrap();
        repo.track(&[path.into()], true).unwrap();
        repo.commit("table").unwrap();
        repo.tree(repo.state.tip).unwrap()
    });
    let mut commits = Vec::new();
    let mut save = |parent, merged, files: &Tree, message: &str| {
        let commit = Commit {
            parent,
            merged,
            tree: save_tree(&repo.db.join("manifests"), files).unwrap(),
            time: commits.len() as i64,
            message: message.into(),
            notes: Default::default(),
        };
        let id = commit.save(&repo.db.join("commits")).unwrap();
        commits.push((id, commit));
        id
    };
    let base = save(None, vec![], &tables[0], "base");
    let left = save(Some(base), vec![], &tables[1], "left");
    let right = save(Some(base), vec![], &tables[2], "right");
    let merge = save(Some(left), vec![right], &tables[3], "merge");
    let mut tip = merge;
    // Make the walk open the commit graph before it reaches the merge.
    let mut tree = tables[3].clone();
    for n in 1..=40 {
        tree.insert("other".into(), [n; 32]);
        tip = save(Some(tip), vec![], &tree, "other");
    }
    repo.state.set_tip(Some(tip));
    let logs = || {
        let paths = [path.to_string()];
        let all = repo.log_matching(None, None, &[], &[], None, true).unwrap();
        assert_eq!(all.all, 44);
        let files = repo
            .log_matching(None, None, &paths, &[], None, true)
            .unwrap();
        let row = |key: &str| {
            repo.log_matching(
                None,
                None,
                &paths,
                &[],
                Some((&[key.into()], ShowOptions::default())),
                true,
            )
            .unwrap()
        };
        let first = row("id=1");
        let second = row("id=2");
        let third = row("id=3");
        let messages = |log: &crate::Log| {
            log.commits
                .iter()
                .map(|c| c.message.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(messages(&files), ["merge", "right", "left", "base"]);
        assert_eq!(messages(&first), ["left", "base"]);
        assert_eq!(messages(&second), ["right", "base"]);
        assert_eq!(messages(&third), messages(&files));
        assert_eq!(third.commits[0].parent, Some(hex(&left)));
        assert_eq!(third.commits[0].merged, [hex(&right)]);
        assert_eq!(third.graph, files.graph);
        assert_eq!(second.graph, Some(vec![vec![1], vec![]]));
        [all, files, first, second, third]
    };
    let before = logs();
    Cache::fetched(&repo, &commits, Trees::default());
    assert!(Cache::open(&repo, true).unchanged(tip, &[crate::history::Key::new(path)]));
    assert_eq!(before, logs());
}

#[test]
fn a_hidden_commit_keeps_its_git_name_when_an_older_tree_is_identical() {
    use crate::{Lock, Locked, Repo};
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    Repo::init(dir.path()).unwrap();
    let mut repo = Repo::open(dir.path(), true).unwrap();
    fs::write(dir.path().join("a"), b"a").unwrap();
    fs::write(dir.path().join("b"), b"b").unwrap();
    repo.track(&["a".into(), "b".into()], true).unwrap();
    let first = repo.commit("first").unwrap();
    let mut lock = Lock::default();
    for (name, id) in repo.tree(repo.state.tip).unwrap() {
        lock.files.insert(
            name,
            Locked {
                id: hex(&id),
                bytes: 1,
                table: None,
            },
        );
    }
    let mut pinned = lock.clone();
    pinned.commit = Some(first.id);
    let names = [("main".to_string(), lock), ("release".to_string(), pinned)];
    fs::write(dir.path().join("b"), b"changed").unwrap();
    repo.commit("edit b").unwrap();
    fs::write(dir.path().join("b"), b"b").unwrap();
    repo.commit("undo b").unwrap();
    let all = repo.log_beside(None, &[], &names).unwrap();
    assert_eq!(all.commits[0].git, ["main"]);
    assert_eq!(all.commits[2].git, ["release"]);
    let only = repo.log_beside(None, &["a".into()], &names).unwrap();
    assert_eq!(only.all, 1);
    assert_eq!(only.commits[0], all.commits[2]);
}
