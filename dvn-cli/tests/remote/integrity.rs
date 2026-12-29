use super::*;

#[test]
fn fetch_and_gc_extend_the_commit_graph_in_layers() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, false);
    let chain = |desk: &Desk| {
        desk.read(".dvn/commit-graphs/commit-graph-chain")
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    ann.commit("fixed.csv", "id,x\n1,3\n", "start");
    for n in 1..5 {
        ann.commit("rates.csv", &format!("id,x\n1,{n}\n"), "edit");
    }
    ann.ok(&["gc", "--dry-run"]);
    assert!(!ann.dir.join(".dvn/commit-graphs").exists());
    ann.ok(&["gc"]);
    let base = chain(&ann);
    assert_eq!(base.len(), 1);
    ann.ok(&["push"]);
    bob.ok(&["fetch"]);
    let first = chain(&bob);
    assert_eq!(first.len(), 1);
    bob.ok(&["fetch"]);
    assert_eq!(chain(&bob), first);
    for n in 5..8 {
        ann.commit("rates.csv", &format!("id,x\n1,{n}\n"), "edit");
        ann.ok(&["gc"]);
        ann.ok(&["push"]);
        bob.ok(&["fetch"]);
        let a = chain(&ann);
        let b = chain(&bob);
        // 5 + 1, then 5 + 2, then a single layer of 8.
        if n < 7 {
            assert_eq!((a.len(), b.len()), (2, 2));
            assert_eq!(a[0], base[0]);
            assert_eq!(b[0], first[0]);
        } else {
            assert_eq!((a.len(), b.len()), (1, 1));
        }
        assert_eq!(
            bob.end(&["log", "origin/main", "--", "rates.csv"])["commits"],
            n
        );
        assert_eq!(
            bob.end(&["log", "origin/main", "--", "fixed.csv"])["commits"],
            1
        );
    }
    let before = chain(&bob);
    bob.ok(&["gc"]);
    assert_eq!(chain(&bob), before);
    bob.ok(&["fsck"]);
}

#[test]
fn independent_roots_can_be_listed_but_have_no_merge_base() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, false);
    ann.commit("data.csv", "one\n", "first");
    bob.commit("data.csv", "two\n", "other");
    ann.ok(&["push"]);
    bob.ok(&["fetch"]);
    assert_eq!(bob.end(&["log", "...origin/main"])["commits"], 2);
    assert_eq!(
        bob.failed(&["diff", "...origin/main"]).0,
        "unrelated-histories"
    );
    assert_eq!(bob.end(&["diff", "..origin/main"])["different"], true);
}

#[test]
fn fetch_checks_old_chunks_before_moving_a_remote_branch() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (_, ann, bob) = shared(&s, far);
        ann.commit("a", "first", "one");
        ann.ok(&["push"]);
        bob.ok(&["pull"]);
        let db = bob.dir.join(".dvn");
        damage(&db);
        bob.write("a", "local edit");
        // A commit of entirely new bytes can still be fetched.
        ann.commit("a", "second", "two");
        ann.ok(&["push"]);
        bob.ok(&["fetch"]);
        let head = fs::read(db.join("HEAD")).unwrap();
        ann.commit("a", "first", "three");
        ann.ok(&["push"]);
        assert_eq!(bob.failed(&["fetch"]).1, 4);
        assert_eq!(fs::read(db.join("HEAD")).unwrap(), head);
        let read = ["checkout", "origin/main", "--output", "-", "--", "a"];
        assert_eq!(bob.ok(&read), "second");
        bob.ok(&["fsck", "--repair", "--from", "origin"]);
        bob.ok(&["fetch"]);
        assert_eq!(bob.ok(&read), "first");
        assert_eq!(bob.read("a"), "local edit");
        bob.ok(&["fsck"]);
    }
}

#[test]
fn a_push_cannot_move_a_branch_onto_a_damaged_copy() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, _) = shared(&s, far);
        ann.commit("a", "first", "one");
        ann.ok(&["push"]);
        let (pack, original) = damage(&hub.dir);
        ann.commit("a", "second", "two");
        ann.ok(&["push"]);
        let ids = hub.ids();
        ann.commit("a", "first", "three");
        assert!(!ann.run(&["push"]).status.success());
        assert_eq!(hub.ids(), ids);
        fs::write(pack, original).unwrap();
        ann.ok(&["push"]);
        assert_eq!(hub.ids(), ann.ids());
        hub.ok(&["fsck"]);
    }
}

