//! Merging: every row of the table by which files are merged, the same commands in Git
//! and in dvn, and a merge that is interrupted at each point where it can be.
use super::{
    Sandbox, crash,
    index::{Both, Each, Step, Write, failed, json, parity, short},
};
use serde_json::Value;
use std::fs;

/// The third of the acceptance tests of the design: Git and dvn agree on what is staged,
/// changed, untracked and unmerged, on the branch and on the commits, after every step.
#[test]
fn a_merge_does_what_a_merge_of_git_does() {
    let merge = |name: &'static str| -> Step {
        match name {
            "topic" => Each(&["merge", "topic"], &["merge", "--no-edit", "topic"]),
            "side" => Each(&["merge", "side"], &["merge", "--no-edit", "side"]),
            "left" => Each(&["merge", "left"], &["merge", "--no-edit", "left"]),
            _ => Each(&["merge", "up"], &["merge", "--no-edit", "up"]),
        }
    };
    let script = [
        Both(&["init"]),
        Write("a.csv", "id,v\n1,a\n2,b\n"),
        Write("b.csv", "id,v\n1,x\n"),
        Write("c.csv", "name\nc\n"),
        Write("d.csv", "name,n\nd,4\n"),
        Write("gone.csv", "k\n1\n"),
        Both(&["add", "."]),
        Both(&["commit", "-m", "base"]),
        // The branch can move forward.
        Both(&["switch", "-c", "topic"]),
        Write("a.csv", "id,v\n1,a\n2,topic\n"),
        Write("new.csv", "n\n1\n"),
        Both(&["add", "a.csv", "new.csv"]),
        Both(&["rm", "gone.csv"]),
        Both(&["commit", "-m", "topic"]),
        Both(&["switch", "main"]),
        Both(&["merge", "--ff-only", "topic"]),
        merge("topic"),
        // Each side changed another file.
        Both(&["switch", "-c", "side"]),
        Write("a.csv", "id,v\n1,side\n2,topic\n"),
        Both(&["commit", "-a", "-m", "side"]),
        Both(&["switch", "main"]),
        Write("b.csv", "id,v\n1,main\n"),
        Both(&["commit", "-a", "-m", "main two"]),
        Both(&["merge", "--ff-only", "side"]),
        merge("side"),
        merge("side"),
        // Both sides changed the same files, in each of the four ways.
        Both(&["switch", "-c", "left"]),
        Write("a.csv", "id,v\n1,left\n"),
        Write("x.csv", "who\nleft\n"),
        Write("left.csv", "only\nleft\n"),
        Write("d.csv", "name,n\nd,5\n"),
        Both(&["add", "a.csv", "x.csv", "left.csv", "d.csv"]),
        Both(&["rm", "c.csv"]),
        Both(&["commit", "-m", "left"]),
        Both(&["switch", "main"]),
        Write("a.csv", "id,v\n1,right\n"),
        Write("x.csv", "who\nright\n"),
        Write("c.csv", "name\nc\nmore\n"),
        Both(&["add", "a.csv", "x.csv", "c.csv"]),
        Both(&["rm", "d.csv"]),
        Both(&["commit", "-m", "right"]),
        merge("left"),
        // Nothing can be committed, and nothing else begun, until each is settled.
        Both(&["commit", "-m", "too early"]),
        Both(&["merge", "--continue"]),
        Both(&["switch", "left"]),
        Write("a.csv", "id,v\n1,both\n"),
        Both(&["add", "a.csv"]),
        Both(&["restore", "--theirs", "x.csv"]),
        Both(&["add", "x.csv"]),
        Both(&["add", "c.csv"]),
        Both(&["merge", "--continue"]),
        Both(&["rm", "d.csv"]),
        Both(&["merge", "--continue"]),
        // A merge that is given up.
        Both(&["switch", "-c", "up"]),
        Write("a.csv", "id,v\n1,up\n"),
        Both(&["commit", "-a", "-m", "up"]),
        Both(&["switch", "main"]),
        Write("a.csv", "id,v\n1,main\n"),
        Both(&["commit", "-a", "-m", "main three"]),
        Both(&["merge", "--ff-only", "up"]),
        merge("up"),
        Write("a.csv", "half done\n"),
        Both(&["merge", "--abort"]),
        Both(&["merge", "--abort"]),
        // A change that the merge would write over stops it before it begins.
        Write("a.csv", "id,v\n1,mine\n"),
        merge("up"),
        Both(&["restore", "a.csv"]),
        // And a reset ends one.
        merge("up"),
        Each(
            &["reset", "--hard", "HEAD"],
            &["reset", "-q", "--hard", "HEAD"],
        ),
        Both(&["switch", "-c", "ahead"]),
        Write("b.csv", "id,v\n1,ahead\n"),
        Both(&["commit", "-a", "-m", "ahead"]),
        Both(&["switch", "main"]),
        Each(
            &["merge", "--no-ff", "ahead"],
            &["merge", "--no-ff", "--no-edit", "ahead"],
        ),
    ];
    parity(&script, false)
}

