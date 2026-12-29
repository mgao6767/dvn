use super::*;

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
    s.write("c.csv", b"local\n");
    for action in ["--skip", "--abort"] {
        assert_eq!(lines(&s, &["cherry-pick", "HEAD"]).0, Some(1));
        s.ok(&["cherry-pick", action]);
        assert_eq!(s.read("c.csv"), b"local\n");
        assert_eq!(short(&s), [" M c.csv"]);
    }
    assert_eq!(messages(&s), ["t2", "t1", "ours", "base"]);
    s.ok(&["fsck"]);
}
