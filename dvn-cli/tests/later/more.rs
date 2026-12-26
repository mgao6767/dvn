//! What came after: the options of Git that were missing, a reflog for each branch, a
//! stash of some files, and a rebase that is told what to do with each commit.
use super::{POINTS, commit, end, files, lines, lines_of_two, messages, tip};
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

/// A sandbox with an editor that puts this list in place of the one it is given. Each
/// line is a command and the number of a commit of `ids`.
struct Told {
    list: std::path::PathBuf,
    editor: String,
}
impl Told {
    fn new(s: &Sandbox) -> Self {
        let list = s.0.with_extension("todo");
        let editor = match cfg!(windows) {
            true => format!("cmd /C copy /Y '{}'", list.display()),
            false => format!("cp '{}'", list.display()),
        };
        Self { list, editor }
    }
    fn say(&self, ids: &[String], steps: &[(&str, usize)]) {
        let mut text = String::from("# a comment\n\n");
        for (word, n) in steps {
            text += &format!("{word} {} whatever\n", &ids[*n][..12])
        }
        fs::write(&self.list, text).unwrap()
    }
    fn command(&self, s: &Sandbox, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
        command
            .args(args)
            .current_dir(&s.0)
            .env("GIT_SEQUENCE_EDITOR", &self.editor)
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        command
    }
    fn run(&self, s: &Sandbox, args: &[&str]) -> Option<i32> {
        let out = self.command(s, args).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(!said.contains("did not start"), "{said}");
        out.status.code()
    }
}
impl Drop for Told {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.list);
    }
}
fn clean_on_topic(s: &Sandbox) {
    let status = json(s, &["status"]);
    assert_eq!(end(&status)["clean"], true);
    assert_eq!(end(&status)["sequence"], Value::Null);
    assert_eq!(end(&status)["branch"], "topic");
    s.ok(&["fsck"]);
}

#[test]
fn a_rebase_does_with_each_commit_what_the_list_says() {
    // Another order, and two commits as one with both messages.
    let (s, ids) = lines_of_two(None);
    let told = Told::new(&s);
    s.ok(&["switch", "topic"]);
    told.say(&ids, &[("pick", 1), ("p", 0), ("squash", 2)]);
    assert_eq!(told.run(&s, &["rebase", "-i", "main"]), Some(0));
    assert_eq!(messages(&s), ["t1\n\nt3", "t2", "ours", "base"]);
    let all = [("a.csv", "C\n"), ("b.csv", "B\n"), ("c.csv", "M\n")];
    let all: Vec<(String, String)> = all
        .iter()
        .map(|(n, c)| (n.to_string(), c.to_string()))
        .collect();
    assert_eq!(files(&s), all);
    clean_on_topic(&s);
    // The branch as it was is in its reflog.
    s.ok(&["reset", "--hard", "topic@{1}"]);
    assert_eq!(tip(&s), ids[2]);

    // A commit that is left out, by its line or by the word, and one under the message
    // of the one before.
    told.say(&ids, &[("pick", 0), ("drop", 1), ("fixup", 2)]);
    assert_eq!(told.run(&s, &["rebase", "--interactive", "main"]), Some(0));
    assert_eq!(messages(&s), ["t1", "ours", "base"]);
    assert_eq!(String::from_utf8(s.read("b.csv")).unwrap(), "A\n");
    assert_eq!(String::from_utf8(s.read("a.csv")).unwrap(), "C\n");
    clean_on_topic(&s);
    s.ok(&["reset", "--hard", "topic@{1}"]);

    // A list as it was given, on the commit that the branch starts at, changes nothing.
    let base = json(&s, &["log"]);
    let base = base[3]["id"].as_str().unwrap().to_string();
    told.say(&ids, &[("pick", 0), ("pick", 1), ("pick", 2)]);
    assert_eq!(told.run(&s, &["rebase", "-i", &base]), Some(0));
    assert_eq!(tip(&s), ids[2]);
    clean_on_topic(&s);

    // It waits after a commit for another message, or for changes.
    told.say(&ids, &[("reword", 0), ("edit", 1), ("pick", 2)]);
    let (code, said) = {
        let out = told
            .command(&s, &["--json", "rebase", "-i", "main"])
            .stdout(Stdio::piped())
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let all: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (out.status.code(), all)
    };
    assert_eq!(code, Some(0));
    assert_eq!(end(&said)["rebase"], "paused");
    assert_eq!(end(&said)["left"], 2);
    assert_eq!(end(&json(&s, &["status"]))["sequence"], "rebase");
    s.ok(&["commit", "--amend", "-m", "t1 said better"]);
    let (code, said) = lines(&s, &["rebase", "--continue"]);
    assert_eq!(
        (code, &end(&said)["rebase"]),
        (Some(0), &Value::from("paused"))
    );
    s.write("d.csv", b"more\n");
    s.ok(&["add", "d.csv"]);
    s.ok(&["commit", "--amend"]);
    s.ok(&["rebase", "--continue"]);
    assert_eq!(messages(&s), ["t3", "t2", "t1 said better", "ours", "base"]);
    assert_eq!(String::from_utf8(s.read("d.csv")).unwrap(), "more\n");
    clean_on_topic(&s);
    // While it waits, going back is going back to all as it was.
    s.ok(&["reset", "--hard", &ids[2]]);
    told.say(&ids, &[("edit", 0), ("pick", 1), ("pick", 2)]);
    assert_eq!(told.run(&s, &["rebase", "-i", "main"]), Some(0));
    s.ok(&["rebase", "--abort"]);
    assert_eq!(tip(&s), ids[2]);
    clean_on_topic(&s);
}

