//! Git options, branch reflogs and stashing selected files.
use super::{commit, end, tip};
use crate::{
    Sandbox,
    index::{failed, json},
};
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

/// Run dvn in a folder.
fn at(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(args)
        .current_dir(dir)
        .env("DVN_AUTHOR", "Ann")
        .output()
        .unwrap()
}
fn fine(dir: &Path, args: &[&str]) -> String {
    let out = at(dir, args);
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}
fn save(dir: &Path, changes: &[(&str, &str)], message: &str) {
    for (name, content) in changes {
        fs::write(dir.join(name), content).unwrap()
    }
    fine(dir, &["add", "-A"]);
    fine(dir, &["commit", "-m", message]);
}
fn subjects(dir: &Path) -> Vec<String> {
    let log = fine(dir, &["--json", "log"]);
    let all: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let message = |c: &Value| c["message"].as_str().unwrap().to_string();
    all[..all.len() - 1].iter().map(message).collect()
}
/// The first line of `status -sb`.
fn where_at(dir: &Path) -> String {
    let said = fine(dir, &["status", "-sb"]);
    said.lines().next().unwrap().to_string()
}

#[test]
fn the_small_options_of_git_do_what_they_do_there() {
    let all = Sandbox::new();
    let (hub, one, two) = (all.0.join("hub"), all.0.join("one"), all.0.join("two"));
    fine(&all.0, &["init", "--bare", "hub"]);
    fine(&all.0, &["clone", "hub", "one"]);
    // HEAD was nowhere else yet.
    let out = at(&one, &["switch", "-"]);
    assert_eq!(out.status.code(), Some(2));
    save(&one, &[("a.csv", "1\n")], "first");
    fine(&one, &["push", "-u", "origin", "main"]);
    assert_eq!(where_at(&one), "## main...origin/main");
    fine(&one, &["switch", "-c", "side"]);
    assert_eq!(where_at(&one), "## side");
    save(&one, &[("b.csv", "1\n")], "on side");
    // `-` is where HEAD was before, each time.
    fine(&one, &["switch", "-"]);
    assert_eq!(where_at(&one), "## main...origin/main");
    fine(&one, &["switch", "-"]);
    assert_eq!(where_at(&one), "## side");
    fine(&one, &["switch", "-"]);
    save(&one, &[("a.csv", "2\n")], "second");
    assert_eq!(where_at(&one), "## main...origin/main [ahead 1]");
    // Every branch at once.
    let pushed = fine(&one, &["--json", "push", "--all", "origin"]);
    let pushed: Vec<Value> = pushed
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(pushed.last().unwrap()["branches"], 2, "{pushed:?}");
    assert_eq!(where_at(&one), "## main...origin/main");
    // A clone that starts on another branch than the one the other is on.
    fine(&all.0, &["clone", "-b", "side", "hub", "two"]);
    assert_eq!(where_at(&two), "## side...origin/side");
    assert_eq!(subjects(&two), ["on side", "first"]);
    assert!(fine(&two, &["branch", "-v"]).contains("side"));
    let out = at(&all.0, &["--json", "clone", "-b", "nope", "hub", "three"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(!all.0.join("three").join(".dvn").exists());
    // -b belongs to the short form.
    assert_eq!(at(&two, &["status", "-b"]).status.code(), Some(2));
    // Both sides go on, and the pull puts what is here after what came.
    fine(&one, &["switch", "side"]);
    fine(&one, &["branch", "-u", "origin/side"]);
    save(&one, &[("b.csv", "2\n")], "theirs");
    fine(&one, &["push"]);
    save(&two, &[("c.csv", "1\n")], "mine");
    assert_eq!(where_at(&two), "## side...origin/side [ahead 1]");
    assert_eq!(
        at(&two, &["pull", "--rebase", "--ff-only"]).status.code(),
        Some(2)
    );
    fine(&two, &["pull", "--rebase"]);
    assert_eq!(subjects(&two), ["mine", "theirs", "on side", "first"]);
    assert_eq!(where_at(&two), "## side...origin/side [ahead 1]");
    assert_eq!(fs::read_to_string(two.join("b.csv")).unwrap(), "2\n");
    fine(&two, &["push"]);
    // Where both changed one file, it stops as a rebase does.
    save(&one, &[("b.csv", "3\n")], "theirs again");
    fine(&one, &["pull", "--rebase"]);
    fine(&one, &["push"]);
    save(&two, &[("b.csv", "mine\n")], "mine again");
    assert_eq!(at(&two, &["pull", "-r"]).status.code(), Some(1));
    fs::write(two.join("b.csv"), "both\n").unwrap();
    fine(&two, &["add", "b.csv"]);
    fine(&two, &["rebase", "--continue"]);
    assert_eq!(subjects(&two)[..2], ["mine again", "theirs again"]);
    assert_eq!(where_at(&two), "## side...origin/side [ahead 1]");
    fine(&two, &["fsck"]);
    let _ = hub;
}

#[test]
fn each_branch_has_a_reflog_of_its_own() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let first = commit(&s, &[("a.csv", "1\n")], "first");
    let second = commit(&s, &[("a.csv", "2\n")], "second");
    let log = json(&s, &["reflog", "main"]);
    assert_eq!(end(&log)["entries"], 2);
    assert_eq!(log[0]["commit"], second.as_str());
    assert_eq!(log[0]["what"], "commit: second");
    assert_eq!(log[1]["from"], Value::Null);
    assert!(s.ok(&["reflog", "show", "main"]).contains("main@{0}"));
    // NAME@{N} is where the branch was.
    s.ok(&["branch", "Topic/X", "main@{1}"]);
    let file = s.0.join(".dvn/logs/heads/=%54opic%2F%58");
    assert!(file.is_file());
    s.ok(&["switch", "Topic/X"]);
    assert_eq!(tip(&s), first);
    let third = commit(&s, &[("b.csv", "1\n")], "third");
    assert_eq!(end(&json(&s, &["reflog", "Topic/X"]))["entries"], 2);
    // The reflog of main has nothing of that, and HEAD has all of it.
    assert_eq!(end(&json(&s, &["reflog", "main"]))["entries"], 2);
    assert!(end(&json(&s, &["reflog"]))["entries"].as_u64().unwrap() > 3);
    s.ok(&["switch", "main"]);
    // A branch that was moved back finds its way again, also after HEAD went elsewhere.
    s.ok(&["reset", "--hard", "main@{1}"]);
    assert_eq!(tip(&s), first);
    s.ok(&["switch", "Topic/X"]);
    s.ok(&["switch", "main"]);
    s.ok(&["reset", "--hard", "main@{1}"]);
    assert_eq!(tip(&s), second);
    // What only the reflog of a branch names is kept.
    s.ok(&["switch", "Topic/X"]);
    s.ok(&["reset", "--hard", &first]);
    s.ok(&["gc"]);
    s.ok(&["reset", "--hard", "Topic/X@{1}"]);
    assert_eq!(tip(&s), third);
    s.ok(&["fsck"]);
    // No such reflog, no such entry, and a number is a number.
    assert_eq!(
        failed(&s, &["reflog", "nope"]),
        ("unknown-revision".into(), 2)
    );
    assert_eq!(failed(&s, &["switch", "--detach", "nope@{0}"]).1, 2);
    assert_eq!(failed(&s, &["switch", "--detach", "main@{9}"]).1, 2);
    assert_eq!(failed(&s, &["switch", "--detach", "main@{x}"]).1, 2);
    // The reflog of a branch goes with the branch, and all go when they are told to.
    s.ok(&["switch", "main"]);
    s.ok(&["branch", "-D", "Topic/X"]);
    assert!(!file.exists());
    s.ok(&["reflog", "expire", "--expire=now", "--all"]);
    assert_eq!(end(&json(&s, &["reflog", "main"]))["entries"], 0);
    assert_eq!(failed(&s, &["switch", "--detach", "main@{0}"]).1, 2);
    // A new entry after that is the first.
    commit(&s, &[("a.csv", "3\n")], "fourth");
    assert_eq!(end(&json(&s, &["reflog", "main"]))["entries"], 1);
}

/// Run a command with these lines as what is typed.
fn typed(s: &Sandbox, args: &[&str], said: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(args)
        .current_dir(&s.0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(said.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}
fn stashes(s: &Sandbox) -> u64 {
    end(&json(s, &["stash", "list"]))["stashes"]
        .as_u64()
        .unwrap()
}
fn text(s: &Sandbox, name: &str) -> String {
    String::from_utf8(s.read(name)).unwrap()
}

fn edit_with_same_time(s: &Sandbox) {
    let path = s.0.join("a.csv");
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    s.write("a.csv", b"2\n");
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
}

#[test]
fn nothing_staged_even_when_size_and_time_match() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let first = commit(&s, &[("a.csv", "1\n")], "first");
    edit_with_same_time(&s);
    let err = failed(&s, &["commit", "-m", "second"]);
    assert_eq!(err, ("nothing-staged".into(), 3));
    assert_eq!(tip(&s), first);
    assert_eq!(text(&s, "a.csv"), "2\n");
}

#[test]
fn stash_asks_about_a_version_in_the_index_alone() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a.csv", "1\n"), ("b.csv", "1\n")], "first");
    s.write("a.csv", b"2\n");
    s.ok(&["add", "a.csv"]);
    s.write("a.csv", b"1\n");
    s.write("b.csv", b"3\n");
    let out = typed(&s, &["stash", "-p"], "y\nn\n");
    assert!(out.status.success());
    let asked = String::from_utf8(out.stderr).unwrap();
    assert!(asked.contains("Stash a.csv (staged)"), "{asked}");
    assert!(asked.contains("Stash b.csv (modified)"), "{asked}");
    assert_eq!(text(&s, "b.csv"), "3\n");
    assert_eq!(stashes(&s), 1);
    s.ok(&["gc"]);
    s.ok(&["stash", "pop", "--index"]);
    assert_eq!(text(&s, "a.csv"), "1\n");
    s.ok(&["restore", "a.csv"]);
    assert_eq!(text(&s, "a.csv"), "2\n");
    assert_eq!(text(&s, "b.csv"), "3\n");
}

#[test]
fn stash_asks_once_for_a_staged_removal_with_a_new_working_file() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a.csv", "1\n")], "first");
    s.ok(&["rm", "--cached", "a.csv"]);
    s.write("a.csv", b"2\n");
    let out = typed(&s, &["stash", "-p", "-u"], "n\ny\n");
    assert!(out.status.success());
    let asked = String::from_utf8(out.stderr).unwrap();
    assert_eq!(asked.matches("Stash a.csv").count(), 1, "{asked}");
    assert_eq!(stashes(&s), 0);
    assert_eq!(text(&s, "a.csv"), "2\n");
    assert!(typed(&s, &["stash", "-p", "-u"], "y\n").status.success());
    assert_eq!(text(&s, "a.csv"), "1\n");
    s.ok(&["stash", "pop", "--index"]);
    assert_eq!(text(&s, "a.csv"), "2\n");
    assert_eq!(crate::index::short(&s), ["?? a.csv", "D  a.csv"]);
}

