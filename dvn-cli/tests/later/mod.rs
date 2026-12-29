//! What the design left for later: `commit --amend`, the reflog, cherry-pick, rebase and
//! the stash. Each also at every point where it can be interrupted.

mod interactive;
mod more;
mod replay;
mod stash;

use super::{
    Sandbox,
    index::{failed, json, short},
};
use serde_json::Value;
use std::fs;

fn end(lines: &[Value]) -> &Value {
    lines.last().unwrap()
}

/// The files of the working folder with their content, without those of dvn.
fn files(s: &Sandbox) -> Vec<(String, String)> {
    let mut all = Vec::new();
    for entry in fs::read_dir(&s.0).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name().into_string().unwrap();
        if entry.file_type().unwrap().is_file() {
            all.push((name, fs::read_to_string(entry.path()).unwrap()))
        }
    }
    all.sort();
    all
}

/// The messages of the commits that lead to `HEAD`, the newest first.
fn messages(s: &Sandbox) -> Vec<String> {
    let log = json(s, &["log"]);
    let commits = &log[..log.len() - 1];
    let message = |c: &Value| c["message"].as_str().unwrap().to_string();
    commits.iter().map(message).collect()
}
fn tip(s: &Sandbox) -> String {
    json(s, &["log", "-n", "1"])[0]["id"]
        .as_str()
        .unwrap()
        .to_string()
}

/// The exit code and the lines of an answer.
fn lines(s: &Sandbox, args: &[&str]) -> (Option<i32>, Vec<Value>) {
    let out = s.run(&[&["--json"], args].concat());
    let text = String::from_utf8(out.stdout).unwrap();
    let all = text.lines().map(|l| serde_json::from_str(l).unwrap());
    (out.status.code(), all.collect())
}

/// Stop a command at a point. False if it never comes by that point, and then it ended.
fn crashed(s: &Sandbox, args: &[&str], point: &str) -> bool {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(args)
        .current_dir(&s.0)
        .env("DVN_TEST_STOP", point)
        .output()
        .unwrap();
    match out.status.code() {
        Some(86) => true,
        Some(0 | 1) => false,
        code => panic!("{point}: {code:?} {}", String::from_utf8_lossy(&out.stderr)),
    }
}
const POINTS: [&str; 10] = [
    "plan",
    "staged-0",
    "staged-1",
    "backup-0",
    "install-0",
    "backup-1",
    "install-1",
    "before-head",
    "after-head",
    "stash-staged",
];
fn commit(s: &Sandbox, changes: &[(&str, &str)], message: &str) -> String {
    for (name, content) in changes {
        s.write(name, content.as_bytes())
    }
    s.ok(&["add", "-A"]);
    s.ok(&["commit", "-m", message]);
    tip(s)
}

/// A base with `a.csv`, `b.csv` and `c.csv`. The branch `topic` has three commits after
/// it: `t1` changes `a.csv`, `t2` changes `b.csv`, `t3` changes `a.csv` again. `main` has
/// one commit after the base, which changes `c.csv`, and `a.csv` too if `mine` is given.
fn lines_of_two(mine: Option<&str>) -> (Sandbox, [String; 3]) {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.ok(&["config", "user.name", "Ann"]);
    commit(
        &s,
        &[("a.csv", "A\n"), ("b.csv", "A\n"), ("c.csv", "A\n")],
        "base",
    );
    s.ok(&["switch", "-c", "topic"]);
    let t1 = commit(&s, &[("a.csv", "B\n")], "t1");
    let t2 = commit(&s, &[("b.csv", "B\n")], "t2");
    let t3 = commit(&s, &[("a.csv", "C\n")], "t3");
    s.ok(&["switch", "main"]);
    match mine {
        Some(mine) => commit(&s, &[("c.csv", "M\n"), ("a.csv", mine)], "ours"),
        None => commit(&s, &[("c.csv", "M\n")], "ours"),
    };
    (s, [t1, t2, t3])
}