#[test]
fn repair_from_a_remote_leaves_every_name_and_working_file_alone() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, far);
        ann.commit("a", "original", "one");
        ann.ok(&["push"]);
        bob.ok(&["pull"]);
        fs::remove_file(bob.dir.join("a")).unwrap();
        let db = bob.dir.join(".dvn");
        let head = fs::read(db.join("HEAD")).unwrap();
        let (pack, original) = damage(&db);
        assert_eq!(bob.failed(&["fsck", "--repair"]).1, 4);
        assert_eq!(bob.failed(&["fsck", "--from", "origin"]).1, 2);
        assert_eq!(
            bob.failed(&["fsck", "--repair", "--from", "missing"]).0,
            "unknown-remote"
        );
        ann.commit("a", "a later version", "two");
        ann.ok(&["push"]);
        assert_eq!(
            bob.end(&["fsck", "--repair", "--from", "origin"])["sound"],
            true
        );
        assert_eq!(fs::read(pack).unwrap(), original);
        assert_eq!(fs::read(db.join("HEAD")).unwrap(), head);
        assert!(!bob.dir.join("a").exists());
        assert_eq!(
            bob.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
            "original"
        );
        assert_eq!(bob.ids().len(), 1);
        assert_eq!(hub.ids().len(), 2);
        bob.ok(&["fsck"]);
        hub.ok(&["fsck"]);
    }
}

#[test]
fn remote_repair_preserves_a_patch_even_when_its_base_id_was_damaged() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (_, ann, bob) = shared(&s, far);
        let mut bytes = super::super::noise(109, 60_000);
        for message in ["one", "two"] {
            bytes[512] ^= 1;
            fs::write(ann.dir.join("a"), &bytes).unwrap();
            ann.ok(&["add", "a"]);
            ann.ok(&["commit", "-m", message]);
            ann.ok(&["push"]);
            bob.ok(&["pull"]);
        }
        let db = bob.dir.join(".dvn");
        let pack = fs::read_dir(db.join("packs"))
            .unwrap()
            .map(Result::unwrap)
            .find(|e| {
                e.path().extension().is_some_and(|v| v == "pack")
                    && e.metadata().unwrap().len() < 200
            })
            .unwrap()
            .path();
        let original = fs::read(&pack).unwrap();
        let mut broken = original.clone();
        broken[45] ^= 1;
        for missing in [false, true] {
            fs::write(&pack, &broken).unwrap();
            if missing {
                fs::remove_file(bob.dir.join("a")).unwrap();
            }
            bob.ok(&["fsck", "--repair", "--from", "origin"]);
            assert_eq!(fs::read(&pack).unwrap(), original);
            bob.ok(&["fsck"]);
        }
    }
}

#[test]
fn a_repair_combines_working_and_remote_bytes_without_publishing_the_index() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, true);
    ann.commit("a", "original", "one");
    ann.ok(&["push"]);
    let db = ann.dir.join(".dvn");
    let (remote, first) = damage(&db);
    fs::remove_file(ann.dir.join("a")).unwrap();
    ann.write("local", "only staged");
    ann.ok(&["add", "local"]);
    let other = fs::read_dir(db.join("packs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|s| s == "pack") && *p != remote)
        .unwrap();
    let staged = fs::read(&other).unwrap();
    let mut broken = staged.clone();
    broken[44] ^= 1;
    fs::write(&other, broken).unwrap();
    let head = fs::read(db.join("HEAD")).unwrap();
    // The remote has never seen "local". Asking for that chunk would fail.
    ann.ok(&["fsck", "--repair", "--from", "origin"]);
    assert_eq!(fs::read(remote).unwrap(), first);
    assert_eq!(fs::read(other).unwrap(), staged);
    assert_eq!(fs::read(db.join("HEAD")).unwrap(), head);
    assert_eq!(fs::read_dir(db.join("tmp")).unwrap().count(), 0);
    assert_eq!(ann.read("local"), "only staged");
    assert!(!ann.dir.join("a").exists());
    ann.ok(&["commit", "-m", "two"]);
    ann.ok(&["fsck"]);
}

#[test]
fn a_bare_repository_can_be_repaired_from_another_copy() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("a", "first", "one");
    ann.ok(&["push"]);
    hub.ok(&["remote", "add", "backup", "../ann"]);
    let (pack, original) = damage(&hub.dir);
    let head = fs::read(hub.dir.join("HEAD")).unwrap();
    hub.ok(&["verify", "--repair", "--from", "backup"]);
    assert_eq!(fs::read(pack).unwrap(), original);
    assert_eq!(fs::read(hub.dir.join("HEAD")).unwrap(), head);
    hub.ok(&["fsck"]);
}

