use super::*;

/// Damage the first chunk of the pack with this many bytes of payload.
pub(super) fn damage_pack(s: &Sandbox, chunks: u64, bytes: u64) {
    use std::io::{Read, Seek, SeekFrom, Write};
    let pack = fs::read_dir(s.0.join(".dvn/packs"))
        .unwrap()
        .map(Result::unwrap)
        .find(|e| {
            e.path().extension().is_some_and(|v| v == "pack")
                && e.metadata().unwrap().len() == 8 + 36 * chunks + bytes + 48
        })
        .unwrap();
    let mut f = fs::File::options()
        .read(true)
        .write(true)
        .open(pack.path())
        .unwrap();
    f.seek(SeekFrom::Start(44)).unwrap();
    let mut byte = [0];
    f.read_exact(&mut byte).unwrap();
    f.seek(SeekFrom::Start(44)).unwrap();
    f.write_all(&[byte[0] ^ 1]).unwrap();
}

#[test]
fn fsck_names_a_damaged_file_before_the_first_commit() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("a", b"only staged");
    s.ok(&["add", "a"]);
    damage_pack(&s, 1, 11);
    let out = s.run(&["fsck"]);
    assert_eq!(out.status.code(), Some(4));
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(said.contains("1 version of a file"), "{said}");
    assert!(said.contains(":index  a"), "{said}");
}

