//! The index: the same commands in Git and in dvn leave the same files staged, changed,
//! untracked, the same branch, and the same history.
use super::{Sandbox, crash};
pub(crate) use Step::*;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    process::{Command, Output},
};

pub(crate) fn json(s: &Sandbox, args: &[&str]) -> Vec<Value> {
    let out = s.ok(&[&["--json"], args].concat());
    out.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
/// The name of the error and the exit code.
pub(crate) fn failed(s: &Sandbox, args: &[&str]) -> (String, i64) {
    let out = s.run(&[&["--json"], args].concat());
    assert!(!out.status.success(), "{args:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    let name = error["error"].as_str().unwrap().to_string();
    (name, error["exit"].as_i64().unwrap())
}
/// The lines of `status -s`, in order.
pub(crate) fn short(s: &Sandbox) -> Vec<String> {
    let mut lines: Vec<String> = s.ok(&["status", "-s"]).lines().map(String::from).collect();
    lines.sort();
    lines
}
fn git(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args(["-c", "user.name=Ann", "-c", "user.email=ann@example.org"])
        .args(["-c", "init.defaultBranch=main", "-c", "core.autocrlf=false"])
        .args([
            "-c",
            "status.renames=false",
            "-c",
            "advice.detachedHead=false",
        ])
        .args(["-c", "merge.renames=false", "-c", "diff.renames=false"])
        .args(["-c", "core.editor=true"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join(".git").join("none"))
        .current_dir(dir)
        .output()
        .unwrap()
}
fn text(out: Output) -> String {
    String::from_utf8(out.stdout).unwrap()
}
/// What both say about the working tree, the index, the branch and the history.
#[derive(Debug, PartialEq)]
struct Seen {
    /// The lines of the short status.
    status: Vec<String>,
    branch: String,
    /// Each branch with the messages of its commits, the newest first.
    history: BTreeMap<String, Vec<String>>,
    /// Whether the working files differ from the index, and the index from `HEAD`.
    differs: (bool, bool),
    /// How many parents the commit of `HEAD` has.
    parents: usize,
}
fn of_git(dir: &Path, exact: bool) -> Seen {
    let mut status: Vec<String> = text(git(dir, &["status", "--porcelain"]))
        .lines()
        .map(String::from)
        .collect();
    status.sort();
    let branch = text(git(dir, &["symbolic-ref", "--short", "-q", "HEAD"]));
    let names = text(git(dir, &["branch", "--format=%(refname:short)"]));
    let mut history = BTreeMap::new();
    for name in names.lines().filter(|name| !name.starts_with('(')) {
        let log = text(git(dir, &["log", "--format=%s", name]));
        let mut messages: Vec<String> = log.lines().map(String::from).collect();
        if !exact {
            messages.sort()
        }
        history.insert(name.to_string(), messages);
    }
    let differs = |args: &[&str]| git(dir, args).status.code() == Some(1);
    let parents = text(git(dir, &["rev-list", "--parents", "-n", "1", "HEAD"]));
    Seen {
        parents: parents.split_whitespace().count().saturating_sub(1),
        status,
        branch: branch.trim().to_string(),
        history,
        differs: (
            differs(&["diff", "--quiet"]),
            differs(&["diff", "--cached", "--quiet"]),
        ),
    }
}
fn of_dvn(s: &Sandbox, exact: bool) -> Seen {
    let branches = json(s, &["branch"]);
    let branch = branches.last().unwrap()["head"].as_str().unwrap_or("");
    let mut history = BTreeMap::new();
    for line in branches.iter().filter(|line| line["type"] == "branch") {
        let name = line["name"].as_str().unwrap();
        if line["commit"].as_str().is_none_or(str::is_empty) {
            continue;
        }
        let log = json(s, &["log", name]);
        let messages = log.iter().filter_map(|c| c["message"].as_str());
        let mut messages: Vec<String> = messages.map(String::from).collect();
        if !exact {
            messages.sort()
        }
        history.insert(name.to_string(), messages);
    }
    let differs = |args: &[&str]| s.run(args).status.code() == Some(1);
    let tip = s.run(&["--json", "log", "-n", "1"]);
    let tip = String::from_utf8(tip.stdout).unwrap();
    let tip: Option<Value> = tip
        .lines()
        .next()
        .and_then(|line| serde_json::from_str(line).ok());
    let parents = tip.filter(|tip| tip["type"] == "commit").map_or(0, |tip| {
        usize::from(tip["parent"].is_string()) + tip["merged"].as_array().map_or(0, Vec::len)
    });
    Seen {
        parents,
        status: short(s),
        branch: branch.to_string(),
        history,
        differs: (
            differs(&["diff", "--exit-code", "--stat"]),
            differs(&["diff", "--staged", "--exit-code", "--stat"]),
        ),
    }
}
/// One step of the script: something done to the files of both, or a command for both.
pub(crate) enum Step {
    Write(&'static str, &'static str),
    /// The same rules for both, each in its own file. Both have both files.
    Ignore(&'static str),
    Delete(&'static str),
    /// The same words for both.
    Both(&'static [&'static str]),
    /// Other words for Git, where it spells the same act differently.
    Each(&'static [&'static str], &'static [&'static str]),
}

/// The second of the acceptance tests of the design: the parity of the index with Git.
#[test]
fn the_index_does_what_the_index_of_git_does() {
    let script = [
        Both(&["init"]),
        Write("a.csv", "id,v\n1,a\n2,b\n"),
        Write("b.csv", "id,v\n1,x\n"),
        Write("data/c.csv", "id,v\n7,c\n"),
        Write("notes.log", "a log\n"),
        Write("data/deep/run.log", "a log\n"),
        Ignore("*.log\n"),
        Both(&["add", "a.csv"]),
        Both(&["commit", "-m", "one"]),
        Write("a.csv", "id,v\n1,a\n2,c\n"),
        // Nothing is staged, so there is nothing to commit.
        Both(&["commit", "-m", "none"]),
        Both(&["add", "a.csv"]),
        Write("a.csv", "id,v\n1,a\n2,d\n"),
        Both(&["commit", "-m", "two"]),
        Both(&["add", "."]),
        Both(&["restore", "--staged", "b.csv"]),
        Both(&["commit", "-m", "three"]),
        // A file that the rules leave out is not taken by its name either.
        Both(&["add", "notes.log"]),
        Both(&["rm", "data/c.csv"]),
        Each(
            &["reset", "--", "data/c.csv"],
            &["reset", "-q", "--", "data/c.csv"],
        ),
        Both(&["restore", "data/c.csv"]),
        Delete("a.csv"),
        Both(&["add", "-u"]),
        Both(&["commit", "-m", "four"]),
        Write("a.csv", "id,v\n1,new\n"),
        Both(&["add", "-A"]),
        Both(&["commit", "-m", "five"]),
        Both(&["reset", "--soft", "HEAD~1"]),
        Both(&["commit", "-m", "five again"]),
        Write("b.csv", "id,v\n1,y\n"),
        Both(&["commit", "-a", "-m", "six"]),
        Each(
            &["reset", "--mixed", "HEAD~1"],
            &["reset", "-q", "--mixed", "HEAD~1"],
        ),
        Each(
            &["reset", "--hard", "HEAD"],
            &["reset", "-q", "--hard", "HEAD"],
        ),
        Both(&["rm", "--cached", "b.csv"]),
        Both(&["commit", "-m", "seven"]),
        Both(&["switch", "-c", "side"]),
        Write("a.csv", "id,v\n1,side\n"),
        // A staged change goes along to a branch where the file is the same.
        Both(&["add", "a.csv"]),
        Both(&["switch", "main"]),
        Both(&["switch", "side"]),
        Both(&["commit", "-m", "eight"]),
        Both(&["switch", "main"]),
        Both(&["restore", "--source", "side", "a.csv"]),
        Both(&[
            "restore",
            "--staged",
            "--worktree",
            "--source",
            "HEAD",
            "a.csv",
        ]),
        Write("a.csv", "id,v\n1,main\n"),
        Write("data/c.csv", "id,v\n7,main\n"),
        Both(&["add", "data/c.csv"]),
        // Only the named file, though another one is staged.
        Both(&["commit", "-m", "nine", "--", "a.csv"]),
        Both(&["commit", "-m", "ten"]),
        Delete("data/c.csv"),
        Both(&["commit", "-a", "-m", "eleven"]),
        Each(
            &["reset", "--hard", "HEAD~2"],
            &["reset", "-q", "--hard", "HEAD~2"],
        ),
        Both(&["rm", "-r", "data"]),
        Both(&["commit", "-m", "twelve"]),
    ];
    parity(&script, true)
}
/// Do the same in Git and in dvn, and compare what both say after every step. With
/// `exact` the commits of a branch are in the same order as well, which for two lines
/// that were merged depends on the second in which each commit was made.
pub(crate) fn parity(script: &[Step], exact: bool) {
    let s = Sandbox::new();
    let g = Sandbox::new();
    let (dvn, repo) = (s.0.as_path(), g.0.as_path());
    for (n, step) in script.iter().enumerate() {
        let said = match step {
            Write(path, content) => {
                for dir in [dvn, repo] {
                    fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
                    fs::write(dir.join(path), content).unwrap();
                }
                format!("write {path}")
            }
            Ignore(rules) => {
                for dir in [dvn, repo] {
                    fs::write(dir.join(".gitignore"), rules).unwrap();
                    fs::write(dir.join(".dvnignore"), rules).unwrap();
                }
                "the rules of what is left out".to_string()
            }
            Delete(path) => {
                for dir in [dvn, repo] {
                    fs::remove_file(dir.join(path)).unwrap();
                }
                format!("delete {path}")
            }
            Both(args) | Each(args, _) => {
                let for_git = match step {
                    Each(_, other) => other,
                    _ => args,
                };
                let ours = s.run(args);
                let theirs = git(repo, for_git);
                assert_eq!(
                    ours.status.success(),
                    theirs.status.success(),
                    "step {n} {args:?}: {}\n{}",
                    String::from_utf8_lossy(&ours.stderr),
                    String::from_utf8_lossy(&theirs.stderr)
                );
                format!("{args:?}")
            }
        };
        assert_eq!(
            of_dvn(&s, exact),
            of_git(repo, exact),
            "after step {n}: {said}"
        );
    }
    s.ok(&["fsck"]);
}

/// `main` with the files `a` and `b` in one commit.
fn one_commit() -> Sandbox {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("a", b"a, first");
    s.write("b", b"b, first");
    s.ok(&["add", "a", "b"]);
    s.ok(&["commit", "-m", "first"]);
    s
}

#[test]
fn add_takes_the_saved_bytes_even_when_size_and_time_stay_the_same() {
    for args in [
        &["add", "a"][..],
        &["add", "."],
        &["add", "-u"],
        &["add", "-A"],
    ] {
        let s = one_commit();
        let path = s.0.join("a");
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        let save = |text: &[u8]| {
            s.write("a", text);
            let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_modified(time).unwrap();
        };
        save(b"a, value");
        assert_eq!(json(&s, args).last().unwrap()["staged"], 1, "{args:?}");
        save(b"a, other");
        s.ok(&["commit", "-m", "the staged version"]);
        let get = ["checkout", "HEAD", "--output", "-", "--", "a"];
        assert_eq!(s.ok(&get), "a, value");
        assert_eq!(s.read("a"), b"a, other");
        s.ok(args);
        s.ok(&["commit", "-m", "the next run"]);
        assert_eq!(s.ok(&get), "a, other");
        let before = s.read(".dvn/HEAD");
        let again = json(&s, args);
        assert_eq!(again.last().unwrap()["staged"], 0);
        assert_eq!(again.last().unwrap()["stored_bytes"], 0);
        s.ok(&["commit", "-m", "same inputs"]);
        assert_eq!(s.read(".dvn/HEAD"), before);
        s.ok(&["fsck"]);
    }
}

#[test]
fn stash_keeps_an_edit_with_the_same_size_and_time() {
    let s = one_commit();
    let path = s.0.join("a");
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    s.write("a", b"a, other");
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    s.ok(&["stash"]);
    assert_eq!(s.read("a"), b"a, first");
    s.ok(&["gc"]);
    s.ok(&["stash", "pop"]);
    assert_eq!(s.read("a"), b"a, other");
    s.ok(&["fsck"]);
}

#[test]
fn commit_all_warns_even_before_the_first_add() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("gvkey.dta", b"new");
    let out = s.run(&["commit", "-a", "-m", "first"]);
    assert!(out.status.success());
    assert!(String::from_utf8(out.stderr).unwrap().contains("gvkey.dta"));
    assert_eq!(short(&s), ["?? gvkey.dta"]);
    s.ok(&["add", "gvkey.dta"]);
    let out = s.run(&["commit", "-a", "-m", "first file"]);
    assert!(out.status.success() && out.stderr.is_empty());
    assert!(short(&s).is_empty());
}

#[test]
fn commit_all_tells_which_new_files_it_left_out() {
    let s = one_commit();
    s.write(".dvnignore", b"private.dta\n");
    s.write("private.dta", b"private");
    s.write("new file.dta", b"new");
    let out = s.run(&["commit", "-a", "-m", "new"]);
    assert!(out.status.success());
    assert!(out.stdout.starts_with(b"unchanged "));
    let warning = String::from_utf8(out.stderr).unwrap();
    assert!(
        warning.contains("warning[untracked-files]") && warning.contains("new file.dta"),
        "{warning}"
    );
    assert!(warning.contains("dvn add") && !warning.contains("private.dta"));
    let out = s.run(&["commit", "-a", "-m", "new", "--json"]);
    let warning: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(warning["warning"], "untracked-files");
    assert_eq!(json(&s, &["log"]).len(), 2);
}

#[test]
fn a_script_that_names_its_output_leaves_another_staged_file_for_later() {
    let s = one_commit();
    s.write("b", b"for later");
    s.ok(&["add", "b"]);
    for bytes in ["new", "changed", "changed"] {
        s.write("new file.dta", bytes.as_bytes());
        s.ok(&["symbolic-ref", "--short", "HEAD"]);
        s.ok(&["add", "--", "new file.dta"]);
        s.ok(&["commit", "-m", "script", "--", "new file.dta"]);
        assert_eq!(
            s.ok(&["checkout", "HEAD", "--output", "-", "--", "new file.dta"]),
            bytes
        );
        assert_eq!(
            s.ok(&["checkout", "HEAD", "--output", "-", "--", "b"]),
            "b, first"
        );
    }
    assert_eq!(short(&s), ["M  b"]);
    assert_eq!(json(&s, &["log"]).len(), 4);
}

#[test]
fn a_commit_takes_what_was_staged_and_not_what_came_later() {
    let s = one_commit();
    s.write("a", b"a, staged");
    s.ok(&["add", "a"]);
    s.write("a", b"a, later");
    s.write("b", b"b, later");
    let status = json(&s, &["status"]);
    assert_eq!(status[0]["staged"], "modified");
    assert_eq!(status[0]["unstaged"], "modified");
    assert_eq!(status[1]["unstaged"], "modified");
    assert!(status[1].get("staged").is_none());
    s.ok(&["commit", "-m", "second"]);
    // The working files are as they were, and the commit has what was staged.
    assert_eq!(s.read("a"), b"a, later");
    s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]);
    assert_eq!(
        s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
        "a, staged"
    );
    assert_eq!(short(&s), [" M a", " M b"]);
    // What is staged outlives gc, and is checked.
    s.ok(&["add", "b"]);
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
    s.write("b", b"b, gone");
    s.ok(&["restore", "b"]);
    assert_eq!(s.read("b"), b"b, later");
    // Without anything staged, a commit says what to do and makes nothing.
    s.ok(&["commit", "-m", "third"]);
    let (name, exit) = failed(&s, &["commit", "-m", "fourth"]);
    assert_eq!((name.as_str(), exit), ("nothing-staged", 3));
    assert_eq!(json(&s, &["log"]).len(), 4);
}

