//! Only a verified original can replace a working file during rollback.
use super::*;

fn move_backup(s: &Sandbox) -> PathBuf {
    let backup = transaction(s).join("old-0");
    fs::rename(&backup, s.0.join("saved")).unwrap();
    backup
}

#[test]
fn a_changed_backup_is_neither_returned_nor_discarded() {
    for point in ["install-0", "returning-0", "after-head"] {
        let s = two_versions();
        let returning = point == "returning-0";
        let stop = if returning { "install-0" } else { point };
        crash(&s, &["checkout", "HEAD~1", "--", "a"], stop);
        let head = s.read(".dvn/HEAD");
        let dir = transaction(&s);
        let backup = dir.join("old-0");
        // A writer may change the original even after recovery has
        // checked it and withdrawn the installed copy.
        let child = returning.then(|| pause(&s, &["recover"], point));
        fs::write(&backup, b"changed").unwrap();
        let out = match child {
            Some(child) => resume(child),
            None => s.run(&["recover"]),
        };
        assert_eq!(out.status.code(), Some(3), "{point}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("old-0"));
        assert_eq!(fs::read(&backup).unwrap(), b"changed");
        assert!(s.0.join(".dvn/transactions/active").exists());
        if returning {
            assert!(!s.0.join("a").exists());
            assert_eq!(fs::read(dir.join("new-0")).unwrap(), b"a");
        } else {
            assert_eq!(s.read("a"), b"a");
        }
        fs::rename(backup, s.0.join("rescued")).unwrap();
        s.ok(&["recover"]);
        s.ok(&["recover"]);
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(s.read("rescued"), b"changed");
        assert_eq!(
            s.read("a"),
            if point == "after-head" {
                &b"a"[..]
            } else {
                b"updated"
            }
        );
    }
}

#[test]
fn a_missing_backup_is_rebuilt_from_the_index_or_head() {
    for point in ["backup-0", "install-0"] {
        for staged in [false, true] {
            let s = two_versions();
            if staged {
                s.write("a", b"staged");
                s.ok(&["add", "a"]);
            }
            let head = s.read(".dvn/HEAD");
            let original = s.read("a");
            crash(&s, &["checkout", "--force", "HEAD~1", "--", "a"], point);
            move_backup(&s);
            s.ok(&["recover"]);
            s.ok(&["recover"]);
            assert_eq!(s.read("a"), original);
            assert_eq!(s.read(".dvn/HEAD"), head);
        }
    }
}

#[test]
fn rebuilding_a_backup_can_be_retried_without_losing_new_edits() {
    let s = two_versions();
    crash(&s, &["checkout", "HEAD~1", "--", "a"], "install-0");
    move_backup(&s);
    crash(&s, &["recover"], "rebuilt");
    crash(&s, &["recover"], "recovered-backup-0");
    s.write("a", b"later edit");
    assert_eq!(s.run(&["recover"]).status.code(), Some(3));
    fs::rename(s.0.join("a"), s.0.join("draft")).unwrap();
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"updated");
    assert_eq!(s.read("draft"), b"later edit");
}

#[test]
fn an_original_returned_during_reconstruction_supersedes_the_partial_copy() {
    let s = two_versions();
    crash(&s, &["checkout", "HEAD~1", "--", "a"], "install-0");
    let backup = move_backup(&s);
    crash(&s, &["recover"], "rebuilt");
    fs::rename(s.0.join("saved"), backup).unwrap();
    crash(&s, &["recover"], "returned-0");
    s.write("a", b"later edit");
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"later edit");
    assert_eq!(
        fs::read_dir(s.0.join(".dvn/transactions")).unwrap().count(),
        0
    );
}

#[test]
fn rollback_keeps_accounting_for_a_draft_until_it_is_back() {
    let s = two_versions();
    s.write("a", b"draft");
    crash(
        &s,
        &["restore", "--source", "HEAD~1", "--", "a"],
        "install-0",
    );
    crash(&s, &["recover"], "returning-0");
    let backup = move_backup(&s);
    assert_eq!(s.run(&["recover"]).status.code(), Some(3));
    fs::rename(s.0.join("saved"), backup).unwrap();
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"draft");
}

#[test]
fn rollback_remembers_a_verified_original_across_an_earlier_conflict() {
    let s = two_versions();
    edit_b_twice(&s);
    let head = s.read(".dvn/HEAD");
    crash(
        &s,
        &["restore", "--source", "HEAD~1", "--", "."],
        "moving-1",
    );
    // The intent to move b is durable, but its draft never left the worktree.
    s.write("a", b"independent");
    assert_eq!(s.run(&["recover"]).status.code(), Some(3));
    assert_eq!(s.read("b"), b"later");
    s.write("b", b"edited again");
    fs::rename(s.0.join("a"), s.0.join("rescued")).unwrap();
    for _ in 0..2 {
        s.ok(&["recover"]);
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(s.read("a"), b"updated");
        assert_eq!(s.read("rescued"), b"independent");
        assert_eq!(s.read("b"), b"edited again");
    }
    s.ok(&["restore", "b"]);
    assert_eq!(s.read("b"), b"staged");
}

#[test]
fn rollback_respects_a_later_deletion_of_a_verified_original() {
    let s = two_versions();
    s.write("b", b"staged");
    s.ok(&["add", "b"]);
    let head = s.read(".dvn/HEAD");
    crash(&s, &["rm", "--force", "a", "b"], "moving-1");
    s.write("a", b"independent");
    assert_eq!(s.run(&["recover"]).status.code(), Some(3));
    assert_eq!(s.read("b"), b"staged");
    s.remove("b");
    fs::rename(s.0.join("a"), s.0.join("rescued")).unwrap();
    for _ in 0..2 {
        s.ok(&["recover"]);
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(s.read("a"), b"updated");
        assert_eq!(s.read("rescued"), b"independent");
        assert!(!s.0.join("b").exists());
    }
    s.ok(&["restore", "b"]);
    assert_eq!(s.read("b"), b"staged");
}

#[test]
fn a_missing_draft_backup_keeps_recovery_pending() {
    for point in ["backup-0", "install-0"] {
        let s = two_versions();
        s.write("a", b"only draft");
        crash(&s, &["checkout", "--force", "HEAD~1", "--", "a"], point);
        let transactions = s.0.join(".dvn/transactions");
        let backup = move_backup(&s);
        let moved = s.0.join("saved");
        assert_eq!(s.run(&["recover"]).status.code(), Some(3));
        assert!(transactions.join("active").exists());
        fs::rename(moved, backup).unwrap();
        s.ok(&["recover"]);
        assert_eq!(s.read("a"), b"only draft");
        s.ok(&["fsck"]);
    }
}

#[test]
fn unexpected_external_edit_during_recovery_preserves_backups() {
    let s = two_versions();
    crash(&s, &["checkout", "HEAD~1", "--", "."], "install-0");
    s.write("a", b"external");
    assert_eq!(s.run(&["recover"]).status.code(), Some(3));
    assert_eq!(s.read("a"), b"external");
    let journal_dir = transaction(&s);
    assert_eq!(fs::read(journal_dir.join("old-0")).unwrap(), b"updated");
    s.remove("a");
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"updated");
}