#[test]
fn gc_recognises_only_the_packs_left_by_an_interrupted_repair() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "first", "one");
    ann.ok(&["push"]);
    let db = ann.dir.join(".dvn");
    let (pack, original) = damage(&db);
    let broken = fs::read(&pack).unwrap();
    fs::remove_file(ann.dir.join("a")).unwrap();
    let args = ["fsck", "--repair", "--from", "origin"];
    ann.crash(&args, "repair-received");
    assert_eq!(fs::read(&pack).unwrap(), broken);
    let tmp = db.join("tmp");
    let left = fs::read_dir(&tmp).unwrap().next().unwrap().unwrap().path();
    assert!(left.is_dir());
    let held = left.join("keep");
    fs::write(&held, "something else").unwrap();
    ann.crash(&args, "repair-received");
    ann.ok(&args);
    assert_eq!(fs::read(&pack).unwrap(), original);
    ann.ok(&["gc"]);
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&left).unwrap().count(), 3);
    fs::remove_file(held).unwrap();
    ann.ok(&["gc"]);
    assert_eq!(fs::read_dir(tmp).unwrap().count(), 0);
    ann.ok(&["fsck"]);
}

#[test]
fn a_damaged_remote_cannot_replace_a_local_pack() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, _) = shared(&s, far);
        ann.commit("a", "first", "one");
        ann.ok(&["push"]);
        ann.write("a", "local edits");
        let db = ann.dir.join(".dvn");
        let (pack, original) = damage(&db);
        let broken = fs::read(&pack).unwrap();
        let (there, good) = damage(&hub.dir);
        let args = ["fsck", "--repair", "--from", "origin"];
        assert!(!ann.run(&args).status.success());
        assert_eq!(fs::read(&pack).unwrap(), broken);
        assert_eq!(fs::read_dir(db.join("tmp")).unwrap().count(), 0);
        fs::write(there, good).unwrap();
        ann.ok(&args);
        assert_eq!(fs::read(pack).unwrap(), original);
        assert_eq!(ann.read("a"), "local edits");
    }
}

#[test]
fn a_damaged_lock_transfer_publishes_nothing() {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, false);
    ann.commit("a.csv", "k\n1\n", "first");
    assert!(
        Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&ann.dir)
            .output()
            .unwrap()
            .status
            .success()
    );
    ann.ok(&["git", "on"]);
    ann.crash(&["push"], "push-lock");
    assert_eq!(hub.end(&["verify"])["commits"], 0);
    ann.ok(&["push"]);
    let lock = ann.read("dvn.lock");
    bob.write("dvn.lock", &lock);
    let (pack, bytes) = damage(&hub.dir);
    assert!(!bob.run(&["fetch"]).status.success());
    assert_eq!(bob.end(&["verify"])["commits"], 0);
    fs::write(pack, bytes).unwrap();
    bob.write("dvn.lock", &lock.replace("bytes = 4", "bytes = 5"));
    assert_eq!(bob.failed(&["fetch"]).0, "bad-lock");
    assert_eq!(bob.end(&["verify"])["commits"], 0);
    bob.write("dvn.lock", &lock);
    bob.ok(&["fetch"]);
    bob.ok(&["checkout", "--lock"]);
    assert_eq!(bob.read("a.csv"), "k\n1\n");
}
