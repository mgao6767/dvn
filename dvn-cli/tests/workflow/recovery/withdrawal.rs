//! Ownership of working files moved aside while undoing an installation.
use super::*;

#[test]
fn only_a_prepared_addition_can_be_withdrawn_on_open() {
    for lose_marker in [false, true] {
        let s = two_versions();
        s.ok(&["rm", "--", "a"]);
        s.ok(&["commit", "-a", "-m", "remove a"]);
        edit_b_twice(&s);
        let head = s.read(".dvn/HEAD");
        crash(&s, &["checkout", "HEAD~1", "--", "a"], "install-0");
        assert_eq!(s.read(".dvn/transactions/active")[5], b'A');
        let marker = transaction(&s).join("prepared");
        if lose_marker {
            fs::remove_file(&marker).unwrap();
        }
        s.ok(&["status", "--short"]);
        s.ok(&["recover"]);
        assert_eq!(s.read(".dvn/HEAD"), head);
        if lose_marker {
            assert_eq!(s.read("a"), b"updated");
        } else {
            assert!(!s.0.join("a").exists());
        }
        assert!(!marker.parent().unwrap().exists());
        check_both_edits(&s);
        s.ok(&["fsck"]);
    }
}

#[test]
fn a_damaged_marker_does_not_authorize_withdrawing_an_addition() {
    let s = two_versions();
    s.ok(&["rm", "--", "a"]);
    s.ok(&["commit", "-a", "-m", "remove a"]);
    edit_b_twice(&s);
    let head = s.read(".dvn/HEAD");
    crash(&s, &["checkout", "HEAD~1", "--", "a"], "plan");
    s.write("a", b"updated");
    let journal = ".dvn/transactions/active";
    let plan = s.read(journal);
    let marker = transaction(&s).join("prepared");
    let blocked = || {
        let result = s.run(&["recover"]);
        assert!(
            s.0.join("a").exists(),
            "recovery withdrew an independent file"
        );
        assert_eq!(s.read("a"), b"updated");
        assert!(!result.status.success());
        assert_eq!(s.read(journal), plan);
        assert_eq!(s.read(".dvn/HEAD"), head);
    };
    fs::write(&marker, b"damaged").unwrap();
    blocked();
    assert_eq!(fs::read(&marker).unwrap(), b"damaged");
    fs::remove_file(&marker).unwrap();
    fs::create_dir(&marker).unwrap();
    blocked();
    fs::remove_dir(&marker).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(s.0.join("empty"), &marker).unwrap();
        blocked();
        s.write("empty", b"");
        blocked();
        fs::remove_file(&marker).unwrap();
    }
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"updated");
    check_both_edits(&s);
    s.ok(&["fsck"]);
}

#[test]
fn an_independent_file_can_match_the_intended_checkout() {
    for point in ["plan", "staged-0", "prepared"] {
        let s = two_versions();
        s.ok(&["rm", "--", "a"]);
        s.ok(&["commit", "-a", "-m", "remove a"]);
        edit_b_twice(&s);
        let head = s.read(".dvn/HEAD");
        crash(&s, &["checkout", "HEAD~1", "--", "a"], point);
        s.write("a", b"updated");
        for _ in 0..2 {
            s.ok(&["recover"]);
            assert_eq!(s.read("a"), b"updated", "{point}");
            assert_eq!(s.read(".dvn/HEAD"), head, "{point}");
        }
        check_both_edits(&s);
        s.ok(&["verify"]);
    }

    // The old file has moved, but the replacement is still in staging.
    let s = two_versions();
    crash(&s, &["checkout", "HEAD~1", "--", "a"], "backup-0");
    s.write("a", b"a");
    assert_eq!(s.run(&["recover"]).status.code(), Some(3));
    assert_eq!(s.read("a"), b"a");
    fs::rename(s.0.join("a"), s.0.join("draft")).unwrap();
    s.ok(&["recover"]);
    assert_eq!(s.read("draft"), b"a");
    assert_eq!(s.read("a"), b"updated");
    s.ok(&["verify"]);
}

#[test]
fn a_crash_during_withdrawal_does_not_repeat_the_move() {
    for added in [true, false] {
        let s = two_versions();
        if added {
            s.ok(&["rm", "--", "a"]);
            s.ok(&["commit", "-a", "-m", "remove a"]);
        }
        edit_b_twice(&s);
        let head = s.read(".dvn/HEAD");
        crash(&s, &["checkout", "HEAD~1", "--", "a"], "install-0");
        let target = s.read("a");
        crash(&s, &["recover"], "withdraw-0");
        assert!(!s.0.join("a").exists());
        s.write("a", &target);
        if !added {
            assert_eq!(s.run(&["recover"]).status.code(), Some(3));
            fs::rename(s.0.join("a"), s.0.join("draft")).unwrap();
        }
        for _ in 0..2 {
            s.ok(&["recover"]);
            assert_eq!(s.read(if added { "a" } else { "draft" }), target);
            if !added {
                assert_eq!(s.read("a"), b"updated");
            }
            assert_eq!(s.read(".dvn/HEAD"), head);
            assert_eq!(
                fs::read_dir(s.0.join(".dvn/transactions")).unwrap().count(),
                0
            );
        }
        check_both_edits(&s);
        s.ok(&["verify"]);
    }
}