#[test]
fn the_ignore_file_has_the_syntax_of_gitignore() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir_all(s.0.join("out/keep")).unwrap();
    fs::create_dir_all(s.0.join("src")).unwrap();
    s.write(".dvnignore", b"# results\n/out/*\n!/out/keep/\n*.tmp\n");
    s.write("src/.dvnignore", b"!important.tmp\n");
    s.write("out/big.csv", b"1");
    s.write("out/keep/small.csv", b"2");
    s.write("a.tmp", b"3");
    s.write("src/b.tmp", b"4");
    s.write("src/important.tmp", b"5");
    s.write("src/code.csv", b"6");
    assert_eq!(short(&s), ["?? .dvnignore", "?? out/", "?? src/"]);
    s.ok(&["add", "."]);
    let staged = short(&s);
    assert_eq!(
        staged,
        [
            "A  .dvnignore",
            "A  out/keep/small.csv",
            "A  src/.dvnignore",
            "A  src/code.csv",
            "A  src/important.tmp"
        ]
    );
    let (name, exit) = failed(&s, &["add", "a.tmp"]);
    assert_eq!((name.as_str(), exit), ("ignored", 2));
    s.ok(&["add", "-f", "a.tmp"]);
    // Once it is tracked, the rules do not hide it.
    s.write("a.tmp", b"33");
    assert!(short(&s).contains(&"AM a.tmp".to_string()));
    s.ok(&["add", "."]);
    assert!(short(&s).contains(&"A  a.tmp".to_string()));
}

