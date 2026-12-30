use super::*;

#[test]
fn commands_that_only_read_can_share_the_repository() {
    use std::{sync::mpsc, time::Duration};

    let s = two_versions();
    s.ok(&["remote", "add", "origin", "../elsewhere"]);
    let reader = dvn_core::Repo::open(&s.0, false).unwrap();
    // A command that mistakenly asks for a writer would wait for us
    // forever. Release the reader before joining the worker in that case.
    std::thread::scope(|scope| {
        let (send, receive) = mpsc::channel();
        let s = &s;
        scope.spawn(move || {
            for args in [
                &["status", "--short"][..],
                &["branch"],
                &["tag", "--list"],
                &["remote"],
                &["remote", "get-url", "origin"],
                &["config", "--list"],
                &["stash", "list"],
                &["reflog"],
                &["log", "--oneline"],
                &["diff", "HEAD~1", "HEAD"],
                &["gc", "--dry-run"],
                &["fsck"],
            ] {
                s.ok(args);
            }
            assert_eq!(
                s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
                "updated"
            );
            send.send(()).unwrap();
        });
        let result = receive.recv_timeout(Duration::from_secs(30));
        drop(reader);
        result.expect("read commands should finish while another reader holds the lock");
    });
}

#[test]
fn a_reader_and_a_second_writer_wait_for_a_restore_to_publish() {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
        time::Duration,
    };

    for point in ["install-0", "before-head", "after-head"] {
        let s = two_versions();
        let head = s.read(".dvn/HEAD");
        let mut writer = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(["revert", "HEAD"])
            .current_dir(&s.0)
            .env("DVN_TEST_STOP", point)
            .env("DVN_TEST_WAIT", "1")
            .stdin(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(writer.stderr.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready.trim(), point);
        for writable in [false, true] {
            let mut options = dvn_core::OpenOptions::default();
            options.wait = Some(Duration::ZERO);
            options.writable = writable;
            let error = dvn_core::Repo::open_by(&s.0, &options).err().unwrap();
            assert_eq!(error.name, "repository-busy");
        }
        drop(writer.stdin.take());
        assert_eq!(writer.wait().unwrap().code(), Some(86));
        let published = point == "after-head";
        assert_eq!(s.read(".dvn/HEAD") != head, published);
        s.write("a", b"independent edit");
        if !published {
            assert_eq!(s.run(&["recover"]).status.code(), Some(3));
            assert_eq!(s.read("a"), b"independent edit");
            fs::rename(s.0.join("a"), s.0.join("draft")).unwrap();
        }
        for _ in 0..2 {
            s.ok(&["recover"]);
            if published {
                assert_eq!(s.read("a"), b"independent edit");
                assert_eq!(s.read("b"), b"b");
            } else {
                assert_eq!(s.read("draft"), b"independent edit");
                assert_eq!(s.read("a"), b"updated");
                assert_eq!(s.read("b"), b"updated");
            }
        }
        s.ok(&["verify"]);
    }
}

#[cfg(unix)]
fn without_exclusive_rename(s: &Sandbox, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
    command
        .current_dir(&s.0)
        .args(args)
        .env("DVN_TEST_IO", "exclusive-rename");
    command
}

#[cfg(unix)]
#[test]
fn a_checkout_without_exclusive_rename_leaves_both_names_alone() {
    let s = two_versions();
    let head = s.read(".dvn/HEAD");
    for missing in [false, true] {
        if missing {
            fs::remove_file(s.0.join("a")).unwrap();
        }
        let args = ["restore", "--source", "HEAD~1", "--", "a"];
        let out = without_exclusive_rename(&s, &args).output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("exclusive rename"));
        if missing {
            assert!(!s.0.join("a").exists());
            s.write("a", b"independent");
        }
        for _ in 0..2 {
            s.ok(&["recover"]);
        }
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(s.read("b"), b"updated");
        if missing {
            assert_eq!(s.read("a"), b"independent");
        } else {
            assert_eq!(s.read("a"), b"updated");
        }
    }
    s.ok(&["restore", "a"]);
    assert_eq!(s.read("a"), b"updated");
    s.ok(&["fsck"]);
}