#[test]
fn retrying_rollback_keeps_a_file_recreated_after_withdrawal() {
    let s = two_versions();
    s.ok(&["rm", "--", "b"]);
    s.ok(&["commit", "-a", "-m", "remove b"]);
    let head = s.read(".dvn/HEAD");
    crash(&s, &["checkout", "HEAD~2", "--", "."], "install-1");
    assert_eq!(s.read("b"), b"b");
    s.write("a", b"later");
    assert_eq!(s.run(&["recover"]).status.code(), Some(3));
    assert!(!s.0.join("b").exists());
    fs::rename(s.0.join("a"), s.0.join("draft")).unwrap();
    s.write("b", b"b");
    for _ in 0..2 {
        s.ok(&["recover"]);
        assert_eq!(s.read("draft"), b"later");
        assert_eq!(s.read("a"), b"updated");
        assert_eq!(s.read("b"), b"b");
        assert_eq!(s.read(".dvn/HEAD"), head);
    }
    s.ok(&["verify"]);
}

#[test]
fn rollback_remembers_a_withdrawal_after_returning_the_backup() {
    let s = two_versions();
    crash(&s, &["checkout", "HEAD~1", "--", "a"], "install-0");
    let dir = transaction(&s);
    assert!(!dir.join("prepared").exists());
    crash(&s, &["recover"], "withdrawing");
    assert_eq!(s.read("a"), b"a");
    crash(&s, &["recover"], "returned-0");
    assert_eq!(s.read("a"), b"updated");
    let target = dir.join("new-0");
    fs::write(&target, b"late edit").unwrap();
    for _ in 0..2 {
        assert_eq!(s.run(&["recover"]).status.code(), Some(3));
        assert_eq!(fs::read(&target).unwrap(), b"late edit");
        assert_eq!(s.read("a"), b"updated");
    }
    fs::rename(target, s.0.join("rescued")).unwrap();
    s.ok(&["recover"]);
    assert_eq!(s.read("rescued"), b"late edit");
    assert!(!dir.exists());
}

#[test]
fn rescuing_a_withdrawn_addition_does_not_remove_a_matching_new_file() {
    let s = two_versions();
    s.ok(&["rm", "a"]);
    s.ok(&["commit", "-m", "removed"]);
    let head = s.read(".dvn/HEAD");
    crash(&s, &["checkout", "HEAD~1", "--", "a"], "install-0");
    let contents = s.read("a");
    crash(&s, &["recover"], "withdraw-0");
    // An editor writes through the old handle, and an independent file
    // with the exact checkout bytes appears at the working path.
    let dir = transaction(&s);
    let target = dir.join("new-0");
    fs::write(&target, b"late edit").unwrap();
    s.write("a", &contents);
    crash(&s, &["recover"], "withdrawn");
    assert!(!dir.join("prepared").exists());
    assert!(dir.join("withdrawing").exists());
    for _ in 0..2 {
        assert_eq!(s.run(&["recover"]).status.code(), Some(3));
        assert_eq!(fs::read(&target).unwrap(), b"late edit");
        assert_eq!(s.read("a"), contents);
    }
    // Follow the recovery advice. The missing new-0 cannot by itself
    // prove that the addition still needs to be withdrawn.
    fs::rename(target, s.0.join("rescued")).unwrap();
    for _ in 0..2 {
        s.ok(&["recover"]);
        assert_eq!(s.read("a"), contents);
        assert_eq!(s.read("rescued"), b"late edit");
        assert_eq!(s.read(".dvn/HEAD"), head);
    }
    assert!(!dir.exists());
}

#[test]
fn rollback_does_not_discard_an_edit_through_an_open_handle() {
    use std::io::Write;
    for added in [false, true] {
        let s = two_versions();
        if added {
            s.ok(&["rm", "a"]);
            s.ok(&["commit", "-m", "removed"]);
        }
        let head = s.read(".dvn/HEAD");
        crash(&s, &["checkout", "HEAD~1", "--", "a"], "install-0");
        // Unix permits a writer to keep the original handle during a scan.
        // Windows denies that sharing mode, so reproduce the late write
        // directly against the same file after its rename.
        #[cfg(unix)]
        let mut file = fs::OpenOptions::new()
            .append(true)
            .open(s.0.join("a"))
            .unwrap();
        crash(&s, &["recover"], "withdraw-0");
        let target = transaction(&s).join("new-0");
        #[cfg(windows)]
        let mut file = fs::OpenOptions::new().append(true).open(&target).unwrap();
        file.write_all(b" later edit").unwrap();
        drop(file);
        let saved = fs::read(&target).unwrap();
        let out = s.run(&["recover"]);
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("new-0"));
        assert!(s.0.join(".dvn/transactions/active").exists());
        fs::rename(&target, s.0.join("rescued")).unwrap();
        s.ok(&["recover"]);
        s.ok(&["recover"]);
        assert_eq!(s.read("rescued"), saved);
        assert_eq!(s.read(".dvn/HEAD"), head);
        if added {
            assert!(!s.0.join("a").exists());
        } else {
            assert_eq!(s.read("a"), b"updated");
        }
    }
}