#[test]
fn a_stopped_add_or_commit_leaves_the_index_whole() {
    for point in ["before-head", "after-head"] {
        let s = one_commit();
        s.write("a", b"a, second");
        crash(&s, &["add", "a"], point);
        // Either nothing is staged, or all of it.
        let staged = short(&s);
        assert!(
            staged == [" M a"] || staged == ["M  a"],
            "{point}: {staged:?}"
        );
        s.ok(&["add", "a"]);
        crash(&s, &["commit", "-m", "second"], point);
        let log = json(&s, &["log"]).len();
        let staged = short(&s);
        assert!(
            log == 2 && staged == ["M  a"] || log == 3 && staged.is_empty(),
            "{point}: {log} {staged:?}"
        );
        s.ok(&["fsck"]);
        let (was, now) = match log {
            2 => ("a, first", "a, second"),
            _ => ("a, second", "a, second"),
        };
        assert_eq!(s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]), was);
        assert_eq!(s.read("a"), now.as_bytes());
        crash(&s, &["reset", "--hard", "HEAD"], point);
        s.ok(&["status"]);
        s.ok(&["fsck"]);
    }
}

#[test]
fn with_git_on_the_index_is_that_of_git() {
    let s = one_commit();
    s.write("a", b"a, staged");
    s.ok(&["add", "a"]);
    // The staged content would be nowhere once Git leads.
    assert!(git(&s.0, &["init", "-q"]).status.success());
    let (name, exit) = failed(&s, &["git", "on"]);
    assert_eq!((name.as_str(), exit), ("pending-changes", 3));
    s.ok(&["commit", "-m", "second"]);
    s.ok(&["git", "on"]);
    // From here a commit takes every tracked file, as it always did with a lock.
    s.write("a", b"a, third");
    s.ok(&["commit", "-m", "third"]);
    assert_eq!(
        s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
        "a, third"
    );
    for refused in [
        &["add", "-A"][..],
        &["restore", "--staged", "a"],
        &["reset", "--hard"],
        &["diff", "--staged"],
        &["rm", "a"],
    ] {
        assert_eq!(failed(&s, refused).0, "follows-git", "{refused:?}");
    }
}