#[test]
fn an_incoming_lock_leaves_an_unfinished_merge_or_sequence_alone() {
    for operation in ["merge", "cherry-pick", "rebase"] {
        let (s, [t1, _, _]) = lines_of_two(Some("X\n"));
        let before = (files(&s), tip(&s));
        let from = if operation == "cherry-pick" {
            &t1
        } else {
            "topic"
        };
        assert_eq!(lines(&s, &[operation, from]).0, Some(1));
        let stopped = s.read(".dvn/HEAD");
        s.write("dvn.lock", dvn_core::Lock::default().to_string().as_bytes());
        let err = failed(&s, &["config", "user.name", "Bob"]);
        assert_eq!(err, (format!("{operation}-in-progress"), 3));
        assert_eq!(s.read(".dvn/HEAD"), stopped);
        s.remove("dvn.lock");
        s.ok(&[operation, "--abort"]);
        assert_eq!((files(&s), tip(&s)), before);
        s.ok(&["fsck"]);
    }
}

#[test]
fn an_amended_commit_takes_the_place_of_the_last_one() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    // Nothing to replace yet, and a commit without --amend needs its message.
    s.write("a.csv", b"1\n");
    s.ok(&["add", "a.csv"]);
    assert_eq!(
        failed(&s, &["commit", "--amend", "-m", "x"]),
        ("unknown-revision".into(), 2)
    );
    assert_eq!(s.run(&["commit"]).status.code(), Some(2));
    let first = commit(&s, &[], "first");
    let second = commit(&s, &[("a.csv", "2\n")], "secnd");
    // With what is staged, and with a new message.
    s.write("b.csv", b"new\n");
    s.ok(&["add", "b.csv"]);
    let done = json(&s, &["commit", "--amend", "-m", "second"]);
    assert_eq!(done[done.len() - 2]["amended"], second.as_str());
    let third = tip(&s);
    assert_ne!(third, second);
    assert_eq!(messages(&s), ["second", "first"]);
    assert_eq!(end(&json(&s, &["status"]))["clean"], true);
    // Without a message it keeps the one it had, also with nothing staged.
    let again = json(&s, &["commit", "--amend"]);
    assert_eq!(again[again.len() - 2]["amended"], third.as_str());
    s.ok(&["commit", "--amend", "--no-edit"]);
    assert_eq!(messages(&s), ["second", "first"]);
    assert_eq!(s.read("b.csv"), b"new\n");
    // With every tracked file as it is.
    s.write("a.csv", b"3\n");
    s.ok(&["commit", "--amend", "-a", "-m", "second, again"]);
    assert_eq!(messages(&s), ["second, again", "first"]);
    assert_eq!(end(&json(&s, &["status"]))["clean"], true);
    // What was replaced is still there, and the reflog says where.
    let log = json(&s, &["reflog"]);
    assert_eq!(log[0]["what"], "commit (amend): second, again");
    assert_eq!(log[3]["commit"], third.as_str());
    assert_eq!(log[4]["commit"], second.as_str());
    assert_eq!(log[5]["commit"], first.as_str());
    s.ok(&["gc"]);
    s.ok(&["reset", "--hard", "HEAD@{4}"]);
    assert_eq!(messages(&s), ["secnd", "first"]);
    assert_eq!(s.read("a.csv"), b"2\n");
    assert!(!s.0.join("b.csv").exists());
    s.ok(&["fsck"]);
}