#[test]
fn stash_asks_even_when_size_and_time_match() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a.csv", "1\n")], "first");
    edit_with_same_time(&s);
    let out = typed(&s, &["stash", "-p"], "y\n");
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Stash a.csv"));
    assert_eq!(text(&s, "a.csv"), "1\n");
    s.ok(&["stash", "pop"]);
    assert_eq!(text(&s, "a.csv"), "2\n");
}

#[test]
fn rebase_stops_even_when_size_and_time_match() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    commit(&s, &[("a.csv", "1\n")], "first");
    s.ok(&["branch", "topic"]);
    commit(&s, &[("b.csv", "1\n")], "main");
    s.ok(&["switch", "topic"]);
    // Neither branch changes a.csv, so switching alone would allow this edit.
    let before = commit(&s, &[("c.csv", "1\n")], "topic");
    edit_with_same_time(&s);
    let err = failed(&s, &["rebase", "main"]);
    assert_eq!(err, ("pending-changes".into(), 3));
    assert_eq!(tip(&s), before);
    assert!(!s.0.join("b.csv").exists());
    assert_eq!(text(&s, "a.csv"), "2\n");
    s.ok(&["stash"]);
    s.ok(&["rebase", "main"]);
    s.ok(&["stash", "pop"]);
    assert_eq!(text(&s, "a.csv"), "2\n");
}

