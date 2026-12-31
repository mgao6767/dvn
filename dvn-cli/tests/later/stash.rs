use super::*;

#[test]
fn a_damaged_stash_index_cannot_be_applied_or_consume_the_stash() {
    for working in ["base", "edited"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", "fixed", "--storage", "raw"]);
        commit(&s, &[("a", "base")], "first");
        s.write("a", b"only staged");
        s.ok(&["add", "a"]);
        s.write("a", working.as_bytes());
        s.ok(&["stash"]);
        let head = s.read(".dvn/HEAD");
        let stash = json(&s, &["stash", "list"]);
        crate::damage_pack(&s, 1, 11);
        assert_eq!(s.run(&["fsck"]).status.code(), Some(4));
        for args in [
            ["stash", "apply", "--index"],
            ["stash", "pop", "--index"],
            ["stash", "branch", "rescue"],
        ] {
            assert_eq!(s.run(&args).status.code(), Some(4), "{args:?}");
            assert_eq!(s.read(".dvn/HEAD"), head);
            assert_eq!(s.read("a"), b"base");
            assert_eq!(json(&s, &["stash", "list"]), stash);
        }
        // A worktree-only apply can still use the good version.
        s.ok(&["stash", "apply"]);
        assert_eq!(s.read("a"), working.as_bytes());
        assert_eq!(json(&s, &["stash", "list"]), stash);
        s.ok(&["restore", "a"]);
        crate::damage_pack(&s, 1, 11);
        s.ok(&["stash", "branch", "rescue"]);
        assert_eq!(s.read("a"), working.as_bytes());
        s.ok(&["restore", "a"]);
        assert_eq!(s.read("a"), b"only staged");
        s.ok(&["gc"]);
        s.ok(&["fsck"]);
    }
}

#[test]
fn stash_branch_checks_working_and_untracked_versions_before_switching() {
    for path in ["a", "loose"] {
        let s = Sandbox::new();
        s.ok(&["init", "--storage", "raw"]);
        commit(&s, &[("a", "base")], "first");
        s.write(path, b"put aside");
        s.ok(&["stash", "push", "-u"]);
        commit(&s, &[("a", "later")], "second");
        let head = s.read(".dvn/HEAD");
        crate::damage_pack(&s, 1, 9);
        let out = s.run(&["stash", "branch", "rescue"]);
        assert_eq!(out.status.code(), Some(4), "{out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(s.read("a"), b"later");
        assert!(!s.0.join("loose").exists());
        assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 1);
    }
}

#[test]
fn a_stash_pattern_saves_both_versions_and_only_matching_untracked_files() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a.csv", "base\n"), ("b.tsv", "base\n")], "base");
    s.write("a.csv", b"index\n");
    s.write("b.tsv", b"other index\n");
    s.ok(&["add", "-u"]);
    s.write("a.csv", b"work\n");
    s.write("b.tsv", b"other work\n");
    s.write("c.csv", b"loose\n");
    s.write("d.tsv", b"leave\n");
    s.ok(&["stash", "push", "-u", "--", "*.csv", "a.?sv"]);
    assert_eq!(s.read("a.csv"), b"base\n");
    assert!(!s.0.join("c.csv").exists());
    assert_eq!(s.read("b.tsv"), b"other work\n");
    assert_eq!(s.read("d.tsv"), b"leave\n");
    s.ok(&["stash", "pop", "--index"]);
    assert_eq!(s.read("a.csv"), b"work\n");
    assert_eq!(s.read("c.csv"), b"loose\n");
    assert_eq!(s.read("b.tsv"), b"other work\n");
    s.ok(&["restore", "a.csv", "b.tsv"]);
    assert_eq!(s.read("a.csv"), b"index\n");
    assert_eq!(s.read("b.tsv"), b"other index\n");
    s.ok(&["fsck"]);
}

#[test]
fn a_stash_of_one_file_leaves_the_others_alone_even_if_only_the_index_differs() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a.csv", "A\n"), ("b.csv", "B\n")], "base");
    s.write("a.csv", b"staged a\n");
    s.write("b.csv", b"staged b\n");
    s.ok(&["add", "-u"]);
    s.write("a.csv", b"A\n");
    s.ok(&["stash", "push", "a.csv"]);
    assert_eq!(s.read("b.csv"), b"staged b\n");
    assert_eq!(short(&s), ["M  b.csv"]);
    assert_eq!(failed(&s, &["stash", "pop"]).0, "pending-changes");
    s.ok(&["stash", "pop", "--index"]);
    assert_eq!(short(&s), ["M  b.csv", "MM a.csv"]);
    s.ok(&["restore", "a.csv"]);
    assert_eq!(s.read("a.csv"), b"staged a\n");
}