#[test]
fn gc_stops_at_a_damaged_record_kept_only_by_a_reflog_or_tag() {
    for tagged in [false, true] {
        let s = Sandbox::new();
        s.ok(&["init"]);
        commit(&s, &[("a.csv", "1\n")], "one");
        let other = commit(&s, &[("a.csv", "2\n")], "two");
        if tagged {
            s.ok(&["tag", "keep"]);
        }
        s.ok(&["reset", "--hard", "HEAD^"]);
        if tagged {
            s.ok(&["reflog", "expire", "--expire=now", "--all"]);
        }
        let path = s.0.join(".dvn/commits").join(&other);
        let record = std::fs::read(&path).unwrap();
        std::fs::write(&path, b"damaged").unwrap();
        for args in [
            &["fsck"][..],
            &["gc", "--dry-run"],
            &["gc"],
            &["forget", "a.csv"],
            &["forget", "--force", "a.csv"],
        ] {
            assert_eq!(failed(&s, args).0, "damaged-data");
            assert!(path.exists());
        }
        let (_, damage) = lines(&s, &["fsck"]);
        assert_eq!(end(&damage)["unreadable_from"], other);
        std::fs::write(&path, record).unwrap();
        assert_eq!(end(&json(&s, &["fsck"]))["commits"], 2);
        if tagged {
            std::fs::write(s.0.join(".dvn/tags/keep"), b"bad tag").unwrap();
            assert_eq!(failed(&s, &["gc"]).0, "damaged-data");
            assert!(path.exists());
        } else {
            // Older versions could prune a commit without expiring the entry.
            std::fs::remove_file(path).unwrap();
            assert_eq!(end(&json(&s, &["fsck"]))["commits"], 1);
        }
    }
}

#[test]
fn expiry_tests_each_branch_against_its_own_history() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let base = commit(&s, &[("a.csv", "1\n")], "base");
    let main = commit(&s, &[("a.csv", "2\n")], "main");
    s.ok(&["switch", "-c", "side", "HEAD~1"]);
    let side = commit(&s, &[("a.csv", "3\n")], "side");
    let logs = s.0.join(".dvn/logs/heads");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let entry = |id: &str, days: u128| {
        let at = now - days * 86_400_000_000_000;
        format!("{} {id} {at}\tcommit: change\n", "0".repeat(64))
    };
    let lines = entry(&base, 95)
        + &entry(&base, 45)
        + &entry(&main, 45)
        + &entry(&side, 45)
        + &entry(&main, 5);
    for name in ["=main", "=side", "=deleted"] {
        fs::write(logs.join(name), &lines).unwrap();
    }
    assert_eq!(end(&json(&s, &["reflog", "expire", "--all"]))["expired"], 8);
    for (name, id) in [("=main", &main), ("=side", &side)] {
        assert_eq!(
            fs::read_to_string(logs.join(name)).unwrap(),
            entry(&base, 45) + &entry(id, 45) + &entry(&main, 5)
        );
    }
    assert_eq!(
        fs::read_to_string(logs.join("=deleted")).unwrap(),
        entry(&main, 5)
    );
    s.ok(&["fsck"]);
}

