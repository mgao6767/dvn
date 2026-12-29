//! Restoring the index and working files together or separately.
use super::{Sandbox, failed, one_commit, short};
use std::fs;

#[test]
fn overlapping_paths_find_tracked_files_even_when_ignored_or_missing() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("data")).unwrap();
    for name in ["data.csv", "data/a.csv", "data/b.csv"] {
        s.write(name, b"base");
    }
    s.ok(&["add", "."]);
    s.ok(&["commit", "-m", "base"]);
    s.write(".dvnignore", b"data/*.csv\n");
    s.write("data.csv", b"sibling");
    s.write("data/a.csv", b"staged");
    s.write("data/new.csv", b"ignored");
    fs::remove_file(s.0.join("data/b.csv")).unwrap();
    let head = s.read(".dvn/HEAD");
    assert_eq!(failed(&s, &["add", "data", "data/new.csv"]).0, "ignored");
    assert_eq!(s.read(".dvn/HEAD"), head);
    s.ok(&["add", "data", "data/*.csv"]);
    assert_eq!(
        short(&s),
        [
            " M data.csv",
            "?? .dvnignore",
            "D  data/b.csv",
            "M  data/a.csv"
        ]
    );

    s.write("data/a.csv", b"later");
    let missing = ["restore", "data", "data/not-*.csv"];
    assert_eq!(failed(&s, &missing).0, "unknown-path");
    assert_eq!(s.read("data/a.csv"), b"later");
    // The second argument still matches even if the first selected every file.
    s.ok(&["restore", "data", "data/*.csv"]);
    assert_eq!(s.read("data/a.csv"), b"staged");
    assert!(!s.0.join("data/b.csv").exists());
    assert_eq!(s.read("data/new.csv"), b"ignored");
    assert_eq!(s.read("data.csv"), b"sibling");
    s.ok(&["fsck"]);
}

#[test]
fn restoring_overlapping_names_in_the_index_keeps_other_staged_files() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir_all(s.0.join("run/sub")).unwrap();
    let paths = [
        "run-1",
        "run.csv",
        "run/a.csv",
        "run/sub/b.csv",
        "run/sub/c.tsv",
    ];
    for path in paths {
        s.write(path, b"base");
    }
    s.ok(&["add", "."]);
    s.ok(&["commit", "-m", "base"]);
    for path in paths {
        s.write(path, b"staged");
    }
    s.ok(&["add", "."]);
    for path in paths {
        s.write(path, b"later");
    }
    let before = s.read(".dvn/HEAD");
    let refused = ["restore", "--staged", "run/sub", "missing"];
    assert_eq!(failed(&s, &refused).0, "unknown-path");
    assert_eq!(s.read(".dvn/HEAD"), before);
    s.ok(&["restore", "--staged", "run/sub", "run/*.csv", "run/a.csv"]);
    assert_eq!(
        short(&s),
        [
            " M run/a.csv",
            " M run/sub/b.csv",
            " M run/sub/c.tsv",
            "MM run-1",
            "MM run.csv"
        ]
    );
    for path in paths {
        assert_eq!(s.read(path), b"later");
    }
    s.ok(&["restore", "."]);
    assert_eq!(s.read("run.csv"), b"staged");
    assert_eq!(s.read("run/sub/b.csv"), b"base");
    s.ok(&["fsck"]);
}

#[test]
fn a_restore_knows_paths_staged_for_deletion_and_keeps_untracked_replacements() {
    let s = one_commit();
    fs::create_dir(s.0.join("data")).unwrap();
    s.write("data/x", b"x");
    s.write("data/y", b"y");
    s.ok(&["add", "data"]);
    s.ok(&["commit", "-m", "added"]);
    s.ok(&["rm", "-r", "data"]);
    fs::create_dir_all(s.0.join("data")).unwrap();
    s.write("data/y", b"new file");
    s.write("a", b"staged");
    s.ok(&["add", "a"]);
    s.write("a", b"later");
    let before = short(&s);
    // Only HEAD still names x and y. Neither the source nor the index does.
    let restore = [
        "restore",
        "--staged",
        "--worktree",
        "--source",
        "HEAD~1",
        "data",
    ];
    s.ok(&restore);
    assert_eq!(short(&s), before);
    assert_eq!(s.read("data/y"), b"new file");
    let both = ["restore", "--staged", "--worktree", "data"];
    assert_eq!(failed(&s, &both).0, "destination-exists");
    assert_eq!(short(&s), before);
    assert!(!s.0.join("data/x").exists());
    assert_eq!(s.read("data/y"), b"new file");
    s.ok(&["add", "data/y"]);
    s.ok(&both);
    assert_eq!(short(&s), ["MM a"]);
    assert_eq!(s.read("data/x"), b"x");
    assert_eq!(s.read("data/y"), b"y");
    assert_eq!(s.read("a"), b"later");
    s.ok(&["restore", "a"]);
    assert_eq!(s.read("a"), b"staged");
    s.ok(&["fsck"]);
}

#[test]
fn a_late_checkout_conflict_leaves_every_path_and_the_index_alone() {
    let s = one_commit();
    s.write("a", b"a, second");
    s.write("b", b"b, second");
    s.ok(&["commit", "-am", "second"]);
    s.write("b", b"b, staged");
    s.ok(&["add", "b"]);
    s.write("b", b"b, later");
    let head = s.read(".dvn/HEAD");
    let checkout = ["checkout", "HEAD~1", "--", "a", "b"];
    assert_eq!(failed(&s, &checkout).0, "pending-changes");
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert!(!s.0.join(".dvn/transactions/active").exists());
    assert_eq!(s.read("a"), b"a, second");
    assert_eq!(s.read("b"), b"b, later");
    assert_eq!(short(&s), ["MM b"]);
    s.ok(&["restore", "b"]);
    assert_eq!(s.read("b"), b"b, staged");
}