#[test]
fn a_list_that_is_wrong_changes_nothing() {
    let (s, ids) = lines_of_two(None);
    let told = Told::new(&s);
    s.ok(&["switch", "topic"]);
    let wrong: [&[(&str, usize)]; 4] = [
        &[("pick", 0), ("mend", 1)],
        &[("squash", 0), ("pick", 1)],
        &[("pick", 0), ("pick", 0)],
        &[("drop", 0), ("drop", 1), ("drop", 2)],
    ];
    for steps in wrong {
        told.say(&ids, steps);
        assert_eq!(
            told.run(&s, &["rebase", "-i", "main"]),
            Some(2),
            "{steps:?}"
        );
        assert_eq!(tip(&s), ids[2]);
        clean_on_topic(&s);
    }
    // A commit that is none of them, and a line without one.
    fs::write(&told.list, format!("pick {}\n", "0".repeat(12))).unwrap();
    assert_eq!(told.run(&s, &["rebase", "-i", "main"]), Some(2));
    fs::write(&told.list, "pick\n").unwrap();
    assert_eq!(told.run(&s, &["rebase", "-i", "main"]), Some(2));
    // An editor that does not start, and -i with what ends a rebase.
    let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(["rebase", "-i", "main"])
        .current_dir(&s.0)
        .env("GIT_SEQUENCE_EDITOR", "no-such-editor-of-dvn")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        s.run(&["rebase", "-i", "--continue"]).status.code(),
        Some(2)
    );
    assert_eq!(tip(&s), ids[2]);
    clean_on_topic(&s);
}

#[test]
fn a_commit_that_stops_becomes_one_with_the_commit_before_it() {
    // `main` changed a.csv too, so t1 stops, after t2 is applied.
    for word in ["fixup", "squash", "edit"] {
        let (s, ids) = lines_of_two(Some("X\n"));
        let told = Told::new(&s);
        s.ok(&["switch", "topic"]);
        told.say(&ids, &[("pick", 1), (word, 0), ("pick", 2)]);
        assert_eq!(told.run(&s, &["rebase", "-i", "main"]), Some(1), "{word}");
        s.write("a.csv", b"B\n");
        s.ok(&["add", "a.csv"]);
        let (code, said) = lines(&s, &["rebase", "--continue"]);
        assert_eq!(code, Some(0), "{word}");
        match word {
            "fixup" => assert_eq!(messages(&s), ["t3", "t2", "ours", "base"]),
            "squash" => assert_eq!(messages(&s), ["t3", "t2\n\nt1", "ours", "base"]),
            _ => {
                // It was to wait after this commit, and does once the commit is made.
                assert_eq!(end(&said)["rebase"], "paused");
                s.ok(&["rebase", "--continue"]);
                assert_eq!(messages(&s), ["t3", "t1", "t2", "ours", "base"])
            }
        }
        assert_eq!(String::from_utf8(s.read("a.csv")).unwrap(), "C\n");
        clean_on_topic(&s);
        // Passing it over leaves the commit before it as it is.
        s.ok(&["reset", "--hard", &ids[2]]);
        told.say(&ids, &[("pick", 1), (word, 0)]);
        assert_eq!(told.run(&s, &["rebase", "-i", "main"]), Some(1), "{word}");
        s.ok(&["rebase", "--skip"]);
        assert_eq!(messages(&s), ["t2", "ours", "base"], "{word}");
        clean_on_topic(&s);
    }
}

#[test]
fn a_told_rebase_that_is_interrupted_goes_on_or_back() {
    let start = || {
        let (s, ids) = lines_of_two(None);
        s.ok(&["switch", "topic"]);
        let told = Told::new(&s);
        told.say(&ids, &[("pick", 1), ("pick", 0), ("squash", 2)]);
        (s, told)
    };
    let begin = ["rebase", "-i", "main"];
    let (whole, told) = start();
    assert_eq!(told.run(&whole, &begin), Some(0));
    let after = (files(&whole), messages(&whole));
    for point in POINTS {
        for back in [false, true] {
            let (s, told) = start();
            let before = (files(&s), messages(&s));
            let crashed = |args: &[&str]| -> bool {
                let out = told
                    .command(&s, args)
                    .env("DVN_TEST_STOP", point)
                    .output()
                    .unwrap();
                match out.status.code() {
                    Some(86) => true,
                    Some(0) => false,
                    code => panic!("{point}: {code:?} {}", String::from_utf8_lossy(&out.stderr)),
                }
            };
            let open = || end(&json(&s, &["status"]))["sequence"] == "rebase";
            let mut stopped = 0;
            let mut next: Vec<&str> = begin.to_vec();
            while stopped < 4 && crashed(&next) {
                stopped += 1;
                for _ in 0..2 {
                    s.ok(&["recover"]);
                }
                s.ok(&["fsck"]);
                next = match open() {
                    true => vec!["rebase", "--continue"],
                    false => begin.to_vec(),
                };
            }
            s.ok(&["fsck"]);
            let what = format!("{point} {back} {stopped}");
            match (open(), back) {
                (true, true) => {
                    s.ok(&["rebase", "--abort"]);
                    assert_eq!((files(&s), messages(&s)), before, "{what}")
                }
                (true, false) => {
                    s.ok(&["rebase", "--continue"]);
                    assert_eq!((files(&s), messages(&s)), after, "{what}")
                }
                (false, _) => {
                    let now = (files(&s), messages(&s));
                    assert!(now == before || now == after, "{what}: {now:?}");
                    if now == before {
                        assert_eq!(told.run(&s, &begin), Some(0));
                        assert_eq!((files(&s), messages(&s)), after, "{what}")
                    }
                }
            }
            clean_on_topic(&s);
        }
    }
}