#[test]
fn a_stash_cannot_take_the_only_copy_of_forgotten_content() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a", "gone"), ("b", "base")], "one");
    commit(&s, &[("a", "changed")], "two");
    s.ok(&["forget", "--force", "a"]);
    for name in ["a", "untracked"] {
        s.write(name, b"gone");
        s.write("b", b"keep");
        let before = files(&s);
        let head = s.read(".dvn/HEAD");
        assert_eq!(failed(&s, &["stash", "-u"]), ("forgotten".into(), 2));
        assert_eq!(s.read(".dvn/HEAD"), head);
        s.ok(&["gc"]);
        assert_eq!(files(&s), before);
        s.ok(&["stash", "push", "b"]);
        assert_eq!(s.read(name), b"gone");
        s.ok(&["stash", "pop"]);
        assert_eq!(files(&s), before);
        if name == "a" {
            s.ok(&["restore", "a"]);
        }
    }
    s.ok(&["fsck"]);
}

#[test]
fn pop_keeps_a_version_that_was_only_in_the_stashed_index() {
    for later in [Some("base"), Some("edited"), None] {
        let s = Sandbox::new();
        s.ok(&["init"]);
        commit(&s, &[("a", "base"), ("b", "base")], "base");
        s.write("a", b"staged");
        s.ok(&["add", "a"]);
        match later {
            Some(text) => s.write("a", text.as_bytes()),
            None => s.remove("a"),
        }
        s.write("b", b"other");
        let dirty = (files(&s), short(&s));
        s.ok(&["stash"]);
        let clean = (files(&s), short(&s));
        let list = json(&s, &["stash", "list"]);
        let (name, exit) = failed(&s, &["stash", "pop"]);
        assert_eq!((name.as_str(), exit), ("pending-changes", 3));
        assert_eq!((files(&s), short(&s)), clean);
        assert_eq!(json(&s, &["stash", "list"]), list);
        s.ok(&["gc"]);
        s.ok(&["stash", "pop", "--index"]);
        assert_eq!((files(&s), short(&s)), dirty);
        s.ok(&["restore", "a"]);
        assert_eq!(s.read("a"), b"staged");
        s.ok(&["fsck"]);
    }
}

#[test]
fn pop_can_drop_a_version_already_in_the_current_commit() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a", "base")], "base");
    s.write("a", b"staged");
    s.ok(&["add", "a"]);
    s.write("a", b"base");
    s.ok(&["stash"]);
    commit(&s, &[("a", "staged")], "same edit");
    s.ok(&["stash", "pop"]);
    assert!(short(&s).is_empty());
    assert_eq!(s.read("a"), b"staged");
    assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 0);
}

#[test]
fn apply_can_leave_the_staged_version_in_the_stash() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a", "base")], "base");
    s.write("new", b"staged");
    s.ok(&["add", "new"]);
    s.write("new", b"edited");
    s.ok(&["stash"]);
    s.write("a", b"another");
    s.ok(&["stash"]);
    assert_eq!(failed(&s, &["stash", "pop", "1"]).0, "pending-changes");
    s.ok(&["stash", "apply", "1"]);
    assert_eq!(s.read("new"), b"edited");
    assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 2);
    assert_eq!(
        s.ok(&["checkout", "stash@{1}^2", "--output", "-", "--", "new"]),
        "staged"
    );
}

#[test]
fn bringing_back_the_index_of_a_stash_keeps_what_is_staged_elsewhere() {
    for command in ["apply", "pop"] {
        let s = Sandbox::new();
        s.ok(&["init"]);
        commit(&s, &[("a", "A"), ("b", "B"), ("c", "C")], "base");
        s.write("a", b"staged a");
        s.ok(&["add", "a"]);
        s.ok(&["stash"]);
        s.write("b", b"staged b");
        s.write("d", b"new");
        s.ok(&["add", "b", "d"]);
        s.ok(&["rm", "c"]);
        s.write("b", b"later");
        s.ok(&["stash", command, "--index"]);
        assert_eq!(s.read("b"), b"later");
        assert_eq!(short(&s), ["A  d", "D  c", "M  a", "MM b"]);
        s.ok(&["restore", "b"]);
        assert_eq!(s.read("b"), b"staged b");
        s.ok(&["fsck"]);
    }
}

#[test]
fn the_index_of_a_stash_cannot_put_a_file_where_a_folder_is_staged() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a", "A")], "base");
    s.write("b", b"staged");
    s.ok(&["add", "b"]);
    s.remove("b");
    s.ok(&["stash"]);
    fs::create_dir(s.0.join("b")).unwrap();
    s.write("b/c", b"new");
    s.ok(&["add", "b"]);
    assert_eq!(
        failed(&s, &["stash", "pop", "--index"]).0,
        "unsupported-path"
    );
    assert_eq!(short(&s), ["A  b/c"]);
    assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 1);
    s.ok(&["fsck"]);
}