fn commit(s: &Sandbox, message: &str) -> String {
    let done = json(s, &["commit", "-a", "-m", message]);
    done[0]["id"].as_str().unwrap().to_string()
}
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
/// A base, a branch `theirs` and `main`, each with these files. None is no file. Each
/// commit also adds a file of its own, named after it.
fn three(rows: &[(&str, [Option<&str>; 3])]) -> Sandbox {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let side = |n: usize, message: &str| {
        for (name, sides) in rows {
            match sides[n] {
                Some(content) => s.write(name, content.as_bytes()),
                None => {
                    let _ = fs::remove_file(s.0.join(name));
                }
            }
        }
        s.write(&format!("{message}.csv"), message.as_bytes());
        s.ok(&["add", "-A"]);
        s.ok(&["commit", "-m", message]);
    };
    side(0, "base");
    s.ok(&["switch", "-c", "theirs"]);
    side(2, "theirs");
    s.ok(&["switch", "main"]);
    side(1, "ours");
    s
}
#[test]
fn restoring_a_folder_of_unmerged_files_leaves_every_file_alone() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("data")).unwrap();
    s.write("data/a", b"base");
    s.write("b", b"base");
    s.ok(&["add", "."]);
    commit(&s, "base");
    s.ok(&["switch", "-c", "side"]);
    s.write("data/a", b"theirs");
    commit(&s, "theirs");
    s.ok(&["switch", "main"]);
    s.write("data/a", b"ours");
    commit(&s, "ours");
    assert_eq!(s.run(&["merge", "side"]).status.code(), Some(1));
    s.write("data/a", b"half settled");
    s.write("b", b"mine");
    s.ok(&["restore", "data"]);
    assert_eq!(s.read("b"), b"mine");
    assert_eq!(s.read("data/a"), b"half settled");
    assert_eq!(short(&s), [" M b", "UU data/a"]);
}

