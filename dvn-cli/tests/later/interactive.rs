//! Editing, starting and resuming an interactive rebase.
use super::{POINTS, commit, end, files, lines, lines_of_two, messages, tip};
use crate::{Sandbox, index::json};
use serde_json::Value;
use std::{
    fs,
    process::{Command, Stdio},
};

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
fn a_rebase_counts_skipped_commits_and_keeps_the_instructions_after_an_edit() {
    let (s, ids) = lines_of_two(None);
    commit(&s, &[("a.csv", "B\n"), ("b.csv", "B\n")], "both");
    s.ok(&["switch", "topic"]);
    let mut ids = ids.to_vec();
    ids.push(commit(&s, &[("d.csv", "D\n")], "t4"));
    let told = Told::new(&s);
    told.say(&ids, &[("pick", 0), ("pick", 1), ("edit", 2), ("fixup", 3)]);

    // The first two changes are already on main. Stop after the third.
    assert_eq!(told.run(&s, &["rebase", "-i", "main"]), Some(0));
    assert_eq!(end(&json(&s, &["status"]))["applied"], 3);
    assert_eq!(messages(&s), ["t3", "both", "ours", "base"]);
    assert!(!s.0.join("d.csv").exists());
    s.ok(&["rebase", "--continue"]);
    assert_eq!(messages(&s), ["t3", "both", "ours", "base"]);
    assert_eq!(s.read("d.csv"), b"D\n");
    clean_on_topic(&s);
}

#[test]
fn a_bad_editor_leaves_no_commit_list_behind() {
    let (s, ids) = lines_of_two(None);
    let told = Told::new(&s);
    s.ok(&["switch", "topic"]);
    let scratch = s.0.join("scratch");
    fs::create_dir(&scratch).unwrap();
    let log = s.ok(&["reflog"]);
    for editor in ["'", "no-such-editor-of-dvn"] {
        let out = told
            .command(&s, &["rebase", "-i", "main"])
            .env("GIT_SEQUENCE_EDITOR", editor)
            .env("TMPDIR", &scratch)
            .env("TEMP", &scratch)
            .env("TMP", &scratch)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert_eq!(fs::read_dir(&scratch).unwrap().count(), 0);
        assert_eq!(s.ok(&["reflog"]), log);
        assert_eq!(tip(&s), ids[2]);
        clean_on_topic(&s);
    }
}

#[test]
fn a_rejected_plan_never_checks_out_the_named_branch() {
    let (s, ids) = lines_of_two(None);
    let told = Told::new(&s);
    let before = || (files(&s), s.ok(&["status", "--json"]), s.ok(&["reflog"]));
    let original = before();
    // Two spellings of one commit still name the same step. An ID on
    // the upstream branch is known to the repository but not the plan.
    for word in [ids[0].clone(), ids[1][..7].to_string(), tip(&s)] {
        fs::write(&told.list, format!("pick {}\npick {word}\n", &ids[0][..12])).unwrap();
        assert_eq!(told.run(&s, &["rebase", "-i", "main", "topic"]), Some(2));
        assert_eq!(before(), original);
    }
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
    // Interactive mode cannot be combined with --continue.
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