#[test]
fn the_reflog_says_where_head_was_and_keeps_those_commits() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    assert_eq!(end(&json(&s, &["reflog"]))["entries"], 0);
    assert_eq!(
        failed(&s, &["reset", "--hard", "HEAD@{0}"]),
        ("unknown-revision".into(), 2)
    );
    let one = commit(&s, &[("a.csv", "1\n")], "one");
    let two = commit(&s, &[("a.csv", "2\n")], "two");
    s.ok(&["switch", "-c", "side"]);
    let three = commit(&s, &[("a.csv", "3\n")], "three\nwith more lines");
    s.ok(&["switch", "main"]);
    s.ok(&["reset", "--hard", "HEAD~1"]);
    let log = json(&s, &["reflog"]);
    let what: Vec<&str> = log[..log.len() - 1]
        .iter()
        .map(|e| e["what"].as_str().unwrap())
        .collect();
    assert_eq!(
        what,
        [
            "reset: moving to HEAD~1",
            "checkout: moving from side to main",
            "commit: three",
            "checkout: moving from main to side",
            "commit: two",
            "commit (initial): one",
        ]
    );
    assert_eq!(log[0]["n"], 0);
    assert_eq!(log[0]["commit"], one.as_str());
    assert_eq!(log[0]["from"], two.as_str());
    assert_eq!(log[5]["from"], Value::Null);
    assert_eq!(json(&s, &["reflog", "-n", "2"]).len(), 3);
    assert!(
        s.ok(&["reflog"])
            .starts_with(&format!("{} HEAD@{{0}}: reset", &one[..12]))
    );
    // `@{N}` is the same, and one more than there are is none.
    s.ok(&["switch", "--detach", "@{2}"]);
    assert_eq!(tip(&s), three);
    s.ok(&["switch", "main"]);
    assert_eq!(
        failed(&s, &["switch", "--detach", "HEAD@{99}"]),
        ("unknown-revision".into(), 2)
    );
    // No name leads to `three` any more. The reflog keeps it, and gc with it.
    s.ok(&["branch", "-D", "side"]);
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
    s.ok(&["show", &three]);
    // A piece that a crash tore off is no entry, and the next one replaces it.
    let path = s.0.join(".dvn/logs/HEAD");
    let whole = fs::read(&path).unwrap();
    let count = json(&s, &["reflog"]).len();
    let mut torn = whole.clone();
    torn.extend(&whole[..70]);
    fs::write(&path, &torn).unwrap();
    assert_eq!(json(&s, &["reflog"]).len(), count);
    commit(&s, &[("a.csv", "4\n")], "four");
    let log = json(&s, &["reflog"]);
    assert_eq!(log.len(), count + 1);
    assert_eq!(log[0]["what"], "commit: four");
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.ends_with('\n') && text.lines().all(|l| l.len() > 140));
    // Usual expiry lets nothing go that is new. `now` lets all go, and gc what it kept.
    assert_eq!(end(&json(&s, &["reflog", "expire"]))["expired"], 0);
    assert_eq!(
        end(&json(&s, &["reflog", "expire", "--expire=90.days.ago"]))["expired"],
        0
    );
    assert_eq!(
        s.run(&["reflog", "expire", "--expire=soon"]).status.code(),
        Some(2)
    );
    let gone = json(&s, &["reflog", "expire", "--expire=now", "--all"]);
    // Those of HEAD, and those of the branches.
    assert!(end(&gone)["expired"].as_u64().unwrap() > count as u64);
    assert_eq!(end(&json(&s, &["reflog"]))["entries"], 0);
    s.ok(&["gc"]);
    assert!(!s.run(&["show", &three]).status.success());
    s.ok(&["fsck"]);
    // Without the file there is no reflog, and nothing else is missing.
    commit(&s, &[("a.csv", "5\n")], "five");
    fs::remove_file(&path).unwrap();
    assert_eq!(end(&json(&s, &["reflog"]))["entries"], 0);
    assert_eq!(messages(&s), ["five", "four", "one"]);
    commit(&s, &[("a.csv", "6\n")], "six");
    assert_eq!(json(&s, &["reflog"])[0]["what"], "commit: six");
    // A file that is no reflog fails nothing but the reflog.
    // A file that is no reflog stops no commit. gc removes nothing while it cannot tell
    // what the file keeps, and says how to go on.
    fs::write(&path, b"not a reflog\n").unwrap();
    commit(&s, &[("a.csv", "7\n")], "seven");
    assert_eq!(messages(&s)[0], "seven");
    assert_eq!(failed(&s, &["gc"]), ("damaged-data".into(), 4));
    s.ok(&["reflog", "expire", "--expire=now", "--all"]);
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
}

#[test]
fn forgetting_names_the_branches_and_staged_files_that_keep_old_versions() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a", "one")], "one");
    s.ok(&["branch", "old"]);
    commit(&s, &[("a", "two")], "two");
    commit(&s, &[("a", "three")], "three");
    s.write("b", b"two");
    s.ok(&["add", "b"]);
    let held = json(&s, &["forget", "a"]);
    let names: Vec<_> = held
        .iter()
        .filter(|l| l["type"] == "stays")
        .map(|l| l["content_of"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["old:a", "staged b"]);
    assert_eq!(end(&held)["versions"], 0);
    let said = s.ok(&["forget", "a"]);
    assert!(!said.contains("dvn.lock"), "{said}");
    assert!(!said.contains("rm --cached"), "{said}");
    s.ok(&["forget", "--force", "a"]);
    assert_eq!(
        s.ok(&["checkout", "old", "--output", "-", "--", "a"]),
        "one"
    );
    s.ok(&["fsck"]);
}