/// Every row of the table of the design, and each of them with the sides swapped.
#[test]
fn every_row_of_the_table_merges_as_it_says() {
    let (a, b, c) = (Some("A\n"), Some("B\n"), Some("C\n"));
    // The base, ours, theirs, and what the working file holds after the merge.
    let rows = [
        ("r01.csv", [a, a, b], b),
        ("r02.csv", [a, b, a], b),
        ("r03.csv", [a, b, b], b),
        ("r04.csv", [a, b, c], b),
        ("r05.csv", [None, b, None], b),
        ("r06.csv", [None, None, b], b),
        ("r07.csv", [None, b, c], b),
        ("r08.csv", [a, None, a], None),
        ("r09.csv", [a, a, None], None),
        ("r10.csv", [a, None, c], None),
        ("r11.csv", [a, c, None], c),
        ("r12.csv", [a, a, a], a),
        ("r13.csv", [None, b, b], b),
    ];
    let unmerged = [
        ("r04.csv", "both-modified", "UU"),
        ("r07.csv", "both-added", "AA"),
        ("r10.csv", "deleted-by-us", "DU"),
        ("r11.csv", "deleted-by-them", "UD"),
    ];
    let sides: Vec<(&str, [Option<&str>; 3])> = rows.iter().map(|row| (row.0, row.1)).collect();
    let s = three(&sides);
    let before = s.ok(&["log", "--oneline"]);
    let out = s.run(&["--json", "merge", "theirs"]);
    assert_eq!(out.status.code(), Some(1));
    let said: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(end(&said)["merge"], "conflicts");
    assert_eq!(end(&said)["unmerged"], 4);
    // No commit is made, and each file is what the table says. An unmerged file stays as
    // it is here, and nothing is written into it.
    assert_eq!(s.ok(&["log", "--oneline"]), before);
    for (name, _, after) in rows {
        match after {
            Some(content) => assert_eq!(s.read(name), content.as_bytes(), "{name}"),
            None => assert!(!s.0.join(name).exists(), "{name}"),
        }
    }
    let status = json(&s, &["status"]);
    let listed: Vec<(&str, &str)> = status
        .iter()
        .filter(|line| line["type"] == "unmerged")
        .map(|line| {
            (
                line["path"].as_str().unwrap(),
                line["how"].as_str().unwrap(),
            )
        })
        .collect();
    let expected: Vec<(&str, &str)> = unmerged.iter().map(|row| (row.0, row.1)).collect();
    assert_eq!(listed, expected);
    assert_eq!(end(&status)["unmerged"], 4);
    assert_eq!(end(&status)["clean"], false);
    let lines = short(&s);
    for (name, _, letters) in unmerged {
        assert!(lines.contains(&format!("{letters} {name}")), "{lines:?}");
    }
    // What only the other side changed is staged, and nothing else is.
    let staged: Vec<&str> = status
        .iter()
        .filter(|line| line["staged"].is_string())
        .map(|line| line["path"].as_str().unwrap())
        .collect();
    assert_eq!(staged, ["r01.csv", "r06.csv", "r09.csv", "theirs.csv"]);
    // The sides of each unmerged file are kept, and can be taken whole.
    s.ok(&["restore", "--theirs", "r04.csv", "r07.csv", "r10.csv"]);
    for name in ["r04.csv", "r07.csv", "r10.csv"] {
        assert_eq!(s.read(name), b"C\n")
    }
    assert_eq!(
        failed(&s, &["restore", "--theirs", "r11.csv"]).0,
        "unknown-path"
    );
    s.ok(&["restore", "--ours", "r04.csv"]);
    assert_eq!(s.read("r04.csv"), b"B\n");
    assert_eq!(failed(&s, &["merge", "--continue"]), ("unmerged".into(), 3));
    s.ok(&["add", "r04.csv", "r07.csv", "r10.csv"]);
    s.ok(&["rm", "r11.csv"]);
    let done = json(&s, &["merge", "--continue"]);
    let id = done[0]["id"].as_str().unwrap();
    let log = json(&s, &["log", "-n", "1"]);
    assert_eq!(log[0]["id"], id);
    assert_eq!(log[0]["message"], "Merge branch 'theirs'");
    assert_eq!(log[0]["merged"].as_array().unwrap().len(), 1);
    assert_eq!(end(&json(&s, &["status"]))["clean"], true);
    let now = files(&s);
    let names: Vec<&str> = now.iter().map(|(name, _)| &name[..]).collect();
    assert_eq!(
        names,
        [
            "base.csv",
            "ours.csv",
            "r01.csv",
            "r02.csv",
            "r03.csv",
            "r04.csv",
            "r05.csv",
            "r06.csv",
            "r07.csv",
            "r10.csv",
            "r12.csv",
            "r13.csv",
            "theirs.csv"
        ]
    );
    // Both parents can be named, and the repository says that it has such a commit.
    let second = s.ok(&["log", "--oneline", "-n", "1", "HEAD^2"]);
    assert!(second.contains("theirs"), "{second}");
    assert!(
        s.ok(&["log", "--oneline", "-n", "1", "HEAD^1"])
            .contains("ours")
    );
    assert_eq!(failed(&s, &["log", "HEAD^3"]).0, "unknown-revision");
    let header = String::from_utf8(s.read(".dvn/FORMAT")).unwrap();
    assert!(header.contains(",refs-v1,merge-v1\n"), "{header}");
    assert_eq!(failed(&s, &["revert", "HEAD"]).0, "unsupported");
    s.ok(&["branch", "-d", "theirs"]);
    s.ok(&["gc"]);
    s.ok(&["fsck"]);
    assert_eq!(json(&s, &["log"]).len(), 5);
}
/// With the sides swapped, the same files are unmerged and the result is the mirror.
#[test]
fn a_merge_without_conflicts_is_one_commit_with_two_parents() {
    let (a, b) = (Some("A\n"), Some("B\n"));
    let s = three(&[
        ("mine.csv", [a, b, a]),
        ("yours.csv", [a, a, b]),
        ("same.csv", [a, b, b]),
        ("dropped.csv", [a, a, None]),
        ("added.csv", [None, None, b]),
    ]);
    s.write("untracked.txt", b"mine");
    assert_eq!(end(&json(&s, &["log", "main...theirs"]))["commits"], 2);
    assert_eq!(
        s.ok(&["diff", "...theirs"]),
        s.ok(&["diff", "HEAD^", "theirs"])
    );
    assert_eq!(
        s.ok(&["diff", "theirs..."]),
        s.ok(&["diff", "HEAD^", "HEAD"])
    );
    let done = json(&s, &["merge", "theirs", "-m", "both lines"]);
    assert_eq!(end(&done)["merge"], "merged");
    assert_eq!(end(&done)["files"], 4);
    let log = json(&s, &["log", "-n", "1"]);
    assert_eq!(log[0]["message"], "both lines");
    assert_eq!(log[0]["id"], end(&done)["commit"]);
    assert_eq!(log[0]["merged"].as_array().unwrap().len(), 1);
    let id = log[0]["id"].as_str().unwrap();
    assert_eq!(
        json(&s, &["log", &format!("{id}^2")]),
        json(&s, &["log", "theirs"])
    );
    assert_eq!(end(&json(&s, &["log", "HEAD...theirs"]))["commits"], 2);
    assert_eq!(
        end(&json(&s, &["diff", "HEAD...theirs"]))["different"],
        false
    );
    assert_eq!(s.read("mine.csv"), b"B\n");
    assert_eq!(s.read("yours.csv"), b"B\n");
    assert_eq!(s.read("added.csv"), b"B\n");
    assert!(!s.0.join("dropped.csv").exists());
    assert_eq!(s.read("untracked.txt"), b"mine");
    assert_eq!(end(&json(&s, &["status"]))["clean"], true);
    // The other way round, the branch only moves forward to the same commit.
    s.ok(&["switch", "theirs"]);
    let forward = json(&s, &["merge", "main"]);
    assert_eq!(end(&forward)["merge"], "forward");
    assert_eq!(end(&forward)["head"], log[0]["id"]);
    assert_eq!(end(&json(&s, &["merge", "main"]))["merge"], "up-to-date");
    s.ok(&["fsck"]);
}
#[test]
fn a_file_discarded_at_a_merge_has_an_empty_path_history() {
    let s = three(&[("a.csv", [Some("1"), Some("2"), Some("3")])]);
    assert_eq!(s.run(&["merge", "theirs"]).status.code(), Some(1));
    s.ok(&["restore", "--ours", "a.csv"]);
    s.ok(&["add", "a.csv"]);
    s.ok(&["rm", "-f", "theirs.csv"]);
    commit(&s, "keep only our files");
    assert_eq!(end(&json(&s, &["log", "--", "theirs.csv"]))["commits"], 0);
    assert_eq!(
        end(&json(&s, &["log", "HEAD^2", "--", "theirs.csv"]))["commits"],
        1
    );
    assert_eq!(failed(&s, &["log", "--", "typo.csv"]).0, "unknown-path");
}

