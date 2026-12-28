//! What the design left for later: `commit --amend`, the reflog, cherry-pick, rebase and
//! the stash. Each also at every point where it can be interrupted.
use super::{
    Sandbox,
    index::{failed, json, short},
};
use serde_json::Value;
use std::fs;

mod more;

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
fn a_cherry_pick_applies_commits_as_new_ones() {
    let (s, [t1, t2, t3]) = lines_of_two(None);
    // One commit: its change, its message, one parent.
    let done = json(&s, &["cherry-pick", "topic~2"]);
    assert_eq!(end(&done)["cherry_pick"], "done");
    assert_eq!(done[0]["from"], t1.as_str());
    assert_eq!(done[0]["commit"], end(&done)["head"]);
    assert_ne!(tip(&s), t1);
    assert_eq!(messages(&s), ["t1", "ours", "base"]);
    assert_eq!(s.read("a.csv"), b"B\n");
    assert_eq!(s.read("c.csv"), b"M\n");
    let log = json(&s, &["log", "-n", "1"]);
    assert!(!log[0]["merged"].is_array());
    assert_eq!(log[0]["author"], "Ann");
    // A redundant pick needs an explicit decision, including after reopening.
    let (code, again) = lines(&s, &["cherry-pick", "topic~2"]);
    assert_eq!(code, Some(1));
    assert_eq!(end(&again)["cherry_pick"], "stopped");
    assert_eq!(lines(&s, &["cherry-pick", "--continue"]).0, Some(1));
    s.ok(&["cherry-pick", "--skip"]);
    assert_eq!(messages(&s), ["t1", "ours", "base"]);
    // A range, and several.
    s.ok(&["reset", "--hard", "HEAD~1"]);
    let done = json(&s, &["cherry-pick", "main..topic"]);
    assert_eq!(done.len(), 4);
    assert_eq!(done[2]["from"], t3.as_str());
    assert_eq!(messages(&s), ["t3", "t2", "t1", "ours", "base"]);
    assert_eq!(
        (s.read("a.csv"), s.read("b.csv")),
        (b"C\n".to_vec(), b"B\n".to_vec())
    );
    s.ok(&["reset", "--hard", "HEAD~3"]);
    s.ok(&["cherry-pick", &t2, &t1]);
    assert_eq!(messages(&s), ["t1", "t2", "ours", "base"]);
    assert_eq!(end(&json(&s, &["status"]))["clean"], true);
    // What it does not take.
    s.ok(&["reset", "--hard", "HEAD~2"]);
    assert_eq!(failed(&s, &["cherry-pick", "nowhere"]).1, 2);
    assert_eq!(
        failed(&s, &["cherry-pick", "--continue"]),
        ("no-cherry-pick".into(), 2)
    );
    s.write("b.csv", b"staged\n");
    s.ok(&["add", "b.csv"]);
    assert_eq!(
        failed(&s, &["cherry-pick", &t1]),
        ("pending-changes".into(), 3)
    );
    s.ok(&["reset", "--hard"]);
    s.ok(&["merge", "--no-ff", "topic"]);
    let merge = tip(&s);
    s.ok(&["reset", "--hard", "HEAD~1"]);
    assert_eq!(
        failed(&s, &["cherry-pick", &merge]),
        ("unsupported".into(), 2)
    );
    // A working file that is changed and that the commit changes too is not lost.
    s.write("a.csv", b"mine\n");
    assert_eq!(failed(&s, &["cherry-pick", &t1]).1, 3);
    assert_eq!(s.read("a.csv"), b"mine\n");
    assert_eq!(messages(&s), ["ours", "base"]);
    s.ok(&["fsck"]);
}