#[test]
fn the_old_spellings_still_work() {
    let s = one_commit();
    s.write("c", b"c");
    s.ok(&["verify"]);
    assert_eq!(
        s.ok(&["diff", "--files", "a", "b"]),
        s.ok(&["diff", "--no-index", "a", "b"])
    );
    assert_eq!(s.ok(&["diff", "--cached"]), s.ok(&["diff", "--staged"]));
}

#[test]
fn a_commit_of_named_files_or_of_all_leaves_out_what_is_gone() {
    let s = one_commit();
    s.remove("a");
    s.write("b", b"b, second");
    s.ok(&["commit", "-m", "without a", "--", "a"]);
    // The other file was not named, and is still to commit.
    assert_eq!(short(&s), [" M b"]);
    s.ok(&["checkout", "HEAD~1", "--", "a"]);
    assert_eq!(short(&s), [" M b", "A  a"]);
    s.remove("a");
    s.ok(&["commit", "-a", "-m", "b alone"]);
    assert!(short(&s).is_empty());
    let end = json(&s, &["status"]).pop().unwrap();
    assert_eq!((&end["files"], &end["clean"]), (&1.into(), &true.into()));
}

#[test]
fn rm_cached_keeps_what_only_the_index_has() {
    for missing in [false, true] {
        let s = one_commit();
        s.write("b", b"b, staged");
        s.ok(&["add", "b"]);
        if missing {
            s.remove("b");
        } else {
            // Even putting the committed bytes back leaves the staged ones at risk.
            s.write("b", b"b, first");
        }
        let before = short(&s);
        let (name, exit) = failed(&s, &["rm", "-r", "--cached", "."]);
        assert_eq!((name.as_str(), exit), ("pending-changes", 3));
        assert_eq!(short(&s), before);
        if missing {
            assert!(!s.0.join("b").exists());
        } else {
            assert_eq!(s.read("b"), b"b, first");
        }
        s.ok(&["restore", "b"]);
        assert_eq!(s.read("b"), b"b, staged");
        // Now the working file holds those bytes too.
        s.ok(&["rm", "--cached", "b"]);
        assert_eq!(s.read("b"), b"b, staged");
        s.ok(&["fsck"]);
    }
}