#[cfg(unix)]
#[test]
fn publishing_a_private_file_without_exclusive_rename_can_be_retried() {
    let s = two_versions();
    let head = s.read(".dvn/HEAD");
    s.write("c", b"new data");
    let add = ["add", "c"];
    let stopped = without_exclusive_rename(&s, &add)
        .env("DVN_TEST_STOP", "linked-file")
        .output()
        .unwrap();
    assert_eq!(stopped.status.code(), Some(86));
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(s.read("c"), b"new data");
    let out = without_exclusive_rename(&s, &add).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    s.ok(&["commit", "-m", "new"]);
    let export = ["checkout", "HEAD", "--output", "copy", "--", "c"];
    let out = without_exclusive_rename(&s, &export).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(s.read("copy"), b"new data");
    s.write("copy", b"independent");
    let out = without_exclusive_rename(&s, &export).output().unwrap();
    assert!(!out.status.success());
    assert_eq!(s.read("copy"), b"independent");
    s.ok(&["fsck"]);
}

// A checkout of a must preserve both versions of b, including on retry.
fn edit_b_twice(s: &Sandbox) {
    s.write("b", b"staged");
    s.ok(&["add", "b"]);
    s.write("b", b"later");
}

fn check_both_edits(s: &Sandbox) {
    assert_eq!(s.read("b"), b"later");
    s.ok(&["restore", "b"]);
    assert_eq!(s.read("b"), b"staged");
}

#[test]
fn restoring_an_unchanged_file_keeps_the_published_state() {
    let s = two_versions();
    edit_b_twice(&s);
    let head = s.read(".dvn/HEAD");
    let restore = ["restore", "--", "a"];
    s.ok(&restore);
    assert_eq!(s.read(".dvn/HEAD"), head);
    crash(&s, &restore, "unchanged-restore");
    s.ok(&["recover"]);
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(s.read("a"), b"updated");
    check_both_edits(&s);
    s.ok(&["fsck"]);
}

#[test]
fn matching_working_bytes_can_still_leave_an_index_change_to_publish() {
    for point in ["before-head", "after-head"] {
        let s = two_versions();
        s.write("a", b"staged");
        s.ok(&["add", "a"]);
        s.write("a", b"updated");
        let head = s.read(".dvn/HEAD");
        let restore = ["restore", "-SW", "--", "a"];
        crash(&s, &restore, point);
        s.ok(&["recover"]);
        assert_eq!(s.read(".dvn/HEAD") == head, point == "before-head");
        assert_eq!(s.read("a"), b"updated");
        s.ok(&["restore", "a"]);
        if point == "before-head" {
            assert_eq!(s.read("a"), b"staged");
            s.write("a", b"updated");
        } else {
            assert_eq!(s.read("a"), b"updated");
        }
        s.ok(&restore);
        let done = s.read(".dvn/HEAD");
        s.ok(&restore);
        assert_eq!(s.read(".dvn/HEAD"), done);
        assert_eq!(s.ok(&["status", "--short"]), "");
        s.ok(&["fsck"]);
    }
}

#[test]
fn interrupted_multifile_restore_converges_on_published_generation() {
    for point in [
        "plan",
        "staged-0",
        "staged-1",
        "backup-0",
        "install-0",
        "backup-1",
        "install-1",
        "before-head",
        "after-head",
    ] {
        let s = two_versions();
        let head = s.read(".dvn/HEAD");
        s.write("untouched", b"mine");
        crash(&s, &["revert", "HEAD"], point);
        for _ in 0..2 {
            s.ok(&["recover"]);
        }
        let published = point == "after-head";
        assert_eq!(s.read(".dvn/HEAD") == head, !published);
        for p in ["a", "b"] {
            assert_eq!(
                s.read(p),
                if published { p.as_bytes() } else { b"updated" },
                "{point} {p}"
            );
        }
        assert_eq!(s.read("untouched"), b"mine");
        s.ok(&["verify"]);
    }
}

#[test]
fn an_interrupted_rm_keeps_the_files_and_index_together() {
    for point in ["plan", "backup-0", "backup-1", "before-head", "after-head"] {
        let s = two_versions();
        s.write("c", b"staged");
        s.ok(&["add", "c"]);
        let head = s.read(".dvn/HEAD");
        crash(&s, &["rm", "a", "b"], point);
        s.ok(&["recover"]);
        s.ok(&["recover"]);
        let published = point == "after-head";
        assert_eq!(s.read(".dvn/HEAD") != head, published, "{point}");
        for p in ["a", "b"] {
            if published {
                assert!(!s.0.join(p).exists(), "{point} {p}");
            } else {
                assert_eq!(s.read(p), b"updated", "{point} {p}");
            }
        }
        s.ok(&["commit", "-m", "what stayed staged"]);
        assert_eq!(
            s.ok(&["checkout", "HEAD", "--output", "-", "--", "c"]),
            "staged"
        );
        let out = s.run(&["checkout", "HEAD", "--output", "-", "--", "a"]);
        assert_eq!(out.status.success(), !published, "{point}");
        s.ok(&["verify"]);
    }
}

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
        let marker = fs::read_dir(s.0.join(".dvn/transactions"))
            .unwrap()
            .map(|e| e.unwrap().path().join("prepared"))
            .find(|p| p.is_file())
            .unwrap();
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
    let marker = fs::read_dir(s.0.join(".dvn/transactions"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.is_dir())
        .unwrap()
        .join("prepared");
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
fn unexpected_external_edit_during_recovery_preserves_backups() {
    let s = two_versions();
    crash(&s, &["checkout", "HEAD~1", "--", "."], "install-0");
    s.write("a", b"external");
    assert_eq!(s.run(&["recover"]).status.code(), Some(3));
    assert_eq!(s.read("a"), b"external");
    let journal_dir = fs::read_dir(s.0.join(".dvn/transactions"))
        .unwrap()
        .map(Result::unwrap)
        .find(|e| e.file_type().unwrap().is_dir())
        .unwrap()
        .path();
    assert_eq!(fs::read(journal_dir.join("old-0")).unwrap(), b"updated");
    s.remove("a");
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"updated");
}