#[test]
fn undoing_a_cherry_pick_leaves_other_files_alone() {
    let (s, [t1, t2, _]) = lines_of_two(Some("X\n"));
    s.write("c.csv", b"mine\n");
    let before = (files(&s), tip(&s));
    // The first commit changes b. The second stops at a, which we settle.
    assert_eq!(lines(&s, &["cherry-pick", &t2, &t1]).0, Some(1));
    assert_eq!(s.read("b.csv"), b"B\n");
    s.ok(&["restore", "--theirs", "a.csv"]);
    s.ok(&["add", "a.csv"]);
    s.ok(&["cherry-pick", "--abort"]);
    assert_eq!((files(&s), tip(&s)), before);
    assert_eq!(short(&s), [" M c.csv"]);
    // With a gone here, no working file at all needs to be put back.
    s.ok(&["rm", "a.csv"]);
    s.ok(&["commit", "-m", "removed"]);
    assert_eq!(lines(&s, &["cherry-pick", &t1]).0, Some(1));
    s.ok(&["cherry-pick", "--abort"]);
    assert_eq!(s.read("c.csv"), b"mine\n");
    assert_eq!(short(&s), [" M c.csv"]);
    // Once we have taken their file and staged it, it belongs to the cherry-pick.
    assert_eq!(lines(&s, &["cherry-pick", &t1]).0, Some(1));
    s.ok(&["restore", "--theirs", "a.csv"]);
    s.ok(&["add", "a.csv"]);
    s.ok(&["cherry-pick", "--abort"]);
    assert!(!s.0.join("a.csv").exists());
    assert_eq!(short(&s), [" M c.csv"]);
    s.ok(&["fsck"]);
}

#[test]
fn a_cherry_pick_stops_where_both_sides_changed_a_file() {
    let (s, [t1, _, _]) = lines_of_two(Some("X\n"));
    let before = (files(&s), messages(&s));
    let (code, stopped) = lines(&s, &["cherry-pick", "main..topic"]);
    assert_eq!(code, Some(1));
    assert_eq!(end(&stopped)["cherry_pick"], "stopped");
    assert_eq!(end(&stopped)["stopped"], t1.as_str());
    assert_eq!(end(&stopped)["left"], 2);
    assert_eq!(s.read("a.csv"), b"X\n");
    let status = json(&s, &["status"]);
    assert_eq!(end(&status)["sequence"], "cherry-pick");
    assert_eq!(end(&status)["applied"], 0);
    assert_eq!(end(&status)["unmerged"], 1);
    assert_eq!(end(&status)["merging"], Value::Null);
    assert_eq!(end(&status)["clean"], false);
    assert!(s.ok(&["status"]).contains("dvn cherry-pick --continue"));
    // Nothing else begins, and it does not go on, until the file is settled.
    for refused in [
        &["switch", "topic"][..],
        &["merge", "topic"],
        &["merge", "--continue"],
        &["merge", "--abort"],
        &["rebase", "topic"],
        &["rebase", "--continue"],
        &["reset", "--hard"],
        &["cherry-pick", "topic"],
        &["stash"],
        &["commit", "--amend", "-m", "x"],
    ] {
        assert_eq!(
            failed(&s, refused),
            ("cherry-pick-in-progress".into(), 3),
            "{refused:?}"
        );
    }
    assert_eq!(
        failed(&s, &["cherry-pick", "--continue"]),
        ("unmerged".into(), 3)
    );
    // Settled with their side, it goes on to the end.
    s.ok(&["restore", "--theirs", "a.csv"]);
    s.ok(&["add", "a.csv"]);
    let done = json(&s, &["cherry-pick", "--continue"]);
    assert_eq!(end(&done)["cherry_pick"], "done");
    assert_eq!(done.len(), 4);
    assert_eq!(messages(&s), ["t3", "t2", "t1", "ours", "base"]);
    assert_eq!(
        (s.read("a.csv"), s.read("b.csv")),
        (b"C\n".to_vec(), b"B\n".to_vec())
    );
    let status = json(&s, &["status"]);
    assert_eq!(end(&status)["clean"], true);
    assert_eq!(end(&status)["sequence"], Value::Null);
    assert!(
        !json(&s, &["log", "-n", "3"])
            .iter()
            .any(|c| c["merged"].is_array())
    );
    // Passed over, the next commit that changes the file stops as well. Undone, all is
    // as it was before.
    s.ok(&["reset", "--hard", "HEAD~3"]);
    assert_eq!((files(&s), messages(&s)), before);
    assert_eq!(lines(&s, &["cherry-pick", "main..topic"]).0, Some(1));
    let (code, skipped) = lines(&s, &["cherry-pick", "--skip"]);
    assert_eq!(code, Some(1));
    assert_eq!(end(&skipped)["left"], 0);
    assert_eq!(messages(&s), ["t2", "ours", "base"]);
    assert_eq!(end(&json(&s, &["status"]))["applied"], 2);
    let undone = json(&s, &["cherry-pick", "--abort"]);
    assert_eq!(end(&undone)["cherry_pick"], "aborted");
    assert_eq!((files(&s), messages(&s)), before);
    assert_eq!(end(&json(&s, &["status"]))["clean"], true);
    // The commit can be made by hand, as in Git, and settled as what is here already.
    assert_eq!(lines(&s, &["cherry-pick", &t1]).0, Some(1));
    s.write("a.csv", b"both\n");
    s.ok(&["add", "a.csv"]);
    s.ok(&["commit", "-m", "by hand"]);
    let status = json(&s, &["status"]);
    assert_eq!(end(&status)["sequence"], Value::Null);
    assert_eq!(end(&status)["clean"], true);
    assert_eq!(messages(&s), ["by hand", "ours", "base"]);
    assert!(!json(&s, &["log", "-n", "1"])[0]["merged"].is_array());
    s.ok(&["reset", "--hard", "HEAD~1"]);
    assert_eq!(lines(&s, &["cherry-pick", &t1]).0, Some(1));
    s.ok(&["add", "a.csv"]);
    assert_eq!(lines(&s, &["cherry-pick", "--continue"]).0, Some(1));
    let done = json(&s, &["cherry-pick", "--skip"]);
    assert_eq!(done[0]["commit"], Value::Null);
    assert_eq!((files(&s), messages(&s)), before);
    s.ok(&["fsck"]);
}