#[test]
fn oneline_keeps_the_whole_subject_and_omits_the_body() {
    let s = three(&[]);
    s.ok(&[
        "merge",
        "theirs",
        "-m",
        "Read the corrected\nvalues\n\nA longer explanation",
    ]);
    let short = s.ok(&["log", "--oneline", "--graph", "-n", "1"]);
    assert!(short.contains("Read the corrected values\n"), "{short}");
    assert!(!short.contains("explanation"));
    assert!(s.ok(&["log", "-n", "1"]).contains("A longer explanation"));
}

#[test]
fn a_path_follows_the_parent_that_supplied_it() {
    let s = three(&[
        (
            "rate.csv",
            [
                Some("id,n\n1,1\n"),
                Some("id,n\n1,2\n"),
                Some("id,n\n1,3\n"),
            ],
        ),
        ("cost.csv", [Some("v\n1\n"), Some("v\n2\n"), Some("v\n1\n")]),
    ]);
    assert_eq!(s.run(&["merge", "theirs"]).status.code(), Some(1));
    s.ok(&["restore", "--theirs", "rate.csv"]);
    s.ok(&["add", "rate.csv"]);
    commit(&s, "both");
    let messages = |args: &[&str]| {
        json(&s, &[&["log"][..], args].concat())
            .into_iter()
            .filter_map(|line| line["message"].as_str().map(String::from))
            .collect::<Vec<_>>()
    };
    assert_eq!(messages(&["--", "rate.csv"]), ["theirs", "base"]);
    assert_eq!(
        messages(&["--key", "id=1", "--", "rate.csv"]),
        ["theirs", "base"]
    );
    assert_eq!(messages(&["--", "cost.csv"]), ["ours", "base"]);
    assert_eq!(messages(&["HEAD^..", "--", "rate.csv"]), ["theirs"]);
    assert!(messages(&["theirs..", "--", "rate.csv"]).is_empty());
    assert_eq!(
        messages(&["--", "cost.csv", "rate.csv"]),
        ["both", "ours", "theirs", "base"]
    );
    let graph = s.ok(&["log", "--graph", "--oneline", "--", "rate.csv"]);
    assert_eq!(graph.lines().count(), 2);
    assert!(graph.lines().all(|line| line.starts_with("* ")));
}