#[test]
fn rm_cached_before_the_first_commit() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("a", b"staged");
    s.write("b", b"new");
    s.ok(&["add", "a", "b"]);
    s.write("a", b"edited");
    assert_eq!(failed(&s, &["rm", "--cached", "a"]).0, "pending-changes");
    s.ok(&["rm", "--cached", "b"]);
    s.ok(&["rm", "-f", "--cached", "a"]);
    assert_eq!(short(&s), ["?? a", "?? b"]);
    assert_eq!(s.read("a"), b"edited");
    assert_eq!(s.read("b"), b"new");
}

#[test]
fn what_is_only_staged_is_not_lost_to_a_checkout_or_a_switch() {
    let s = one_commit();
    s.write("a", b"a, second");
    s.ok(&["commit", "-a", "-m", "second"]);
    s.ok(&["branch", "old", "HEAD~1"]);
    s.write("a", b"a, staged");
    s.ok(&["add", "a"]);
    // The working file is as the last commit has it again. Only the index has the content.
    s.write("a", b"a, second");
    for refused in [
        &["switch", "old"][..],
        &["checkout", "HEAD~1", "--", "a"],
        &["revert", "HEAD"],
    ] {
        assert_eq!(failed(&s, refused).0, "pending-changes", "{refused:?}");
        assert_eq!(short(&s), ["MM a"]);
    }
    s.ok(&["restore", "a"]);
    assert_eq!(s.read("a"), b"a, staged");
    s.ok(&["switch", "--discard-changes", "old"]);
    assert_eq!(s.read("a"), b"a, first");
    assert!(short(&s).is_empty());
    s.ok(&["fsck"]);
}