#[test]
fn a_stash_puts_aside_what_is_not_committed_and_brings_it_back() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    assert_eq!(failed(&s, &["stash"]), ("unknown-revision".into(), 2));
    let base = commit(&s, &[("a.csv", "A\n"), ("b.csv", "A\n")], "base");
    assert_eq!(end(&json(&s, &["stash"]))["stash"], "nothing");
    assert_eq!(
        failed(&s, &["stash", "pop"]),
        ("unknown-revision".into(), 2)
    );
    // A changed file, a new one that is staged, and one that is not tracked.
    s.write("a.csv", b"M\n");
    s.write("c.csv", b"new\n");
    s.ok(&["add", "c.csv"]);
    s.write("u.txt", b"loose\n");
    let dirty = (files(&s), short(&s));
    assert_eq!(dirty.1, [" M a.csv", "?? u.txt", "A  c.csv"]);
    let saved = json(&s, &["stash"]);
    assert_eq!(end(&saved)["stash"], "saved");
    assert_eq!(
        end(&saved)["message"],
        format!("WIP on main: {} base", &base[..12]).as_str()
    );
    assert_eq!(s.read("a.csv"), b"A\n");
    assert!(!s.0.join("c.csv").exists());
    assert_eq!(short(&s), ["?? u.txt"]);
    assert_eq!(tip(&s), base);
    let list = json(&s, &["stash", "list"]);
    assert_eq!(end(&list)["stashes"], 1);
    assert_eq!(list[0]["commit"], end(&saved)["commit"]);
    assert!(
        s.ok(&["stash", "list"])
            .starts_with("stash@{0}: WIP on main")
    );
    assert!(s.ok(&["stash", "show"]).contains("a.csv"));
    // gc keeps it, and it comes back as it was. A new file is staged again, as in Git.
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
    let back = json(&s, &["stash", "pop"]);
    assert_eq!(end(&back)["stash"], "popped");
    assert_eq!((files(&s), short(&s)), dirty);
    assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 0);
    // With -u also what is not tracked, and with a message.
    let saved = json(&s, &["stash", "push", "-u", "-m", "half done"]);
    assert_eq!(end(&saved)["message"], "On main: half done");
    assert!(short(&s).is_empty());
    assert!(!s.0.join("u.txt").exists());
    // apply keeps the entry, and --index stages again what was staged.
    s.ok(&["stash", "apply"]);
    assert_eq!((files(&s), short(&s)), dirty);
    assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 1);
    s.ok(&["stash", "drop"]);
    s.ok(&["add", "a.csv"]);
    s.ok(&["stash"]);
    s.ok(&["stash", "pop", "--index"]);
    assert_eq!(short(&s), ["?? u.txt", "A  c.csv", "M  a.csv"]);
    // Two entries: the newest is 0, and each is named by its number.
    s.ok(&["stash", "-m", "first"]);
    s.write("b.csv", b"second\n");
    s.ok(&["stash", "-m", "second"]);
    let list = json(&s, &["stash", "list"]);
    assert_eq!(list[0]["message"], "On main: second");
    assert_eq!(list[1]["message"], "On main: first");
    assert_eq!(
        failed(&s, &["stash", "drop", "stash@{2}"]),
        ("unknown-revision".into(), 2)
    );
    assert_eq!(s.run(&["stash", "drop", "two"]).status.code(), Some(2));
    s.ok(&["stash", "apply", "stash@{1}"]);
    assert_eq!(s.read("a.csv"), b"M\n");
    assert_eq!(s.read("b.csv"), b"A\n");
    s.ok(&["reset", "--hard"]);
    s.ok(&["stash", "drop", "1"]);
    assert_eq!(
        json(&s, &["stash", "list"])[0]["message"],
        "On main: second"
    );
    // A working file that the entry changes and that is changed is not lost.
    s.write("b.csv", b"mine\n");
    assert_eq!(failed(&s, &["stash", "pop"]).1, 3);
    assert_eq!(s.read("b.csv"), b"mine\n");
    s.ok(&["restore", "b.csv"]);
    // A file that changed in the entry and in the commits since: nothing is applied, and
    // a branch goes on where the entry was made.
    commit(&s, &[("b.csv", "committed\n")], "since");
    let clean = files(&s);
    assert_eq!(failed(&s, &["stash", "pop"]), ("conflict".into(), 3));
    assert_eq!(files(&s), clean);
    assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 1);
    s.ok(&["stash", "branch", "rescue"]);
    let status = json(&s, &["status"]);
    assert_eq!(end(&status)["branch"], "rescue");
    assert_eq!(tip(&s), base);
    assert_eq!(s.read("b.csv"), b"second\n");
    assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 0);
    // clear lets all go.
    s.ok(&["stash"]);
    s.write("a.csv", b"more\n");
    s.ok(&["stash"]);
    assert_eq!(end(&json(&s, &["stash", "clear"]))["dropped"], 2);
    assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 0);
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
}