#[test]
fn a_stopped_forget_stays_in_force_until_bytes_are_published_again() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a", "one")], "one");
    commit(&s, &[("a", "two")], "two");
    assert!(crashed(&s, &["forget", "--force", "a"], "forget-listed"));
    let old = ["checkout", "HEAD~1", "--output", "-", "--", "a"];
    assert_eq!(failed(&s, &old).0, "forgotten");
    assert_eq!(failed(&s, &["reset", "HEAD~1", "--", "a"]).0, "forgotten");
    s.ok(&["gc"]);
    s.write("a", b"one");
    assert!(crashed(&s, &["add", "a"], "before-head"));
    assert_eq!(failed(&s, &old).0, "forgotten");
    s.ok(&["gc"]);
    assert!(crashed(&s, &["add", "a"], "after-head"));
    assert_eq!(s.ok(&old), "one");
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
    s.ok(&["stash"]);
    assert_eq!(s.read("a"), b"two");
    s.ok(&["stash", "pop", "--index"]);
    assert_eq!(s.read("a"), b"one");
}

#[test]
fn a_forgotten_version_cannot_enter_the_index_or_become_head() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a", "gone"), ("b", "before")], "one");
    commit(&s, &[("a", "here"), ("b", "after")], "two");
    s.ok(&["forget", "--force", "a"]);
    // Matching bytes on disk cannot replace missing pages and chunks.
    s.write("a", b"gone");
    let head = s.read(".dvn/HEAD");
    let before = files(&s);
    for args in [
        &["restore", "--staged", "--source", "HEAD~1", "--", "a", "b"][..],
        &["reset", "HEAD~1", "--", "a"],
        &["checkout", "--force", "HEAD~1", "--", "a"],
        &["reset", "--hard", "HEAD~1"],
    ] {
        assert_eq!(failed(&s, args), ("forgotten".into(), 2), "{args:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(files(&s), before);
    }
    // Taking a different file from the same commit works.
    s.ok(&["restore", "--staged", "--source", "HEAD~1", "--", "b"]);
    s.ok(&["restore", "b"]);
    assert_eq!(s.read("b"), b"before");
    s.ok(&["fsck"]);
    // An explicit add stores the bytes again. They survive a collection.
    s.ok(&["add", "a"]);
    s.ok(&["gc"]);
    s.ok(&["reset", "--hard", "HEAD~1"]);
    assert_eq!(s.read("a"), b"gone");
    s.ok(&["fsck"]);
}

#[test]
fn a_forgotten_stash_index_cannot_be_applied_or_dropped_by_pop() {
    for other in [false, true] {
        let s = Sandbox::new();
        s.ok(&["init"]);
        commit(&s, &[("a", "base"), ("b", "base")], "one");
        s.write("a", b"forgotten");
        s.ok(&["add", "a"]);
        s.write("a", b"base");
        if other {
            s.write("b", b"keep me");
        }
        s.ok(&["stash"]);
        let preview = json(&s, &["forget", "a"]);
        let stashed = preview.iter().find(|l| l["type"] == "stashed").unwrap();
        assert_eq!(stashed["by"], serde_json::json!(["stash@{0}^2"]));
        assert!(s.ok(&["forget", "a"]).contains("stash@{0}^2"));
        s.ok(&["forget", "--force", "a"]);
        let head = s.read(".dvn/HEAD");
        let before = files(&s);
        assert_eq!(failed(&s, &["stash", "pop"]), ("forgotten".into(), 2));
        for args in [
            ["stash", "apply", "--index"],
            ["stash", "pop", "--index"],
            ["stash", "branch", "back"],
        ] {
            assert_eq!(failed(&s, &args), ("forgotten".into(), 2), "{args:?}");
            assert_eq!(s.read(".dvn/HEAD"), head);
            assert_eq!(files(&s), before);
        }
        if other {
            s.ok(&["stash", "apply"]);
            assert_eq!(s.read("b"), b"keep me");
        }
        assert_eq!(end(&json(&s, &["stash", "list"]))["stashes"], 1);
        s.ok(&["gc"]);
        s.ok(&["fsck"]);
    }
}

