//! Naming a commit and retiring its last pack are opposite decisions.
use super::*;

fn pause_gc(s: &Sandbox, point: &str) -> std::process::Child {
    pause_command(
        Command::new(env!("CARGO_BIN_EXE_dvn"))
            .current_dir(&s.0)
            .arg("gc"),
        point,
    )
}

/// Leave a commit whose tree is still here but whose parent needs a
/// chunk that no name protects. Both commits can be rescued until gc.
fn abandoned_history() -> (Sandbox, String) {
    let s = two_versions();
    s.write("a", b"a");
    s.write("b", b"b");
    s.ok(&["commit", "-am", "back to the first tree"]);
    let log = s.ok(&["log", "--oneline"]);
    let prefix = log.split_whitespace().next().unwrap();
    let tip = fs::read_dir(s.0.join(".dvn/commits"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .find(|id| id.starts_with(prefix))
        .unwrap();
    s.ok(&["reset", "--hard", "HEAD~2"]);
    s.ok(&["reflog", "expire", "--expire=now", "--all"]);
    (s, tip)
}

#[test]
fn only_a_complete_abandoned_history_can_gain_a_new_name() {
    for point in ["gc-sealed", "after-head"] {
        let (s, tip) = abandoned_history();
        crash(&s, &["gc"], point);
        s.ok(&["fsck"]);
        let head = s.read(".dvn/HEAD");
        let branch = ["branch", "saved", &tip];
        if point == "gc-sealed" {
            s.ok(&branch);
            s.ok(&["gc"]);
            s.ok(&["restore", "--source", "saved~1", "--", "a"]);
            assert_eq!(s.read("a"), b"updated");
        } else {
            // The loose commit and its own tree survived publication.
            // The old catalogue with the parent's bytes did not.
            for args in [
                &branch[..],
                &["tag", "saved", &tip[..12]],
                &["reset", "--soft", "ORIG_HEAD"],
                &["switch", "--detach", &tip],
            ] {
                let out = s.run(args);
                assert!(!out.status.success(), "{args:?}: {out:?}");
                assert_eq!(s.read(".dvn/HEAD"), head);
                assert_eq!(s.read("a"), b"a");
                s.ok(&["fsck"]);
            }
            // Resolve the requested ancestor before deciding what it needs.
            s.ok(&["tag", "saved", "ORIG_HEAD~2"]);
            s.ok(&["gc"]);
        }
        s.ok(&["fsck"]);
    }
}

#[test]
fn gc_cannot_publish_over_a_new_tag_that_keeps_old_bytes() {
    for point in ["gc-sealed", "before-head"] {
        let (s, tip) = abandoned_history();
        let head = s.read(".dvn/HEAD");
        let child = pause_gc(&s, point);
        drop(replace_lock(&s.0));
        s.ok(&["tag", "saved", &tip]);
        put_lock_back(&s.0);
        let out = resume(child);
        assert_eq!(out.status.code(), Some(3), "{point}: {out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        s.ok(&["fsck"]);
        s.ok(&["gc"]);
        s.ok(&["restore", "--source", "saved~1", "--", "a"]);
        assert_eq!(s.read("a"), b"updated");
    }
}

#[test]
fn damaged_compaction_never_removes_the_old_packs() {
    for point in ["gc-sealed", "before-head", "after-head"] {
        for (storage, suffix) in [
            ("compact", "pack"),
            ("raw", "pack"),
            ("compact", "idx"),
            ("raw", "idx"),
        ] {
            let s = Sandbox::new();
            s.ok(&["init", "--storage", storage]);
            s.write("a", b"a");
            s.ok(&["add", "a"]);
            s.ok(&["commit", "-m", "first"]);
            for message in ["second", "third"] {
                s.write("a", message.as_bytes());
                s.ok(&["commit", "-am", message]);
            }
            let head = s.read(".dvn/HEAD");
            let old = pack_list(&s);
            let child = pause_gc(&s, point);
            let changed = pack_list(&s)
                .into_iter()
                .find(|p| !old.contains(p) && p.0.to_string_lossy().ends_with(suffix))
                .unwrap();
            let path = s.0.join(".dvn/packs").join(changed.0);
            let mut contents = fs::read(&path).unwrap();
            // In a pack, damage the payload beyond the record header.
            contents[if suffix == "pack" { 44 } else { 10 }] ^= 1;
            fs::write(&path, contents).unwrap();
            let out = resume(child);
            assert_eq!(
                out.status.code(),
                Some(4),
                "{point} {storage} {suffix}: {out:?}"
            );
            let remaining = pack_list(&s);
            assert!(old.iter().all(|p| remaining.contains(p)));
            if point == "after-head" {
                // Publication has taken effect. Prove the previous generation
                // still works without borrowing anything from the new pack.
                assert_ne!(s.read(".dvn/HEAD"), head);
                s.write(".dvn/HEAD", &head);
            }
            assert_eq!(s.read(".dvn/HEAD"), head);
            s.ok(&["fsck"]);
            s.ok(&["restore", "--source", "HEAD~2", "--", "a"]);
            assert_eq!(s.read("a"), b"a");
        }
    }
}

#[test]
fn a_paused_sweep_stops_when_a_commit_gains_a_name() {
    for name in ["branch", "tag"] {
        let s = two_versions();
        s.ok(&["gc"]);
        // Reuse stored bytes so this collection only prunes loose records.
        s.write("a", b"a");
        s.ok(&["commit", "-am", "reused"]);
        s.ok(&["reset", "--hard", "HEAD~1"]);
        s.ok(&["reflog", "expire", "--expire=now", "--all"]);
        let child = pause_gc(&s, "gc-sweep");
        drop(replace_lock(&s.0));
        s.ok(&[name, "saved", "ORIG_HEAD"]);
        let head = s.read(".dvn/HEAD");
        put_lock_back(&s.0);
        let out = resume(child);
        assert_eq!(out.status.code(), Some(3), "{name}: {out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        s.ok(&["fsck"]);
        s.ok(&["gc"]);
        s.ok(&["restore", "--source", "saved", "--", "a"]);
        assert_eq!(s.read("a"), b"a");
    }
}

#[test]
fn a_rescued_sibling_survives_a_sweep_inside_the_commit_directory() {
    let s = two_versions();
    s.ok(&["gc"]);
    s.write("a", b"a");
    for message in ["first sibling", "second sibling"] {
        s.ok(&["commit", "-am", message]);
        s.ok(&["reset", "--soft", "HEAD~1"]);
    }
    s.ok(&["reset", "--hard", "HEAD"]);
    s.ok(&["reflog", "expire", "--expire=now", "--all"]);
    // Leave the loose siblings as the first items in the sweep.
    let head = s.read(".dvn/HEAD");
    for entry in fs::read_dir(s.0.join(".dvn/states")).unwrap() {
        let entry = entry.unwrap();
        if entry.file_name().to_str().unwrap().as_bytes() != head {
            fs::rename(entry.path(), s.0.join(entry.file_name())).unwrap();
        }
    }
    let child = pause_gc(&s, "gc-sweep");
    drop(replace_lock(&s.0));
    let mut rescued = 0;
    for entry in fs::read_dir(s.0.join(".dvn/commits")).unwrap() {
        let id = entry.unwrap().file_name().into_string().unwrap();
        if s.ok(&["log", "--oneline", &id])
            .lines()
            .next()
            .unwrap()
            .contains("sibling")
        {
            s.ok(&["tag", "saved", &id]);
            rescued += 1;
        }
    }
    assert_eq!(rescued, 1);
    put_lock_back(&s.0);
    let out = resume(child);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
    s.ok(&["restore", "--source", "saved", "--", "a"]);
    assert_eq!(s.read("a"), b"a");
}

#[test]
fn an_interrupted_collection_never_replays_its_deletion_list() {
    let s = two_versions();
    s.ok(&["gc"]);
    let marker = ".dvn/transactions/sweep";
    let refs = ".dvn/transactions/refs";
    let paths = [".dvn/tmp/tmp-1-2-3", ".dvn/tmp/tmp-4-5-6"];
    for path in paths {
        s.write(path, b"abandoned");
    }
    crash(&s, &["gc"], "gc-sweep");
    let original = s.read(marker);
    for path in paths {
        s.write(path, b"reused");
    }
    s.write(marker, b"unrelated");
    assert_eq!(s.run(&["recover"]).status.code(), Some(4));
    assert_eq!(s.read(marker), b"unrelated");
    s.write(marker, &original);
    s.write(refs, b"independent");
    assert_eq!(s.run(&["recover"]).status.code(), Some(4));
    assert_eq!(s.read(marker), original);
    assert_eq!(s.read(refs), b"independent");
    s.remove(refs);
    for _ in 0..2 {
        s.ok(&["recover"]);
        assert!(!s.0.join(marker).exists());
        for path in paths {
            assert_eq!(s.read(path), b"reused");
        }
    }
    s.ok(&["gc"]);
    for path in paths {
        assert!(!s.0.join(path).exists());
    }
    s.ok(&["fsck"]);
}