#[test]
fn a_lock_that_comes_while_files_are_staged_preserves_both_versions() {
    let s = one_commit();
    s.write("a", b"a, staged");
    s.ok(&["add", "a"]);
    s.write("a", b"a, later");
    // As after a pull in Git that brought the lock of a coauthor.
    assert!(git(&s.0, &["init", "-q"]).status.success());
    let other = one_commit();
    assert!(git(&other.0, &["init", "-q"]).status.success());
    other.ok(&["git", "on"]);
    fs::copy(other.0.join("dvn.lock"), s.0.join("dvn.lock")).unwrap();
    let before = s.read(".dvn/HEAD");
    let lock = s.read("dvn.lock");
    // Even a change of configuration used to clear the index.
    for command in [
        &["config", "user.name", "Ann"][..],
        &["commit", "-m", "with the lock"],
        &["commit", "-m", "just b", "--", "b"],
        &["checkout", "--lock"],
        &["git", "on"],
        &["gc"],
        &["status"],
    ] {
        assert_eq!(failed(&s, command), ("pending-changes".into(), 3));
        assert_eq!(s.read(".dvn/HEAD"), before);
        assert_eq!(s.read("dvn.lock"), lock);
        assert_eq!(s.read("a"), b"a, later");
    }
    assert_eq!(json(&s, &["status", "--lock"])[0]["state"], "changed");
    s.ok(&["fsck"]);
    s.remove("dvn.lock");
    s.ok(&["gc"]);
    s.ok(&["commit", "-m", "what was staged"]);
    assert_eq!(
        s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
        "a, staged"
    );
    assert_eq!(s.read("a"), b"a, later");
    s.write("dvn.lock", &lock);
    s.ok(&["commit", "-m", "with the lock", "--", "a"]);
    assert_eq!(json(&s, &["status"]).pop().unwrap()["clean"], true);
    s.ok(&["fsck"]);
    s.ok(&["git", "off"]);
    assert!(
        short(&s).iter().all(|line| line.starts_with("??")),
        "{:?}",
        short(&s)
    );
}