/// The same where a commit stops at a file that both sides changed, for its end, its
/// passing over and its undoing.
#[test]
fn the_end_of_a_stopped_commit_is_whole_or_not_begun() {
    for (word, begin) in [
        ("cherry-pick", &["cherry-pick", "main..topic"][..]),
        ("rebase", &["rebase", "main"]),
    ] {
        for command in ["--continue", "--skip", "--abort"] {
            for point in POINTS {
                let (s, _) = lines_of_two(Some("X\n"));
                if word == "rebase" {
                    s.ok(&["switch", "topic"]);
                } else if command == "--abort" {
                    s.write("c.csv", b"mine\n");
                }
                assert_eq!(s.run(begin).status.code(), Some(1));
                if command == "--continue" || command == "--abort" {
                    s.ok(&["restore", "--theirs", "a.csv"]);
                    s.ok(&["add", "a.csv"]);
                }
                let before = (files(&s), messages(&s), s.ok(&["status"]));
                if !crashed(&s, &[word, command], point) {
                    continue;
                }
                for _ in 0..2 {
                    s.ok(&["recover"]);
                }
                s.ok(&["fsck"]);
                let what = format!("{word} {command} {point}");
                let now = (files(&s), messages(&s), s.ok(&["status"]));
                let status = json(&s, &["status"]);
                // Not begun, or a step further: then nothing of the commit is open.
                if now != before && command != "--abort" {
                    let unmerged = &end(&status)["unmerged"];
                    let next = command == "--skip" && end(&status)["applied"] == 2;
                    assert!(unmerged.is_null() || next, "{what}: {}", now.2);
                }
                // Either way it can be undone, and then all is as it was at the start.
                let open = end(&status)["sequence"] == word;
                if open {
                    s.ok(&[word, "--abort"]);
                }
                let status = json(&s, &["status"]);
                assert_eq!(end(&status)["sequence"], Value::Null, "{what}");
                if word == "cherry-pick" && command == "--abort" {
                    assert_eq!(s.read("c.csv"), b"mine\n", "{what}");
                    assert_eq!(short(&s), [" M c.csv"], "{what}");
                } else {
                    assert_eq!(end(&status)["clean"], true, "{what}");
                }
                if open || command == "--abort" {
                    let start: &[u8] = if word == "rebase" { b"C\n" } else { b"X\n" };
                    assert_eq!(s.read("a.csv"), start, "{what}");
                    let at = if word == "rebase" { "t3" } else { "ours" };
                    assert_eq!(messages(&s)[0], at, "{what}");
                }
                s.ok(&["fsck"]);
            }
        }
    }
}

/// Where Git says which data is in place, Git has the commits and their order: dvn
/// rewrites none, puts nothing aside, and keeps no reflog of its own.
#[test]
fn with_git_on_these_are_left_to_git() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a.csv", "1\n")], "one");
    commit(&s, &[("a.csv", "2\n")], "two");
    let before = json(&s, &["reflog"]).len();
    let out = std::process::Command::new("git")
        .arg("init")
        .current_dir(&s.0)
        .output()
        .unwrap();
    assert!(out.status.success());
    s.ok(&["git", "on"]);
    s.write("a.csv", b"3\n");
    for args in [
        &["commit", "--amend", "-m", "again"][..],
        &["cherry-pick", "HEAD~1"],
        &["rebase", "HEAD~1"],
        &["stash"],
        &["stash", "pop"],
    ] {
        assert_eq!(failed(&s, args), ("follows-git".into(), 2), "{args:?}");
    }
    assert_eq!(s.read("a.csv"), b"3\n");
    s.ok(&["commit", "-m", "three"]);
    // Git's own reflog cannot recover this data commit.
    assert_eq!(json(&s, &["reflog"]).len(), before + 1);
    assert_eq!(
        s.ok(&["checkout", "HEAD@{1}", "--output", "-", "--", "a.csv"]),
        "2\n"
    );
    s.ok(&["fsck"]);
}