#[test]
fn a_stash_takes_a_staged_removal_even_of_the_last_file() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a", "base")], "base");
    s.ok(&["rm", "a"]);
    for args in [
        &["stash"][..],
        &["stash", "push", "a"],
        &["stash", "push", "-u", "a"],
    ] {
        s.ok(args);
        assert_eq!(s.read("a"), b"base");
        assert!(short(&s).is_empty());
        s.ok(&["stash", "pop", "--index"]);
        assert_eq!(short(&s), ["D  a"]);
        assert!(!s.0.join("a").exists());
    }
    assert_eq!(failed(&s, &["stash", "push", "b"]).0, "unknown-path");
}

#[test]
fn a_refused_stash_leaves_the_index_alone() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a", "base"), ("b", "base")], "base");
    s.ok(&["rm", "--cached", "a"]);
    s.write("b", b"staged");
    s.ok(&["add", "b"]);
    s.write("b", b"working");
    assert_eq!(failed(&s, &["stash"]).0, "destination-exists");
    assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 0);
    assert_eq!(s.read("b"), b"working");
    s.ok(&["restore", "b"]);
    assert_eq!(s.read("b"), b"staged");
}

#[test]
fn an_interrupted_stash_keeps_both_versions_of_a_file() {
    for point in [
        "stash-staged",
        "plan",
        "backup-0",
        "before-head",
        "after-head",
    ] {
        let s = Sandbox::new();
        s.ok(&["init"]);
        commit(&s, &[("a", "base")], "base");
        s.write("a", b"staged");
        s.ok(&["add", "a"]);
        s.write("a", b"working");
        assert!(crashed(&s, &["stash"], point), "{point}");
        s.ok(&["recover"]);
        s.ok(&["gc"]);
        s.ok(&["fsck"]);
        if point == "after-head" {
            assert_eq!(s.read("a"), b"base");
            s.ok(&["stash", "pop", "--index"]);
        } else {
            assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 0);
        }
        assert_eq!(s.read("a"), b"working", "{point}");
        s.ok(&["restore", "a"]);
        assert_eq!(s.read("a"), b"staged", "{point}");
    }
}

/// A stash that is stopped at any point loses nothing: the changes are in the working
/// files or in the entry, and never in neither.
#[test]
fn a_stash_that_is_interrupted_loses_nothing() {
    let start = || {
        let s = Sandbox::new();
        s.ok(&["init"]);
        commit(&s, &[("a.csv", "A\n"), ("b.csv", "A\n")], "base");
        s.write("a.csv", b"M\n");
        s.write("b.csv", b"M\n");
        s.write("c.csv", b"new\n");
        s.ok(&["add", "c.csv"]);
        s
    };
    let stashed = |s: &Sandbox| {
        end(&json(s, &["stash", "list"]))["stashes"]
            .as_u64()
            .unwrap()
    };
    let whole = start();
    let dirty = files(&whole);
    whole.ok(&["stash"]);
    let put_aside = files(&whole);
    for point in POINTS {
        let s = start();
        if !crashed(&s, &["stash"], point) {
            continue;
        }
        for _ in 0..2 {
            s.ok(&["recover"]);
        }
        s.ok(&["fsck"]);
        match stashed(&s) {
            0 => assert_eq!(files(&s), dirty, "push {point}"),
            _ => {
                assert_eq!(files(&s), put_aside, "push {point}");
                s.ok(&["stash", "pop"]);
                assert_eq!(files(&s), dirty, "push {point}")
            }
        }
        // And it can be put aside again.
        s.ok(&["stash"]);
        assert_eq!(files(&s), put_aside, "push {point}");
        assert_eq!(stashed(&s), 1, "push {point}");
        s.ok(&["gc"]);
        s.ok(&["fsck"]);
    }
    for command in ["pop", "apply"] {
        for point in POINTS {
            let s = start();
            s.ok(&["stash"]);
            if !crashed(&s, &["stash", command], point) {
                continue;
            }
            for _ in 0..2 {
                s.ok(&["recover"]);
            }
            s.ok(&["fsck"]);
            let what = format!("{command} {point}");
            let now = files(&s);
            match (now == put_aside, command) {
                (true, _) => {
                    assert_eq!(stashed(&s), 1, "{what}");
                    s.ok(&["stash", "pop"]);
                }
                (false, "pop") => assert_eq!(stashed(&s), 0, "{what}"),
                (false, _) => assert_eq!(stashed(&s), 1, "{what}"),
            }
            assert_eq!(files(&s), dirty, "{what}");
            assert_eq!(short(&s), [" M a.csv", " M b.csv", "A  c.csv"], "{what}");
            s.ok(&["fsck"]);
        }
    }
}