#[test]
fn published_checkout_recovers_after_later_edits() {
    for edit in ["edit", "delete"] {
        for writer in [true, false] {
            let s = two_versions();
            crash(&s, &["checkout", "HEAD~1", "--", "."], "after-head");
            match edit {
                "edit" => s.write("a", b"later edit"),
                _ => s.remove("a"),
            }
            if writer {
                s.ok(&["recover"]);
            }
            assert!(s.ok(&["log"]).contains("second"));
            assert!(!s.0.join(".dvn/transactions/active").exists());
            assert_eq!(
                fs::read_dir(s.0.join(".dvn/transactions")).unwrap().count(),
                0
            );
            match edit {
                "edit" => assert_eq!(s.read("a"), b"later edit"),
                _ => assert!(!s.0.join("a").exists()),
            }
            assert_eq!(s.read("b"), b"b");
            s.ok(&["checkout", "HEAD", "--output", "out", "--", "a"]);
            assert_eq!(s.read("out"), b"updated");
            s.ok(&["verify"]);
        }
    }
}

#[test]
fn edits_before_any_rename_do_not_block_recovery() {
    for point in ["plan", "staged-0", "staged-1"] {
        let s = two_versions();
        let head = s.read(".dvn/HEAD");
        crash(&s, &["checkout", "HEAD~1", "--", "."], point);
        s.write("a", b"later edit");
        s.remove("b");
        s.ok(&["recover"]);
        assert_eq!(s.read("a"), b"later edit");
        assert!(!s.0.join("b").exists());
        assert_eq!(s.read(".dvn/HEAD"), head);
        s.ok(&["checkout", "--force", "HEAD", "--", "."]);
        assert_eq!(s.read("a"), b"updated");
        assert_eq!(s.read("b"), b"updated");
    }
    // Deleting a whole directory leaves nothing in the way of putting files back.
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("dir")).unwrap();
    s.write("dir/x", b"one");
    s.ok(&["add", "--", "dir/x"]);
    s.ok(&["commit", "-a", "-m", "one"]);
    s.write("dir/x", b"two");
    s.ok(&["commit", "-a", "-m", "two"]);
    crash(&s, &["checkout", "HEAD~1", "--", "."], "install-0");
    fs::remove_dir_all(s.0.join("dir")).unwrap();
    s.ok(&["recover"]);
    assert_eq!(s.read("dir/x"), b"two");
    // A file created at a path that the interrupted checkout meant to add stays put.
    let s = two_versions();
    s.ok(&["rm", "--cached", "--", "a"]);
    s.ok(&["commit", "-a", "-m", "untrack"]);
    s.remove("a");
    crash(&s, &["checkout", "HEAD~1", "--", "."], "staged-0");
    s.write("a", b"mine");
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"mine");
}

#[test]
fn history_stays_readable_during_recovery_conflict() {
    let s = two_versions();
    crash(&s, &["checkout", "HEAD~1", "--", "."], "install-0");
    s.write("a", b"external");
    for args in [
        &["log"][..],
        &["verify"],
        &["diff", "HEAD~1", "HEAD"],
        &["checkout", "HEAD", "--output", "out", "--", "a"],
    ] {
        let out = s.run(args);
        assert!(out.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("warning[recovery-blocked]"),
            "{args:?}"
        );
    }
    assert_eq!(s.read("out"), b"updated");
    for args in [
        &["commit", "-a", "-m", "no"][..],
        &["gc"],
        &["add", "--", "b"],
    ] {
        assert_eq!(s.run(args).status.code(), Some(3), "{args:?}");
    }
    assert_eq!(s.read("a"), b"external");
}

