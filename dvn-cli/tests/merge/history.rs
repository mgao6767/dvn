use super::*;

#[test]
fn merging_the_same_change_keeps_local_edits_and_records_both_parents() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("data.csv", b"base\n");
    s.write("other.csv", b"base\n");
    s.ok(&["add", "."]);
    commit(&s, "base");
    s.ok(&["switch", "-c", "theirs"]);
    s.write("data.csv", b"same\n");
    let theirs = commit(&s, "theirs");
    s.ok(&["switch", "main"]);
    s.write("data.csv", b"same\n");
    let ours = commit(&s, "ours");
    s.write("other.csv", b"local\n");
    let done = json(&s, &["merge", "theirs", "-m", "both"]);
    assert_eq!(end(&done)["files"], 0);
    let log = json(&s, &["log", "-n", "1"]);
    assert_eq!(log[0]["parent"], ours);
    assert_eq!(log[0]["merged"][0], theirs);
    assert_eq!(s.read("other.csv"), b"local\n");
    assert_eq!(short(&s), [" M other.csv"]);
    s.ok(&["fsck"]);
}

#[test]
fn diff_includes_a_path_known_only_to_the_conflicts() {
    let s = three(&[("gone.csv", [Some("base"), None, Some("theirs")])]);
    assert_eq!(s.run(&["merge", "theirs"]).status.code(), Some(1));
    for mut args in [vec!["diff"], vec!["diff", "--cached"]] {
        args.extend(["--", "gone.csv", "gone*.csv"]);
        let report = json(&s, &args);
        assert_eq!(report[0]["type"], "unmerged");
        assert_eq!(report[0]["path"], "gone.csv");
        assert_eq!(report[0]["how"], "deleted-by-us");
        assert_eq!(end(&report)["files"], 1);
        args.push("missing*");
        let out = s.run(&args);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert_eq!(failed(&s, &args).0, "unknown-path");
    }
}

#[test]
fn diff_selects_unmerged_files_by_folder_and_pattern() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("data")).unwrap();
    let save = |value: &str| {
        for path in ["data/a.csv", "b.csv"] {
            s.write(path, format!("id,x\n1,{value}\n").as_bytes());
        }
        s.ok(&["add", "-A"]);
        commit(&s, value);
    };
    save("base");
    s.ok(&["switch", "-c", "other"]);
    save("theirs");
    s.ok(&["switch", "main"]);
    save("ours");
    assert_eq!(s.run(&["merge", "other"]).status.code(), Some(1));
    for view in ["--cached", "--ours", "--theirs", "--base"] {
        let expected = json(&s, &["diff", view, "--", "data/a.csv"]);
        for spec in ["data", "data/*.csv", "data/?.csv"] {
            assert_eq!(
                json(&s, &["diff", view, "--", spec]),
                expected,
                "{view} {spec}"
            );
        }
    }
    let open = json(&s, &["diff", "--", "data", "data/*.csv"]);
    assert_eq!(open[0]["type"], "unmerged");
    assert_eq!(open[0]["path"], "data/a.csv");
    assert_eq!(end(&open)["files"], 1);
    assert_eq!(end(&json(&s, &["diff", "--", "*.csv"]))["files"], 2);
    s.ok(&["restore", "--theirs", "--", "data/?.csv"]);
    assert_eq!(s.read("data/a.csv"), b"id,x\n1,theirs\n");
    assert_eq!(s.read("b.csv"), b"id,x\n1,ours\n");
    assert_eq!(end(&json(&s, &["diff", "--cached"]))["files"], 2);
    // Moving away from our copy adds a content diff, but no second file.
    let edited = json(&s, &["diff", "--", "data/a.csv"]);
    assert_eq!(edited[0]["type"], "unmerged");
    assert!(edited.iter().any(|item| item["type"] == "file"));
    assert_eq!(end(&edited)["compared"], 1);
    assert_eq!(end(&edited)["files"], 1);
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