#[test]
fn the_graph_keeps_each_branch_together_and_joins_it_at_the_base() {
    let s = three(&[]);
    s.ok(&["merge", "theirs", "-m", "both"]);
    let log = json(&s, &["log"]);
    let id = |msg: &str| {
        let commit = log.iter().find(|c| c["message"] == msg).unwrap();
        &commit["id"].as_str().unwrap()[..12]
    };
    let (merge, theirs, ours, base) = (id("both"), id("theirs"), id("ours"), id("base"));
    let graph = s.ok(&["log", "--graph", "--oneline"]);
    assert_eq!(
        graph,
        format!(
            "*   {merge} (HEAD, main) both\n|\\\n| * {theirs} (theirs) theirs\n* | {ours} ours\n|/\n* {base} base\n"
        )
    );
    assert_eq!(s.ok(&["log", "--oneline", "--graph"]), graph);
    assert_eq!(json(&s, &["log", "--graph", "--oneline"]), log);
    assert_eq!(
        s.ok(&["log", "--graph", "--oneline", "-n", "2"]),
        graph.lines().take(3).collect::<Vec<_>>().join("\n") + "\n"
    );
    assert_eq!(
        s.ok(&["log", "--graph", "--oneline", "theirs..HEAD"]),
        format!("* {merge} (HEAD, main) both\n* {ours} ours\n")
    );
    let full = s.ok(&["log", "--graph"]);
    assert!(full.starts_with(&format!("*   commit {merge} ")), "{full}");
    let notes = full.lines().nth(1).unwrap();
    assert!(
        notes.starts_with("|\\    ") && notes.contains("data:"),
        "{full}"
    );
    assert!(full.contains("| |   merge of:"), "{full}");
    assert!(full.contains(&format!("\n| * commit {theirs} ")), "{full}");
    assert!(full.contains(&format!("\n* | commit {ours} ")), "{full}");
    assert!(full.contains(&format!("\n* commit {base} ")), "{full}");
    assert!(!full.contains('\x1b'));
    let colour = s.ok(&["log", "--graph", "--oneline", "--color=always"]);
    assert!(colour.contains("\x1b[31m|\x1b[0m"), "{colour}");
    assert!(colour.contains("\x1b[32m\\\x1b[0m"), "{colour}");
}

#[test]
fn a_graph_follows_selected_files_across_skipped_commits() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    assert_eq!(s.ok(&["log", "--graph"]), "no commits yet\n");
    s.write("a.csv", b"x\n1\n");
    s.write("b.csv", b"x\n2\n");
    s.ok(&["add", "."]);
    commit(&s, "first");
    s.write("b.csv", b"x\n3\n");
    commit(&s, "other file");
    s.write("a.csv", b"x\n4\n");
    commit(&s, "last");
    let graph = s.ok(&["log", "--graph", "--", "a.csv"]);
    assert!(graph.contains("last") && graph.contains("first"));
    assert!(!graph.contains("other file"));
    assert_eq!(graph.matches("* commit ").count(), 2);
    assert!(
        graph.lines().any(|line| line.starts_with("|     last")),
        "{graph}"
    );
    assert!(s.ok(&["log", "--graph", "--oneline", "-n", "0"]).is_empty());
}