#[test]
fn fsck_reports_distinct_staged_and_committed_versions() {
    let s = two_versions();
    s.write("a", b"only staged");
    s.ok(&["add", "a"]);
    damage_pack(&s, 1, 11);
    damage_pack(&s, 1, 7);
    let out = s.run(&["verify", "--json"]);
    assert_eq!(out.status.code(), Some(4));
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(said.contains(r#""damaged":3"#), "{said}");
    assert!(said.contains(r#""path":"a","commit":":index""#), "{said}");
    assert_eq!(said.matches(r#""path":"a""#).count(), 2, "{said}");
    assert_eq!(said.matches(r#""path":"b""#).count(), 1, "{said}");
}

#[test]
fn fsck_repairs_only_from_matching_bytes() {
    for profile in ["fixed", "cdc"] {
        for storage in ["raw", "compact"] {
            let s = Sandbox::new();
            s.ok(&["init", "--profile", profile, "--storage", storage]);
            s.write("a", b"original");
            s.ok(&["add", "a"]);
            s.ok(&["commit", "-m", "first"]);
            let head = s.read(".dvn/HEAD");
            damage_pack(&s, 1, 8);
            s.write("a", b"modified");
            assert_eq!(s.run(&["fsck", "--repair"]).status.code(), Some(4));
            assert_eq!(s.read("a"), b"modified");
            assert_eq!(s.run(&["fsck"]).status.code(), Some(4));
            s.write("a", b"original");
            assert_eq!(s.run(&["fsck"]).status.code(), Some(4));
            s.ok(&["fsck", "--repair"]);
            s.ok(&["fsck"]);
            s.ok(&["fsck", "--repair"]);
            assert_eq!(s.read(".dvn/HEAD"), head);
            assert_eq!(s.read("a"), b"original");
            assert_eq!(
                s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
                "original"
            );
        }
    }
}

#[test]
fn fsck_repairs_a_compressed_staged_file() {
    let s = Sandbox::new();
    s.ok(&["init", "--storage", "compact"]);
    let bytes = vec![0; 65536];
    s.write("a", &bytes);
    s.ok(&["add", "a"]);
    let head = s.read(".dvn/HEAD");
    damage_pack(&s, 1, 1);
    s.ok(&["verify", "--repair", "--json"]);
    assert_eq!(s.read(".dvn/HEAD"), head);
    s.ok(&["commit", "-m", "first"]);
    s.ok(&["fsck"]);
    assert_eq!(s.read("a"), bytes);
}

#[test]
fn fsck_restores_a_table_stored_by_columns() {
    let s = Sandbox::new();
    s.ok(&["init", "--storage", "compact", "--profile", "fixed"]);
    let csv = format!("column,measure\n{}", "0102,1119289\n".repeat(14000));
    s.write("a.csv", csv.as_bytes());
    s.ok(&["add", "a.csv"]);
    let (name, size) = pack_list(&s)
        .into_iter()
        .find(|(p, _)| p.to_string_lossy().ends_with(".pack"))
        .unwrap();
    assert!(size < 1024);
    let pack = s.0.join(".dvn/packs").join(name);
    let original = fs::read(&pack).unwrap();
    damage_pack(&s, 1, size - 8 - 36 - 48);
    s.ok(&["fsck", "--repair"]);
    assert_eq!(fs::read(&pack).unwrap(), original);
    s.ok(&["fsck"]);
}

#[test]
fn fsck_can_repair_a_chunk_beside_uncommitted_edits() {
    let s = Sandbox::new();
    s.ok(&["init", "--storage", "raw", "--profile", "fixed"]);
    let original = noise(57, 300_000);
    s.write("a", &original);
    s.ok(&["add", "a"]);
    s.ok(&["commit", "-m", "first"]);
    damage_pack(&s, 2, original.len() as u64);
    let mut edited = original.clone();
    edited[290_000] ^= 1;
    s.write("a", &edited);
    s.ok(&["fsck", "--repair"]);
    assert_eq!(s.read("a"), edited);
    let out = s.run(&["checkout", "HEAD", "--output", "-", "--", "a"]);
    assert!(out.status.success());
    assert!(out.stdout == original);
}

#[test]
fn fsck_can_rebuild_a_patch_from_its_base() {
    let s = Sandbox::new();
    s.ok(&["init", "--storage", "compact", "--profile", "fixed"]);
    let mut bytes = noise(53, 100_000);
    s.write("a", &bytes);
    s.ok(&["add", "a"]);
    s.ok(&["commit", "-m", "first"]);
    bytes[300] ^= 1;
    s.write("a", &bytes);
    s.ok(&["commit", "-am", "second"]);
    let pack = fs::read_dir(s.0.join(".dvn/packs"))
        .unwrap()
        .map(Result::unwrap)
        .find(|e| {
            e.path().extension().is_some_and(|v| v == "pack") && e.metadata().unwrap().len() < 200
        })
        .unwrap()
        .path();
    let original = fs::read(&pack).unwrap();
    let mut damaged = original.clone();
    damaged[original.len() - 49] ^= 1;
    fs::write(&pack, damaged).unwrap();
    assert_eq!(s.run(&["fsck"]).status.code(), Some(4));
    s.ok(&["fsck", "--repair"]);
    assert_eq!(fs::read(&pack).unwrap(), original);
    s.ok(&["fsck"]);
}

#[test]
fn an_interrupted_repair_can_be_repeated() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    for (path, bytes) in [("a", "first"), ("b", "second")] {
        s.write(path, bytes.as_bytes());
        s.ok(&["add", path]);
        s.ok(&["commit", "-m", path]);
        damage_pack(&s, 1, bytes.len() as u64);
    }
    let head = s.read(".dvn/HEAD");
    crash(&s, &["fsck", "--repair"], "repair-renamed");
    let out = s.run(&["fsck", "--json"]);
    assert_eq!(out.status.code(), Some(4));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains(r#""damaged":1"#)
    );
    s.ok(&["fsck", "--repair"]);
    s.ok(&["fsck"]);
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(s.read("a"), b"first");
    assert_eq!(s.read("b"), b"second");
}

#[test]
fn fsck_checks_the_whole_repair_before_installing_any_pack() {
    let s = two_versions();
    damage_pack(&s, 1, 7);
    damage_pack(&s, 2, 2);
    // The working files only hold the latest version.
    let head = s.read(".dvn/HEAD");
    assert_eq!(s.run(&["fsck", "--repair"]).status.code(), Some(4));
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(
        s.run(&["checkout", "HEAD", "--output", "-", "--", "a"])
            .status
            .code(),
        Some(4)
    );
    assert_eq!(fs::read_dir(s.0.join(".dvn/tmp")).unwrap().count(), 0);
    damage_pack(&s, 2, 2);
    s.ok(&["fsck", "--repair"]);
    s.ok(&["fsck"]);
    assert_eq!(s.read(".dvn/HEAD"), head);
}

#[test]
fn corrupt_payload_is_reported_and_never_installed() {
    let s = two_versions();
    damage_pack(&s, 2, 2);
    // The summary needs no content. Rows are read from it, so they find the damage.
    assert!(
        s.ok(&["diff", "--stat", "HEAD~1", "HEAD"])
            .contains("modified")
    );
    assert_eq!(s.run(&["diff", "HEAD~1", "HEAD"]).status.code(), Some(4));
    assert_eq!(s.run(&["verify"]).status.code(), Some(4));
    assert_eq!(
        s.run(&["checkout", "HEAD~1", "--", "."]).status.code(),
        Some(4)
    );
    assert_eq!(s.read("a"), b"updated");
    assert_eq!(
        s.run(&["checkout", "HEAD~1", "--output", "export", "--", "a"])
            .status
            .code(),
        Some(4)
    );
    assert!(!s.0.join("export").exists());
}

#[test]
fn add_and_commit_refuse_to_reuse_a_damaged_chunk() {
    for profile in ["fixed", "cdc"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        s.write("a", b"first");
        s.ok(&["add", "a"]);
        s.ok(&["commit", "-m", "first"]);
        s.write("a", b"second");
        s.ok(&["commit", "-am", "second"]);
        s.write("a", b"first");
        damage_pack(&s, 1, 5);
        let head = s.read(".dvn/HEAD");
        for args in [
            &["add", "a"][..],
            &["commit", "-am", "third"],
            &["commit", "-m", "third", "--", "a"],
        ] {
            let out = s.run(args);
            assert_eq!(out.status.code(), Some(4), "{profile} {args:?}: {out:?}");
            assert_eq!(s.read(".dvn/HEAD"), head);
            assert_eq!(s.read("a"), b"first");
        }
        // A path outside the selection does not stand in the way.
        s.write("b", b"another file");
        s.ok(&["add", "b"]);
        s.ok(&["commit", "-m", "just b"]);
        assert_eq!(
            s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
            "second"
        );
        damage_pack(&s, 1, 5);
        s.ok(&["commit", "-am", "third"]);
        s.ok(&["verify"]);
    }
}

#[test]
fn an_unchanged_file_is_checked_if_the_command_takes_it() {
    let s = two_versions();
    damage_pack(&s, 1, 7);
    let head = s.read(".dvn/HEAD");
    for args in [&["add", "a", "b"][..], &["commit", "-am", "again"]] {
        let out = s.run(args);
        assert_eq!(out.status.code(), Some(4), "{out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
    }
    // A commit of just the index does not read a or b.
    s.write("c", b"another file");
    s.ok(&["add", "c"]);
    s.ok(&["commit", "-m", "just c"]);
    damage_pack(&s, 1, 7);
    s.ok(&["verify"]);
}

#[test]
fn a_staged_commit_checks_the_saved_bytes_again() {
    let s = two_versions();
    s.write("a", b"only staged");
    s.ok(&["add", "a"]);
    let head = s.read(".dvn/HEAD");
    damage_pack(&s, 1, 11);
    assert_eq!(s.run(&["add", "a"]).status.code(), Some(4));
    s.write("a", b"later edit");
    let out = s.run(&["commit", "-m", "third"]);
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    assert_eq!(s.read(".dvn/HEAD"), head);
    damage_pack(&s, 1, 11);
    s.ok(&["commit", "-m", "third"]);
    assert_eq!(
        s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
        "only staged"
    );
    assert_eq!(s.read("a"), b"later edit");
}

#[test]
fn a_stash_must_be_readable_before_the_working_files_go() {
    for profile in ["fixed", "cdc"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        s.write("a", b"first");
        s.ok(&["add", "a"]);
        s.ok(&["commit", "-m", "first"]);
        s.write("a", b"second");
        s.ok(&["commit", "-am", "second"]);
        // The stash reuses an old chunk, and writes a new one as well.
        s.write("a", b"first");
        s.write("b", b"staged");
        s.ok(&["add", "b"]);
        s.write("b", b"edited");
        s.write("c", b"untracked");
        damage_pack(&s, 1, 5);
        let head = s.read(".dvn/HEAD");
        let out = s.run(&["stash", "push", "-u"]);
        assert_eq!(out.status.code(), Some(4), "{out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(s.read("a"), b"first");
        assert_eq!(s.read("b"), b"edited");
        assert_eq!(s.read("c"), b"untracked");
        assert!(s.ok(&["stash", "list"]).trim().is_empty());
        // What is sound can still be stashed on its own.
        s.ok(&["stash", "push", "-u", "b", "c"]);
        s.ok(&["stash", "pop", "--index"]);
        assert_eq!(s.read("b"), b"edited");
        assert_eq!(s.read("c"), b"untracked");
        s.ok(&["restore", "b"]);
        assert_eq!(s.read("b"), b"staged");
    }
}

#[test]
fn an_unreadable_index_cannot_be_put_aside_in_a_stash() {
    let s = two_versions();
    s.write("a", b"only staged");
    s.ok(&["add", "a"]);
    s.write("a", b"updated");
    damage_pack(&s, 1, 11);
    let head = s.read(".dvn/HEAD");
    let out = s.run(&["stash", "push", "a"]);
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(s.read("a"), b"updated");
    assert!(s.ok(&["stash", "list"]).trim().is_empty());
}

#[test]
fn an_unreadable_commit_cannot_replace_the_working_copy() {
    for args in [
        &["checkout", "HEAD~1", "--", "."][..],
        &["switch", "first"],
        &["revert", "HEAD"],
        &["rm", "a", "b"],
    ] {
        let s = two_versions();
        s.ok(&["branch", "first", "HEAD~1"]);
        damage_pack(&s, 1, 7);
        let head = s.read(".dvn/HEAD");
        let out = s.run(args);
        assert_eq!(out.status.code(), Some(4), "{args:?}: {out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert!(!s.0.join(".dvn/transactions/active").exists());
        for p in ["a", "b"] {
            assert_eq!(s.read(p), b"updated");
        }
        s.ok(&["rm", "--cached", "a"]);
        assert_eq!(s.read("a"), b"updated");
    }
}