#[test]
fn read_only_files_can_be_replaced() {
    let lock = |s: &Sandbox, on: bool| {
        for p in ["a", "b"] {
            let path = s.0.join(p);
            let mut mode = fs::metadata(&path).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            mode.set_readonly(on);
            fs::set_permissions(path, mode).unwrap();
        }
    };
    let s = two_versions();
    lock(&s, true);
    s.ok(&["checkout", "HEAD~1", "--", "."]);
    assert_eq!(s.read("a"), b"a");
    s.ok(&["checkout", "--force", "HEAD", "--", "."]);
    lock(&s, true);
    crash(&s, &["checkout", "HEAD~1", "--", "."], "install-0");
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"updated");
    crash(&s, &["checkout", "HEAD~1", "--", "."], "after-head");
    s.ok(&["recover"]);
    assert_eq!(s.read("b"), b"b");
    assert_eq!(
        fs::read_dir(s.0.join(".dvn/transactions")).unwrap().count(),
        0
    );
    s.ok(&["verify"]);
}

#[test]
fn commit_killed_between_metadata_renames_can_be_retried() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let names: Vec<_> = (0..300).map(|n| format!("part {n}")).collect();
    let mut add = vec!["add", "--"];
    for (n, name) in names.iter().enumerate() {
        s.write(name, format!("contents {n}").as_bytes());
        add.push(name);
    }
    // The records are written when the files are staged.
    crash(&s, &add, "record-renamed");
    assert_eq!(s.ok(&["log"]), "no commits yet\n");
    s.ok(&add);
    s.ok(&["commit", "-m", "retried"]);
    s.ok(&["verify"]);
    s.ok(&["gc"]);
    assert!(
        fs::read_dir(s.0.join(".dvn/manifests")).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("tmp-"))
    );
    s.ok(&["checkout", "HEAD", "--output", "out", "--", "part 299"]);
    assert_eq!(s.read("out"), b"contents 299");
}

#[test]
fn unchanged_commit_refreshes_status_after_checkout() {
    let s = two_versions();
    s.ok(&["checkout", "HEAD~1", "--", "."]);
    s.ok(&["commit", "-a", "-m", "back"]);
    s.ok(&["checkout", "--force", "HEAD", "--", "."]);
    s.ok(&["revert", "HEAD"]);
    assert!(
        s.ok(&["commit", "-a", "-m", "none"])
            .starts_with("unchanged ")
    );
    assert_eq!(s.ok(&["status"]), "on main\nclean: 2 files\n");
}

#[test]
fn superseded_states_are_pruned() {
    let s = two_versions();
    for n in 0..12 {
        s.write("a", format!("version {n}").as_bytes());
        s.ok(&["commit", "-a", "-m", "next"]);
    }
    s.ok(&["checkout", "HEAD~3", "--", "."]);
    s.ok(&["checkout", "--force", "HEAD", "--", "."]);
    assert!(fs::read_dir(s.0.join(".dvn/states")).unwrap().count() <= 2);
    s.ok(&["verify"]);
}

#[test]
fn dirty_missing_and_untracked_collisions() {
    let s = two_versions();
    s.write("a", b"dirty");
    assert_eq!(
        s.run(&["checkout", "HEAD~1", "--", "."]).status.code(),
        Some(3)
    );
    assert_eq!(s.read("a"), b"dirty");
    assert_eq!(s.run(&["revert", "HEAD"]).status.code(), Some(3));
    s.remove("a");
    assert_eq!(s.run(&["commit", "-m", "oops"]).status.code(), Some(3));
    assert_eq!(
        s.run(&["checkout", "HEAD", "--", "a"]).status.code(),
        Some(3)
    );
    s.ok(&["checkout", "--force", "HEAD", "--", "a"]);
    assert_eq!(s.read("a"), b"updated");
    s.ok(&["rm", "--cached", "--", "a"]);
    s.ok(&["commit", "-a", "-m", "untrack"]);
    assert_eq!(s.read("a"), b"updated");
    assert_eq!(
        s.run(&["checkout", "--force", "HEAD~1", "--", "."])
            .status
            .code(),
        Some(3)
    );
    assert_eq!(
        s.run(&["checkout", "HEAD~1", "--output", "b", "--", "a"])
            .status
            .code(),
        Some(3)
    );
    s.remove("a");
    s.ok(&["checkout", "HEAD~1", "--", "a"]);
    s.ok(&["commit", "-a", "-m", "track again"]);
    s.ok(&["checkout", "HEAD~1", "--", "."]);
    assert!(!s.0.join("a").exists());
    assert_eq!(s.read("b"), b"updated");
}