/// Each side merged the other's first change before seeing the other merge.
#[test]
fn a_criss_cross_has_two_bases_and_two_commits_since_them() {
    let s = three(&[]);
    s.ok(&["branch", "ours"]);
    s.ok(&["merge", "theirs"]);
    s.ok(&["switch", "theirs"]);
    s.ok(&["merge", "ours"]);
    let log = json(&s, &["log", "main...theirs"]);
    assert_eq!(end(&log)["commits"], 2);
    assert!(log[..2].iter().all(|line| line["merged"].is_array()));
    let diff = s.run(&["diff", "--json", "main...theirs"]);
    assert!(diff.status.success());
    assert!(String::from_utf8_lossy(&diff.stderr).contains("multiple-merge-bases"));
    assert_eq!(
        end(&json(&s, &["diff", "main..theirs"]))["different"],
        false
    );
}
/// A merge that is stopped is, once the repository is opened again, either not begun or
/// done: the files, the index and the history never disagree.
#[test]
fn a_merge_that_is_interrupted_is_whole_or_not_begun() {
    let (a, b, c) = (Some("A\n"), Some("B\n"), Some("C\n"));
    let points = [
        "plan",
        "staged-0",
        "staged-1",
        "backup-0",
        "install-0",
        "backup-1",
        "install-1",
        "before-head",
        "after-head",
    ];
    for open in [false, true] {
        for point in points {
            let mut rows = vec![("one.csv", [a, a, b]), ("two.csv", [a, a, b])];
            if open {
                rows.push(("both.csv", [a, b, c]))
            }
            let s = three(&rows);
            let before = (files(&s), s.ok(&["log", "--oneline"]));
            // The file that only the other side has replaces none, so it has no backup.
            match point {
                "backup-1" => {
                    let Some(()) = crash_or_skip(&s, &["merge", "theirs"], point) else {
                        continue;
                    };
                }
                _ => crash(&s, &["merge", "theirs"], point),
            }
            for _ in 0..2 {
                s.ok(&["recover"]);
            }
            let status = json(&s, &["status"]);
            let done = point == "after-head";
            assert_eq!(end(&status)["merging"].is_string(), done && open, "{point}");
            if !done {
                assert_eq!((files(&s), s.ok(&["log", "--oneline"])), before, "{point}");
                assert_eq!(end(&status)["clean"], true, "{point}");
                let again = s.run(&["merge", "theirs"]);
                assert_eq!(again.status.code(), Some(i32::from(open)), "{point}");
            }
            assert_eq!(s.read("one.csv"), b"B\n", "{point}");
            assert_eq!(s.read("two.csv"), b"B\n", "{point}");
            let status = json(&s, &["status"]);
            match open {
                true => {
                    assert_eq!(end(&status)["unmerged"], 1, "{point}");
                    assert_eq!(end(&status)["staged"], 3, "{point}");
                    assert_eq!(s.read("both.csv"), b"B\n");
                    assert_eq!(s.ok(&["log", "--oneline"]), before.1, "{point}")
                }
                false => {
                    assert_eq!(end(&status)["clean"], true, "{point}");
                    let log = json(&s, &["log", "-n", "1"]);
                    assert_eq!(log[0]["merged"].as_array().unwrap().len(), 1, "{point}")
                }
            }
            s.ok(&["fsck"]);
        }
    }
    // The end of a merge and its undoing, at the points that they pass.
    for (command, points) in [
        ("--continue", &["before-head", "after-head"][..]),
        ("--abort", &points[..]),
    ] {
        for point in points {
            let rows = [
                ("one.csv", [a, a, b]),
                ("two.csv", [a, a, b]),
                ("both.csv", [a, b, c]),
            ];
            let s = three(&rows);
            assert_eq!(s.run(&["merge", "theirs"]).status.code(), Some(1));
            s.ok(&["add", "both.csv"]);
            let before = (files(&s), s.ok(&["status"]));
            let Some(_) = crash_or_skip(&s, &["merge", command], point) else {
                continue;
            };
            for _ in 0..2 {
                s.ok(&["recover"]);
            }
            let done = *point == "after-head";
            let status = json(&s, &["status"]);
            assert_eq!(
                end(&status)["merging"].is_string(),
                !done,
                "{command} {point}"
            );
            match done {
                false => assert_eq!((files(&s), s.ok(&["status"])), before, "{command} {point}"),
                true => {
                    assert_eq!(end(&status)["clean"], true, "{command} {point}");
                    let merged = command == "--continue";
                    let expected: &[u8] = if merged { b"B\n" } else { b"A\n" };
                    assert_eq!(s.read("one.csv"), expected, "{command} {point}");
                    let log = json(&s, &["log", "-n", "1"]);
                    assert_eq!(log[0]["merged"].is_array(), merged, "{command} {point}")
                }
            }
            s.ok(&["fsck"]);
        }
    }
}
/// Stop a command at a point. None if it never comes by that point, and then it is done.
fn crash_or_skip(s: &Sandbox, args: &[&str], point: &str) -> Option<()> {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(args)
        .current_dir(&s.0)
        .env("DVN_TEST_STOP", point)
        .output()
        .unwrap();
    match out.status.code() {
        Some(86) => Some(()),
        // Done, or open with unmerged files.
        Some(0 | 1) => None,
        code => panic!("{point}: {code:?} {}", String::from_utf8_lossy(&out.stderr)),
    }
}
/// What a merge refuses, and what is refused while one is open.
#[test]
fn a_merge_is_refused_where_it_would_lose_or_hide_something() {
    let (a, b, c) = (Some("A\n"), Some("B\n"), Some("C\n"));
    let rows = [
        ("both.csv", [a, b, c]),
        ("yours.csv", [a, a, b]),
        ("new.csv", [None, None, b]),
        ("mine.csv", [a, b, a]),
    ];
    let s = three(&rows);
    let clean = (files(&s), s.ok(&["status"]));
    // A file is staged.
    s.write("mine.csv", b"staged\n");
    s.ok(&["add", "mine.csv"]);
    assert_eq!(
        failed(&s, &["merge", "theirs"]),
        ("pending-changes".into(), 3)
    );
    s.ok(&["restore", "--staged", "--worktree", "mine.csv"]);
    // A working file that the merge would replace has changes, or is in the way.
    s.write("yours.csv", b"edited\n");
    assert_eq!(
        failed(&s, &["merge", "theirs"]),
        ("pending-changes".into(), 3)
    );
    s.ok(&["restore", "yours.csv"]);
    s.write("both.csv", b"edited\n");
    assert_eq!(
        failed(&s, &["merge", "theirs"]),
        ("pending-changes".into(), 3)
    );
    s.ok(&["restore", "both.csv"]);
    s.write("new.csv", b"in the way\n");
    assert_eq!(failed(&s, &["merge", "theirs"]).0, "destination-exists");
    fs::remove_file(s.0.join("new.csv")).unwrap();
    assert_eq!((files(&s), s.ok(&["status"])), clean);
    // A change to a file that the merge leaves alone goes along.
    s.write("mine.csv", b"still mine\n");
    assert_eq!(
        failed(&s, &["merge", "--ff-only", "theirs"]).0,
        "not-fast-forward"
    );
    assert_eq!(failed(&s, &["merge", "--continue"]).0, "no-merge");
    assert_eq!(failed(&s, &["merge", "--abort"]).0, "no-merge");
    assert_eq!(failed(&s, &["diff", "--theirs"]).0, "no-merge");
    assert_eq!(failed(&s, &["merge", "nowhere"]).0, "unknown-revision");
    assert_eq!(s.run(&["merge", "theirs"]).status.code(), Some(1));
    assert_eq!(s.read("mine.csv"), b"still mine\n");
    assert_eq!(s.read("both.csv"), b"B\n");
    // While it is open, nothing else begins and nothing hides the unmerged file.
    for refused in [
        &["merge", "theirs"][..],
        &["switch", "theirs"],
        &["switch", "-c", "other"],
        &["checkout", "theirs"],
        &["revert", "HEAD"],
        &["reset", "--soft", "HEAD"],
        &["git", "on"],
        &["commit", "-m", "x", "--", "mine.csv"],
    ] {
        let (name, _) = failed(&s, refused);
        assert!(
            name == "merge-in-progress" || name == "unmerged",
            "{refused:?}: {name}"
        );
    }
    for refused in [
        &["commit", "-m", "x"][..],
        &["commit", "-a", "-m", "x"],
        &["merge", "--continue"],
        &["restore", "both.csv"],
        &["restore", "--staged", "both.csv"],
        &["reset", "--", "both.csv"],
    ] {
        assert_eq!(failed(&s, refused), ("unmerged".into(), 3), "{refused:?}");
    }
    // A folder or every file does not settle it: only its own name does.
    s.ok(&["add", "."]);
    s.ok(&["add", "-A"]);
    s.ok(&["add", "-u"]);
    assert_eq!(end(&json(&s, &["status"]))["unmerged"], 1);
    // The three sides, against the working file.
    let differs = |side: &str| {
        let out = s.run(&["--json", "diff", "--exit-code", side]);
        out.status.code() == Some(1)
    };
    assert!(differs("--theirs") && differs("--base") && !differs("--ours"));
    assert!(
        s.ok(&["diff"])
            .starts_with("unmerged  both.csv  both modified")
    );
    assert_eq!(s.run(&["diff", "--exit-code"]).status.code(), Some(1));
    assert_eq!(
        failed(&s, &["diff", "--theirs", "--", "mine.csv"]).0,
        "unknown-path"
    );
    let settled = json(&s, &["add", "both.csv"]);
    assert_eq!(end(&settled)["settled"], 1);
    assert_eq!(end(&json(&s, &["status"]))["unmerged"], 0);
    assert_eq!(failed(&s, &["diff", "--theirs"]).0, "usage");
    // Undone, it is as it was before, with the change that went along and was staged.
    s.ok(&["merge", "--abort"]);
    assert_eq!(s.read("mine.csv"), b"still mine\n");
    assert!(!s.0.join("new.csv").exists());
    assert_eq!(s.read("yours.csv"), b"A\n");
    let status = json(&s, &["status"]);
    assert!(end(&status)["merging"].is_null());
    assert_eq!(
        (
            end(&status)["staged"].clone(),
            end(&status)["unstaged"].clone()
        ),
        (1.into(), 0.into())
    );
    // With the lock of Git, Git merges.
    s.ok(&["restore", "--staged", "--worktree", "mine.csv"]);
    let out = std::process::Command::new("git")
        .arg("init")
        .current_dir(&s.0)
        .output()
        .unwrap();
    assert!(out.status.success());
    s.ok(&["git", "on"]);
    assert_eq!(failed(&s, &["merge", "theirs"]), ("follows-git".into(), 2));
}
/// Both lines edited the same file after the two bases were combined.
#[test]
fn a_conflict_after_a_criss_cross_has_the_combined_base() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    for name in ["f.csv", "g.csv", "h.csv"] {
        s.write(name, b"0\n")
    }
    s.ok(&["add", "."]);
    s.ok(&["commit", "-m", "base"]);
    s.ok(&["switch", "-c", "y"]);
    s.write("g.csv", b"y\n");
    let y1 = commit(&s, "y one");
    s.ok(&["switch", "main"]);
    s.write("f.csv", b"x\n");
    let x1 = commit(&s, "x one");
    // Each takes the first commit of the other.
    s.ok(&["merge", &y1]);
    s.ok(&["switch", "y"]);
    s.ok(&["merge", &x1]);
    s.write("h.csv", b"y\n");
    s.write("f.csv", b"y again\n");
    commit(&s, "y two");
    s.ok(&["switch", "main"]);
    s.write("f.csv", b"x again\n");
    commit(&s, "x two");
    let out = s.run(&["--json", "merge", "y"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Only y changed h.csv. Both sides changed f.csv after it became x.
    assert_eq!(s.read("h.csv"), b"y\n");
    assert_eq!(s.read("f.csv"), b"x again\n");
    assert_eq!(short(&s), ["M  h.csv", "UU f.csv"]);
    assert!(s.ok(&["diff", "--base", "--", "f.csv"]).contains("f.csv"));
    s.ok(&["add", "f.csv"]);
    s.ok(&["merge", "--continue"]);
    assert_eq!(s.read("f.csv"), b"x again\n");
    s.ok(&["fsck"]);
}

#[test]
fn an_exact_move_carries_the_other_sides_edit() {
    let (a, b) = (Some("key,value\n1,old\n"), Some("key,value\n1,new\n"));
    for (old, new) in [
        ([a, b, None], [None, None, a]),
        ([a, None, b], [None, a, None]),
    ] {
        let s = three(&[("old.csv", old), ("new.csv", new)]);
        s.ok(&["merge", "theirs"]);
        assert_eq!(s.read("new.csv"), b.unwrap().as_bytes());
        assert!(!s.0.join("old.csv").exists());
        s.ok(&["fsck"]);
    }
    for rows in [
        vec![("old.csv", [a, None, None]), ("new.csv", [None, a, None])],
        vec![
            ("old.csv", [a, None, None]),
            ("new.csv", [None, a, None]),
            ("other.csv", [None, None, a]),
        ],
        vec![("old.csv", [a, None, b]), ("new.csv", [None, a, b])],
        vec![
            ("old.csv", [a, None, b]),
            ("new.csv", [None, a, None]),
            ("copy.csv", [None, a, None]),
        ],
    ] {
        let s = three(&rows);
        let before = files(&s);
        assert_eq!(s.run(&["merge", "theirs"]).status.code(), Some(1));
        s.ok(&["merge", "--abort"]);
        assert_eq!(files(&s), before);
        s.ok(&["fsck"]);
    }
}

#[test]
fn a_criss_cross_combines_independent_edits_in_the_virtual_base() {
    let s = three(&[
        ("a.csv", [Some("1\n"), Some("2\n"), Some("1\n")]),
        ("b.csv", [Some("1\n"), Some("1\n"), Some("2\n")]),
    ]);
    s.ok(&["branch", "ours"]);
    s.ok(&["merge", "theirs"]);
    s.write("b.csv", b"3\n");
    s.ok(&["commit", "-am", "later on main"]);
    s.ok(&["switch", "theirs"]);
    s.ok(&["merge", "ours"]);
    s.write("a.csv", b"4\n");
    s.ok(&["commit", "-am", "later on theirs"]);
    s.ok(&["merge", "main"]);
    assert_eq!(s.read("a.csv"), b"4\n");
    assert_eq!(s.read("b.csv"), b"3\n");
    s.ok(&["fsck"]);
}