#[test]
fn a_rebase_puts_the_commits_of_a_branch_after_another_commit() {
    let (s, [_, t2, t3]) = lines_of_two(None);
    let ours = tip(&s);
    assert_eq!(failed(&s, &["rebase"]), ("no-upstream".into(), 2));
    assert_eq!(
        failed(&s, &["rebase", "--continue"]),
        ("no-rebase".into(), 2)
    );
    // BRANCH is switched to first.
    let done = json(&s, &["rebase", "main", "topic"]);
    assert_eq!(end(&done)["rebase"], "done");
    assert_eq!(end(&done)["branch"], "topic");
    assert_eq!(done.len(), 4);
    assert_eq!(messages(&s), ["t3", "t2", "t1", "ours", "base"]);
    assert_eq!(s.read("c.csv"), b"M\n");
    assert_eq!(
        (s.read("a.csv"), s.read("b.csv")),
        (b"C\n".to_vec(), b"B\n".to_vec())
    );
    let status = json(&s, &["status"]);
    assert_eq!(end(&status)["branch"], "topic");
    assert_eq!(end(&status)["clean"], true);
    assert_eq!(json(&s, &["log", "-n", "1"])[0]["author"], "Ann");
    let rebased = tip(&s);
    assert_ne!(rebased, t3);
    // Again there is nothing to do, and main only moves forward.
    assert_eq!(end(&json(&s, &["rebase", "main"]))["rebase"], "up-to-date");
    s.ok(&["switch", "main"]);
    assert_eq!(tip(&s), ours);
    let forward = json(&s, &["rebase", "topic"]);
    assert_eq!(end(&forward)["rebase"], "forward");
    assert_eq!(tip(&s), rebased);
    // The old commits are kept by the reflog, and come back.
    s.ok(&["gc"]);
    s.ok(&["switch", "topic"]);
    s.ok(&["reset", "--hard", &t3]);
    assert_eq!(messages(&s), ["t3", "t2", "t1", "base"]);
    s.ok(&["switch", "main"]);
    s.ok(&["reset", "--hard", &ours]);
    s.ok(&["switch", "topic"]);
    // --onto takes only what comes after UPSTREAM.
    s.ok(&["reset", "--hard", &t2]);
    let done = json(&s, &["rebase", "--onto", "main", "topic~1"]);
    assert_eq!(done.len(), 2);
    assert_eq!(messages(&s), ["t2", "ours", "base"]);
    assert_eq!(
        (s.read("a.csv"), s.read("b.csv")),
        (b"A\n".to_vec(), b"B\n".to_vec())
    );
    // A file that is not committed stops it before it begins.
    s.ok(&["reset", "--hard", &t3]);
    s.write("b.csv", b"dirty\n");
    assert_eq!(
        failed(&s, &["rebase", "main"]),
        ("pending-changes".into(), 3)
    );
    assert_eq!(s.read("b.csv"), b"dirty\n");
    assert_eq!(tip(&s), t3);
    s.ok(&["fsck"]);
}