#[test]
fn a_stash_takes_only_the_files_that_are_named_or_chosen() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("d")).unwrap();
    commit(
        &s,
        &[("a.csv", "1\n"), ("b.csv", "1\n"), ("d/c.csv", "1\n")],
        "first",
    );
    s.write("a.csv", b"2\n");
    s.write("b.csv", b"2\n");
    s.write("d/c.csv", b"2\n");
    s.ok(&["add", "b.csv"]);
    // One file: the others stay as they are, staged or not.
    s.ok(&["stash", "push", "a.csv"]);
    assert_eq!(stashes(&s), 1);
    assert_eq!(
        (text(&s, "a.csv"), text(&s, "b.csv")),
        ("1\n".into(), "2\n".into())
    );
    assert_eq!(text(&s, "d/c.csv"), "2\n");
    let status = s.ok(&["status", "-s"]);
    assert!(
        status.contains("M  b.csv") && status.contains(" M d/c.csv"),
        "{status}"
    );
    assert!(!status.contains("a.csv"), "{status}");
    // A folder, and what was staged of it comes back staged with --index.
    s.ok(&["add", "d"]);
    s.ok(&["stash", "push", "-m", "the folder", "d"]);
    assert_eq!(text(&s, "d/c.csv"), "1\n");
    assert_eq!(text(&s, "b.csv"), "2\n");
    s.ok(&["stash", "pop", "--index"]);
    assert!(s.ok(&["status", "-s"]).contains("M  d/c.csv"));
    s.ok(&["stash", "pop"]);
    assert_eq!(text(&s, "a.csv"), "2\n");
    assert_eq!(stashes(&s), 0);
    // A file that is not tracked, by its name.
    s.write("new.csv", b"n\n");
    s.ok(&["stash", "push", "-u", "new.csv"]);
    assert!(!s.0.join("new.csv").exists());
    assert_eq!(text(&s, "a.csv"), "2\n");
    s.ok(&["stash", "pop"]);
    assert_eq!(text(&s, "new.csv"), "n\n");
    s.remove("new.csv");
    // A name that is no file here.
    assert_ne!(s.run(&["stash", "push", "nope.csv"]).status.code(), Some(0));
    assert_eq!(stashes(&s), 0);
    // Asked file by file: a.csv yes, b.csv no, and the rest not at all.
    let out = typed(&s, &["stash", "-p"], "?\ny\nn\nq\n");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let asked = String::from_utf8(out.stderr).unwrap();
    assert!(
        asked.contains("Stash a.csv") && asked.contains("y - stash this file"),
        "{asked}"
    );
    assert_eq!(stashes(&s), 1);
    assert_eq!(
        (text(&s, "a.csv"), text(&s, "b.csv")),
        ("1\n".into(), "2\n".into())
    );
    assert_eq!(text(&s, "d/c.csv"), "2\n");
    // No to all, and no answer at all, put nothing aside.
    assert!(
        typed(&s, &["stash", "push", "--patch"], "d\n")
            .status
            .success()
    );
    assert!(typed(&s, &["stash", "-p"], "").status.success());
    assert_eq!(stashes(&s), 1);
    assert_eq!(text(&s, "b.csv"), "2\n");
    // All that follow.
    assert!(typed(&s, &["stash", "-p"], "a\n").status.success());
    assert_eq!(stashes(&s), 2);
    assert_eq!(end(&json(&s, &["status"]))["clean"], true);
    s.ok(&["stash", "pop"]);
    s.ok(&["stash", "pop"]);
    assert_eq!(text(&s, "a.csv"), "2\n");
    assert_eq!(text(&s, "d/c.csv"), "2\n");
    // Names and -p do not go together.
    assert_eq!(
        s.run(&["stash", "push", "-p", "a.csv"]).status.code(),
        Some(2)
    );
    s.ok(&["fsck"]);
}