/// As in Git, the files of a commit are named with or without `--` before them.
#[test]
fn a_commit_takes_the_names_of_files_as_git_does() {
    let s = one_commit();
    s.write("a", b"a, second");
    s.write("b", b"b, second");
    s.ok(&["commit", "-m", "a alone", "a"]);
    assert_eq!(short(&s), [" M b"]);
    s.ok(&["commit", "b", "-m", "b too"]);
    assert!(short(&s).is_empty());
    s.write("a", b"a, third");
    s.ok(&["commit", "-m", "a again", "--", "a"]);
    assert!(short(&s).is_empty());
    assert_eq!(failed(&s, &["commit", "-m", "nothing", "--"]).1, 2);
}

/// `dvn show REV` is the commit and what it changed, as in Git. A file of that name on
/// the disk comes first, as `dvn show FILE` did before.
#[test]
fn show_of_a_revision_is_the_commit_and_what_it_changed() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("t.csv", b"k,v\n1,2\n");
    s.ok(&["add", "t.csv"]);
    s.ok(&["commit", "-m", "first"]);
    s.write("t.csv", b"k,v\n1,3\n");
    s.ok(&["commit", "-a", "-m", "second"]);
    let text = s.ok(&["show", "HEAD"]);
    for part in ["commit ", "second", "modified  t.csv", "2->3"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(s.ok(&["show", "main"]), text);
    // The first commit is compared with no files at all.
    let lines = json(&s, &["show", "HEAD~1"]);
    let kinds: Vec<&str> = lines.iter().map(|l| l["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["commit", "file", "end"]);
    assert_eq!(lines[0]["message"], "first");
    assert!(lines[0]["parent"].is_null());
    assert_eq!(
        (&lines[1]["path"], &lines[1]["change"]),
        (&"t.csv".into(), &"added".into())
    );
    assert_eq!(lines[2]["different"], true);
    // What belongs to a file is refused for a commit, and a word that is neither is no file.
    assert_eq!(failed(&s, &["show", "main", "--table-id"]).1, 2);
    assert_eq!(failed(&s, &["show", "nothing"]).0, "file-not-found");
    s.write("main", b"k\n1\n");
    assert_eq!(json(&s, &["show", "main"])[0]["type"], "file");
    assert_eq!(json(&s, &["show", "HEAD:t.csv"])[0]["type"], "file");
}