#[test]
fn a_rebase_stops_where_both_sides_changed_a_file() {
    let (s, [t1, _, t3]) = lines_of_two(Some("X\n"));
    s.ok(&["switch", "topic"]);
    let before = (files(&s), messages(&s));
    let (code, stopped) = lines(&s, &["rebase", "main"]);
    assert_eq!(code, Some(1));
    assert_eq!(end(&stopped)["rebase"], "stopped");
    assert_eq!(end(&stopped)["stopped"], t1.as_str());
    assert_eq!(end(&stopped)["left"], 2);
    let status = json(&s, &["status"]);
    assert_eq!(end(&status)["sequence"], "rebase");
    assert_eq!(end(&status)["branch"], Value::Null);
    assert_eq!(end(&status)["unmerged"], 1);
    assert_eq!(messages(&s), ["ours", "base"]);
    assert_eq!(s.read("a.csv"), b"X\n");
    for refused in [
        &["switch", "main"][..],
        &["merge", "main"],
        &["cherry-pick", "main"],
        &["cherry-pick", "--continue"],
        &["reset", "--hard"],
        &["rebase", "main"],
        &["stash"],
    ] {
        assert_eq!(
            failed(&s, refused),
            ("rebase-in-progress".into(), 3),
            "{refused:?}"
        );
    }
    // The branch is where it was until the end, so undoing is going back to it.
    let undone = json(&s, &["rebase", "--abort"]);
    assert_eq!(end(&undone)["rebase"], "aborted");
    assert_eq!(end(&undone)["branch"], "topic");
    assert_eq!((files(&s), messages(&s)), before);
    assert_eq!(tip(&s), t3);
    assert_eq!(end(&json(&s, &["status"]))["clean"], true);
    // Settled, it goes on to the end and the branch names the new commits.
    assert_eq!(lines(&s, &["rebase", "main"]).0, Some(1));
    s.ok(&["restore", "--theirs", "a.csv"]);
    s.ok(&["add", "a.csv"]);
    let done = json(&s, &["rebase", "--continue"]);
    assert_eq!(end(&done)["rebase"], "done");
    assert_eq!(end(&done)["branch"], "topic");
    assert_eq!(messages(&s), ["t3", "t2", "t1", "ours", "base"]);
    assert_eq!(
        (s.read("a.csv"), s.read("c.csv")),
        (b"C\n".to_vec(), b"M\n".to_vec())
    );
    let status = json(&s, &["status"]);
    assert_eq!(end(&status)["branch"], "topic");
    assert_eq!(end(&status)["sequence"], Value::Null);
    assert_eq!(end(&status)["clean"], true);
    // Passed over twice, only the commit that fits is left of the branch.
    s.ok(&["reset", "--hard", &t3]);
    assert_eq!(lines(&s, &["rebase", "main"]).0, Some(1));
    assert_eq!(lines(&s, &["rebase", "--skip"]).0, Some(1));
    let done = json(&s, &["rebase", "--skip"]);
    assert_eq!(end(&done)["rebase"], "done");
    assert_eq!(messages(&s), ["t2", "ours", "base"]);
    assert_eq!(s.read("a.csv"), b"X\n");
    assert_eq!(end(&json(&s, &["status"]))["branch"], "topic");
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

/// A cherry-pick or a rebase that is stopped at any point is, once the repository is
/// opened again, at a step from which it goes on to the same end or back to the start.
#[test]
fn a_sequence_that_is_interrupted_goes_on_or_back() {
    for rebase in [false, true] {
        let (word, begin): (&str, &[&str]) = match rebase {
            true => ("rebase", &["rebase", "main"]),
            false => ("cherry-pick", &["cherry-pick", "main..topic"]),
        };
        let start = || {
            let (s, _) = lines_of_two(None);
            if rebase {
                s.ok(&["switch", "topic"]);
            }
            s
        };
        let whole = start();
        whole.ok(begin);
        let after = (files(&whole), messages(&whole));
        for point in POINTS {
            for back in [false, true] {
                let s = start();
                let before = (files(&s), messages(&s));
                // Each command is stopped at the point, three times at most.
                let mut stopped = 0;
                let mut next: Vec<&str> = begin.to_vec();
                while stopped < 3 && crashed(&s, &next, point) {
                    stopped += 1;
                    for _ in 0..2 {
                        s.ok(&["recover"]);
                    }
                    s.ok(&["fsck"]);
                    let status = json(&s, &["status"]);
                    next = match end(&status)["sequence"] == word {
                        true => {
                            assert_eq!(end(&status)["unmerged"], Value::Null, "{word} {point}");
                            vec![word, "--continue"]
                        }
                        false => begin.to_vec(),
                    };
                }
                s.ok(&["fsck"]);
                let status = json(&s, &["status"]);
                let open = end(&status)["sequence"] == word;
                let what = format!("{word} {point} {back} {stopped}");
                match (open, back) {
                    (true, true) => {
                        s.ok(&[word, "--abort"]);
                        assert_eq!((files(&s), messages(&s)), before, "{what}")
                    }
                    (true, false) => {
                        s.ok(&[word, "--continue"]);
                        assert_eq!((files(&s), messages(&s)), after, "{what}")
                    }
                    (false, _) => {
                        let now = (files(&s), messages(&s));
                        assert!(now == before || now == after, "{what}: {now:?}");
                        if now == before {
                            s.ok(begin);
                            assert_eq!((files(&s), messages(&s)), after, "{what}")
                        }
                    }
                }
                let status = json(&s, &["status"]);
                assert_eq!(end(&status)["clean"], true, "{what}");
                assert_eq!(end(&status)["sequence"], Value::Null, "{what}");
                if rebase {
                    assert_eq!(end(&status)["branch"], "topic", "{what}")
                }
                s.ok(&["fsck"]);
            }
        }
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

#[test]
fn replay_uses_the_change_and_not_only_the_result() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let base = commit(&s, &[("data.csv", "x\n1\n")], "base");
    s.ok(&["branch", "topic"]);
    commit(&s, &[("data.csv", "x\n2\n")], "same change");
    commit(&s, &[("data.csv", "x\n3\n")], "later");
    s.ok(&["switch", "topic"]);
    commit(&s, &[("data.csv", "x\n2\n")], "my copy");
    commit(&s, &[("notes.csv", "x\n2\n")], "mine");
    s.ok(&["rebase", "main"]);
    assert_eq!(messages(&s), ["mine", "later", "same change", "base"]);
    assert_eq!(s.read("data.csv"), b"x\n3\n");
    s.ok(&["reset", "--hard", &base]);
    commit(&s, &[("data.csv", "x\n2 \n")], "extra space");
    assert_eq!(lines(&s, &["rebase", "main"]).0, Some(1));
    s.ok(&["rebase", "--abort"]);
    assert_eq!(s.read("data.csv"), b"x\n2 \n");
    s.ok(&["reset", "--hard", &base]);
    s.ok(&["revert", "HEAD"]);
    assert!(!s.0.join("data.csv").exists());
    s.ok(&["revert", "HEAD"]);
    assert_eq!(s.read("data.csv"), b"x\n1\n");
    s.ok(&["fsck"]);
}

#[test]
fn an_empty_middle_pick_keeps_the_remaining_commits() {
    let (s, [one, two, _]) = lines_of_two(None);
    assert_eq!(lines(&s, &["cherry-pick", &one, &one, &two]).0, Some(1));
    s.ok(&["cherry-pick", "--skip"]);
    assert_eq!(messages(&s), ["t2", "t1", "ours", "base"]);
    assert_eq!(lines(&s, &["cherry-pick", "HEAD"]).0, Some(1));
    s.ok(&["cherry-pick", "--abort"]);
    assert_eq!(messages(&s), ["t2", "t1", "ours", "base"]);
    s.ok(&["fsck"]);
}
