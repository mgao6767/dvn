use super::*;

#[test]
fn a_tag_names_a_commit() {
    let w = World::new();
    let p = three_versions(&w);
    assert_eq!(tags(&p).len(), 0);
    p.ok(&["tag", "submitted", "HEAD~1"]);
    p.ok(&["tag", "v1.0_final-2"]);
    let log = p.json(&["log"]);
    let found = tags(&p);
    assert_eq!(found.len(), 2);
    let tag = found.iter().find(|tag| tag["name"] == "submitted").unwrap();
    for (field, of) in [("commit", "id"), ("time", "time"), ("message", "message")] {
        assert_eq!(tag[field], log[1][of], "assumed: a field {field:?}: {tag}")
    }
    let text = p.ok(&["tag"]).out;
    assert!(
        text.contains("submitted") && text.contains("version 2"),
        "{text}"
    );
    // The log has them beside the commit, and says nothing where there are none.
    assert_eq!(log[0]["tags"], serde_json::json!(["v1.0_final-2"]));
    assert_eq!(log[1]["tags"], serde_json::json!(["submitted"]));
    assert!(log[2].get("tags").is_none());
    let text = p.ok(&["log"]).out;
    let line = text
        .lines()
        .find(|line| line.contains("submitted"))
        .unwrap();
    assert!(
        line.starts_with("commit "),
        "assumed: in the line of the commit: {text}"
    );
    // A tag works wherever a revision does.
    let of = |rev: &str| p.ok(&["checkout", rev, "--output", "-", "--", "a.csv"]).out;
    assert_eq!((of("submitted"), of("submitted~1")), (A2.into(), A1.into()));
    let shown = p.ok(&["show", "submitted:a.csv"]).out;
    assert!(shown.contains("9.25"), "{shown}");
    p.ok(&["show", "submitted~1:a.csv"]);
    let different = |args: &[&str]| p.json(args).pop().unwrap()["different"] == true;
    assert!(different(&["diff", "submitted", "v1.0_final-2"]));
    assert!(!different(&["diff", "submitted", "HEAD~1"]));
    p.ok(&["tag", "first", "submitted~1"]);
    assert_eq!(of("first"), A1);
    p.refused(&["checkout", "submitted~2"], "unknown-revision");
    p.ok(&["checkout", "submitted", "--", "."]);
    assert_eq!(p.read("a.csv"), A2);
    // It stays at its commit, and nothing else minds it.
    p.write("a.csv", B1);
    p.ok(&["commit", "-a", "-m", "version 4"]);
    p.ok(&["verify"]);
    p.ok(&["gc"]);
    assert_eq!(of("submitted"), A2);
    p.refused(&["tag", "submitted"], "tag-exists");
    p.refused(&["tag", "submitted", "HEAD~3"], "tag-exists");
    assert_eq!(of("submitted"), A2);
    p.ok(&["tag", "--delete", "submitted"]);
    p.refused(&["checkout", "submitted"], "unknown-revision");
    p.run(&["tag", "--delete", "submitted"]).failed();
    p.ok(&["tag", "submitted", "HEAD"]);
    assert_eq!(of("submitted"), B1);
}

/// Where Git changed the lock and the files did not follow, a commit of everything would
/// silently take back the work of a colleague or of another branch.
#[test]
fn a_commit_does_not_take_back_what_git_brought() {
    let w = World::new();
    let p = project(&w);
    let c = colleague(&w);
    // A new version from elsewhere, and a change of one's own.
    p.write("data/a.csv", A2);
    p.save("a");
    c.git(&["pull", "-q"]);
    c.write("data/b.csv", B2);
    let lock = c.read("dvn.lock");
    let e = c.refused(&["commit", "-m", "b"], "not-held");
    assert_eq!(e["path"], "data/a.csv");
    assert_eq!(c.read("dvn.lock"), lock);
    // With the file it works, and also by naming what is meant.
    c.write("data/a.csv", A2);
    c.ok(&["commit", "-m", "both"]);
    assert_eq!(c.data(), files(&[("a.csv", A2), ("b.csv", B2)]));
}

#[test]
fn a_commit_after_a_reset_does_not_mix_branches() {
    let w = World::new();
    let p = two_branches(&w);
    // Without the hook for it, the data is still that of main.
    p.by_hand();
    p.git(&["reset", "-q", "--hard", "side"]);
    let lock = p.read("dvn.lock");
    p.write("data/f.csv", PRECIOUS);
    p.refused(&["commit", "-m", "f"], "behind-lock");
    assert_eq!(p.read("dvn.lock"), lock);
    p.ok(&["commit", "-m", "f", "--", "data/f.csv"]);
    p.ok(&["checkout", "--lock"]);
    let mut wanted = side_data();
    wanted.insert("f.csv".into(), PRECIOUS.into());
    assert_eq!(p.data(), wanted);
    // Now they follow, and going back to an older version is an ordinary change.
    p.ok(&["checkout", "git:main", "--", "data/a.csv"]);
    p.ok(&["commit", "-m", "the old a"]);
    p.ok(&["rm", "--cached", "--", "data/b.csv"]);
    p.ok(&["commit", "-m", "without b"]);
    assert!(!p.lock().contains_key("data/b.csv"));
}

#[test]
fn data_stays_out_of_git_on_every_branch() {
    let w = World::new();
    let p = project(&w);
    p.git(&["branch", "old"]);
    p.write("data/new.csv", PRECIOUS);
    p.ok(&["add", "data/new.csv"]);
    p.git(&["commit", "-q", "-a", "-m", "ignore"]);
    // The file stays, and the list of this branch does not name it.
    p.git(&["switch", "-q", "old"]);
    assert_eq!(p.read("data/new.csv"), PRECIOUS);
    p.git(&["add", "-A"]);
    assert_eq!(p.git(&["ls-files", "data"]).out, "");
    // Somebody insists.
    p.git(&["add", "-f", "data/new.csv"]);
    let said = p.git(&["commit", "-q", "-m", "data"]).err;
    let step = "git rm --cached -- data/new.csv";
    assert!(said.contains(step), "{said}");
    p.git(&["rm", "-q", "--cached", "--", "data/new.csv"]);
    p.ok(&["rm", "--cached", "--", "data/new.csv"]);
    let left = p.git(&["status", "--porcelain", "-uall"]).out;
    assert!(left.contains("data/new.csv"), "it is free again: {left}");
}

/// For text, two files that were added at the same place are a conflict.
#[test]
fn a_merge_goes_file_by_file() {
    let w = World::new();
    let p = project(&w);
    p.git(&["switch", "-q", "-c", "side"]);
    for name in ["data/x.csv", "data/z.csv"] {
        p.write(name, C);
        p.ok(&["add", name]);
    }
    p.save("x and z");
    p.git(&["switch", "-q", "main"]);
    p.write("data/y.csv", D);
    p.ok(&["add", "data/y.csv"]);
    p.save("y");
    p.git(&["merge", "-q", "--no-edit", "side"]);
    let all = ["a", "b", "x", "y", "z"].map(|name| format!("data/{name}.csv"));
    assert!(p.lock().keys().eq(all.iter()));
    p.settled();
    // The same file in two versions: somebody has to choose.
    p.git(&["switch", "-q", "side"]);
    p.write("data/a.csv", A2);
    p.save("a on side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/a.csv", A3);
    p.save("a on main");
    assert_ne!(p.run_git(&["merge", "side"]).code, Some(0));
    p.refused(&["status"], "bad-lock");
    let text = p.read("dvn.lock");
    assert_eq!(text.matches("<<<<<<<").count(), 1, "{text}");
    p.git(&["checkout", "--theirs", "--", "dvn.lock"]);
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.read("data/a.csv"), A2);
}

/// A file that came with the lock and was copied here is not one that somebody took out.
#[test]
fn a_file_that_a_colleague_added_stays_in_the_lock() {
    let w = World::new();
    let p = project(&w);
    let c = colleague(&w);
    c.git(&["branch", "old"]);
    p.write("data/z.csv", C);
    p.ok(&["add", "data/z.csv"]);
    p.save("z");
    c.git(&["pull", "-q", "--ff-only"]);
    let lock = c.read("dvn.lock");
    // It is not here yet, and one's own work can go on.
    c.write("data/b.csv", PRECIOUS);
    c.refused(&["commit", "-m", "b"], "not-held");
    let said = c.ok(&["status", "--lock"]).out;
    let step = "dvn commit -m \"...\" -- data/b.csv";
    assert!(said.contains(step), "{said}");
    c.ok(&["commit", "-m", "b", "--", "data/b.csv"]);
    assert_eq!(c.lock()["data/z.csv"], p.lock()["data/z.csv"]);
    c.write("dvn.lock", &lock);
    c.write("data/b.csv", B1);
    c.write("data/z.csv", C);
    for args in [
        &["commit", "-m", "z", "--", "data/z.csv"][..],
        &["commit", "-m", "z"],
    ] {
        c.ok(args);
        assert_eq!(c.read("dvn.lock"), lock);
    }
    assert!(c.held("data/z.csv"));
    // Taking it out is another thing.
    c.ok(&["rm", "--cached", "--", "data/z.csv"]);
    c.ok(&["commit", "-m", "without z"]);
    assert!(!c.lock().contains_key("data/z.csv"));
}

#[test]
fn data_that_a_checkout_takes_over_stays_out_of_git() {
    let w = World::new();
    let p = project(&w);
    let c = colleague(&w);
    c.git(&["branch", "old"]);
    p.write("data/z.csv", C);
    p.ok(&["add", "data/z.csv"]);
    p.save("z");
    c.git(&["pull", "-q", "--ff-only"]);
    c.write("data/z.csv", C);
    c.ok(&["checkout", "--lock"]);
    c.write("data/z.csv", PRECIOUS);
    c.git(&["switch", "-q", "old"]);
    c.git(&["add", "-A"]);
    assert_eq!(c.git(&["ls-files", "data"]).out, "");
    c.git(&["switch", "-q", "main"]);
    assert_eq!(c.read("data/z.csv"), PRECIOUS);
}

/// The checkout was as good as done, so the next commit is an ordinary one.
#[test]
fn a_commit_after_a_checkout_that_was_stopped_at_its_end() {
    let w = World::new();
    let p = two_branches(&w);
    p.by_hand();
    p.git(&["reset", "-q", "--hard", "side"]);
    let killed = p.with("DVN_TEST_STOP", "after-head");
    let killed = killed.run(&["checkout", "--lock"]);
    assert_eq!(killed.code, Some(86), "{}", killed.all);
    assert_eq!(p.data(), side_data());
    p.write("data/a.csv", PRECIOUS);
    p.ok(&["commit", "-m", "an edit"]);
    assert_eq!(p.states()["data/a.csv"], "same");
}

/// Where each side merged the other before, Git merges the bases first, and that can be a
/// conflict of its own.
#[test]
fn a_merge_with_a_base_that_cannot_be_read() {
    let w = World::new();
    let p = project(&w);
    let entry = |name: &str, n: u32| format!("\n[\"{name}\"]\nid = \"{n:064x}\"\nbytes = {n}\n");
    let lock = |files: &[(&str, u32)]| {
        let files = files.iter().map(|(name, n)| entry(name, *n));
        format!("version = 1\n{}", files.collect::<String>())
    };
    let merge = |ours: &str, theirs: &str| {
        p.write("ours", ours);
        p.write(
            "base",
            &format!("{}\n<<<<<<< a\n=======\n>>>>>>> b\n", lock(&[("b", 1)])),
        );
        p.write("theirs", theirs);
        let done = p.run(&["git", "merge-driver", "ours", "base", "theirs"]);
        (done.code, p.read("ours"))
    };
    let same = lock(&[("b", 2), ("c", 3)]);
    assert_eq!(merge(&same, &same), (Some(0), same.clone()));
    // Nobody knows who changed b, or whether c was added or removed.
    let (code, text) = merge(&same, &lock(&[("b", 1)]));
    assert_eq!(code, Some(1));
    assert_eq!(text.matches("<<<<<<<").count(), 2, "{text}");
    assert_eq!(text.matches("[\"c\"]").count(), 1, "{text}");
}

#[test]
fn a_history_in_a_linked_working_tree_is_at_risk() {
    let w = World::new();
    let p = project(&w);
    p.git(&["worktree", "add", "-q", "-b", "side", "../tree"]);
    let t = w.folder("tree");
    let said = t.ok(&["init"]).err;
    assert!(said.contains("warning[history-at-risk]"), "{said}");
    assert!(said.contains("git worktree lock ."), "{said}");
    t.git(&["worktree", "lock", "."]);
    assert_ne!(p.run_git(&["worktree", "remove", "../tree"]).code, Some(0));
    assert!(t.dir.join(".dvn").is_dir());
}

/// A folder within the first may be another working tree, whose data is not that of it.
#[test]
fn a_working_tree_within_another_is_its_own() {
    let w = World::new();
    let p = project(&w);
    p.git(&["worktree", "add", "-q", "-b", "inner", "inner"]);
    let q = p.within("inner");
    q.write("data/a.csv", PRECIOUS);
    p.write("data/a.csv", A3);
    for args in [
        &["status"][..],
        &["commit", "-m", "x"],
        &["checkout", "--lock", "--force"],
        &["git", "on"],
    ] {
        q.refused(args, "not-a-repository");
    }
    assert_eq!(p.read("data/a.csv"), A3);
    p.ok(&["add", "."]);
    assert!(p.states().keys().all(|path| !path.starts_with("inner")));
    q.ok(&["init"]);
    q.ok(&["add", "data/a.csv"]);
    q.write("data/b.csv", B1);
    q.ok(&["add", "data/b.csv"]);
    q.ok(&["commit", "-m", "here", "--", "data/a.csv", "data/b.csv"]);
    assert_eq!(p.read("data/a.csv"), A3);
}

/// The latest commit of dvn may be the work of another branch.
#[test]
fn on_another_branch_the_latest_commit_is_not_meant() {
    let w = World::new();
    let p = two_branches(&w);
    let log = p.json(&["log"]);
    let done = p.json(&["commit", "-m", "nothing new"]);
    assert_eq!(done[0]["new"], false);
    assert_eq!(done[0]["id"], log[0]["id"], "the commit of this branch");
    p.ok(&["tag", "submitted"]);
    assert_eq!(tags(&p)[0]["commit"], log[0]["id"]);
    p.ok(&["revert", "HEAD"]);
    assert_eq!(p.json(&["log"])[0]["parent"], log[0]["id"]);
    p.record("undo more");
    p.git(&["switch", "-q", "side"]);
    let side = p.json(&["log"]);
    p.ok(&["tag", "side"]);
    assert_eq!(tags(&p)[0]["commit"], side[0]["id"]);
    p.ok(&["revert", "HEAD"]);
}

#[test]
fn names_that_no_tag_can_have_are_refused() {
    let w = World::new();
    let p = three_versions(&w);
    let long = "x".repeat(101);
    for name in [
        "",
        ".a",
        "_a",
        "a.",
        "a.lock",
        "HEAD",
        "head",
        "Head",
        "12345678",
        "deadBEEF01",
        "nul",
        "COM1.txt",
        "a/b",
        "a\\b",
        "../a",
        "a b",
        "a:b",
        "git:a",
        "a~1",
        "\u{e9}",
        &long,
    ] {
        p.run(&["tag", name]).failed();
    }
    p.run(&["tag", "--delete", "../HEAD"]).failed();
    p.run(&["tag", "--delete", "../lock"]).failed();
    assert!(p.exists(".dvn/HEAD") && p.exists(".dvn/lock"));
    assert_eq!(tags(&p).len(), 0);
    let long = &long[1..];
    let good = ["1234567", "deadbeefs", "0", "V2", long];
    for name in good {
        p.ok(&["tag", name]);
        p.ok(&["diff", name]);
    }
    // One name on systems that do not tell the case.
    p.run(&["tag", "v2", "HEAD~1"]).failed();
    p.refused(&["tag", "x", "nope"], "unknown-revision");
    p.refused(&["tag", "x", "HEAD~7"], "unknown-revision");
    assert_eq!(tags(&p).len(), good.len());
    let q = w.folder("new");
    q.ok(&["init"]);
    q.refused(&["tag", "x"], "unknown-revision");
}

#[test]
fn a_tag_of_dvn_does_not_take_a_revision_of_git() {
    let w = World::new();
    let p = project(&w);
    p.run(&["tag", "x", "git:main"]).failed();
    assert_eq!(tags(&p).len(), 0);
    // The same name in both stays two things.
    p.ok(&["tag", "v1"]);
    p.write("data/a.csv", A2);
    p.save("second");
    p.git(&["tag", "v1"]);
    let of = |rev: &str| {
        p.ok(&["checkout", rev, "--output", "-", "--", "data/a.csv"])
            .out
    };
    assert_eq!((of("v1"), of("git:v1")), (A1.into(), A2.into()));
}

#[test]
fn every_new_command_answers_in_json() {
    let w = World::new();
    let p = project(&w);
    for args in [
        &["git", "on"][..],
        &["status", "--lock"],
        &["status", "--lock", "--exact"],
        &["checkout", "--lock"],
        &["checkout", "--lock", "--force"],
        &["checkout", "git:main"],
        &["diff", "git:main"],
        &["diff", "--lock", "/dev/null", "dvn.lock"],
        &["tag", "x"],
        &["tag"],
        &["tag", "--delete", "x"],
        &["git", "off"],
    ] {
        let end = p.json(args).pop().unwrap();
        assert_eq!(end["schema"], 2, "{args:?}: {end}");
        // The same for a person, which is never nothing.
        let text = p.run(args);
        assert!(!(text.out + &text.err).is_empty(), "{args:?}");
    }
    assert_eq!(p.json(&["checkout", "--lock"]).pop().unwrap()["files"], 0);
}

#[test]
fn a_conflict_that_was_added_to_git_has_a_way_out() {
    let w = World::new();
    let p = project(&w);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/a.csv", A3);
    p.save("main");
    let ids = |rev: &str| {
        p.git(&["rev-parse", "--short=12", rev])
            .out
            .trim()
            .to_string()
    };
    let (main, side) = (ids("main"), ids("side"));
    let take = |rev: &str| format!("git checkout {rev} -- dvn.lock");
    let follow = |command: &str, wanted: &str| {
        let args: Vec<_> = command.split(' ').skip(1).collect();
        p.git(&args);
        p.ok(&["status"]);
        p.ok(&["checkout", "--lock", "--force"]);
        assert_eq!(p.read("data/a.csv"), wanted, "{command}");
    };
    for (n, wanted) in [A3, A2, A3, A2].into_iter().enumerate() {
        assert_eq!(p.run_git(&["merge", "side"]).code, Some(1));
        let said = p.refused(&["status"], "bad-lock");
        assert_eq!(commands(&said), CONFLICT, "Git still has both sides");
        // The marks are added, as `git add -A` does to all that is there.
        p.git(&["add", "-A", "."]);
        let said = p.refused(&["status"], "bad-lock");
        assert_eq!(
            commands(&said),
            [take("HEAD"), take("MERGE_HEAD")],
            "{said}"
        );
        if n < 2 {
            follow(commands(&said)[n], wanted);
            p.git(&["merge", "--abort"]);
            continue;
        }
        // And then committed, and one more commit on top.
        p.git(&["commit", "-q", "-m", "with the marks"]);
        p.write("code.py", &format!("print({n})\n"));
        p.record("more");
        for args in [
            &["status"][..],
            &["commit", "-m", "x"],
            &["checkout", "--lock"],
        ] {
            let said = p.refused(args, "bad-lock");
            assert_eq!(commands(&said), [take(&main), take(&side)], "{said}");
        }
        follow(&[take(&main), take(&side)][n - 2], wanted);
        // Back to before the merge, for the other way.
        p.git(&["reset", "-q", "--hard", &main]);
        p.ok(&["checkout", "--lock", "--force"]);
    }
    // Without a commit that has a whole lock, the lock goes and dvn writes it again from
    // its own last commit. Git removes a lock that it lists and cleans away one that it
    // does not.
    for listed in [true, false] {
        let alone = w.folder(if listed { "listed" } else { "unlisted" });
        alone.git(&["init", "-q", "-b", "main"]);
        alone.ok(&["init"]);
        alone.write("data/a.csv", A2);
        alone.ok(&["add", "data"]);
        alone.ok(&["commit", "-m", "first"]);
        alone.write("dvn.lock", "<<<<<<< HEAD\n");
        let remove = match listed {
            true => {
                alone.record("only marks");
                "git rm -q -f -- dvn.lock"
            }
            false => "git clean -q -f -x -- dvn.lock",
        };
        let said = alone.refused(&["status"], "bad-lock");
        assert_eq!(commands(&said), [remove, "dvn git on"], "{said}");
        let args: Vec<_> = remove.split(' ').skip(1).collect();
        alone.git(&args);
        assert!(!alone.exists("dvn.lock"));
        alone.ok(&["git", "on"]);
        alone.ok(&["status"]);
        assert!(alone.read("dvn.lock").contains("data/a.csv"));
    }
}

/// What `status --lock` says of one file.
fn state_of(p: &Folder, path: &str) -> (String, Value) {
    let lines = p.json(&["status", "--lock", "--exact"]);
    let line = lines.iter().find(|line| line["path"] == path).unwrap();
    (
        line["state"].as_str().unwrap().to_string(),
        line["same_table"].clone(),
    )
}

#[test]
fn a_lock_with_table_ids_knows_a_file_that_was_saved_again() {
    let w = World::new();
    let p = project(&w);
    let plain = p.read("dvn.lock");
    assert_eq!(state_of(&p, "data/a.csv").1, Value::Null);
    p.ok(&["git", "on", "--table-ids"]);
    let lock = p.read("dvn.lock");
    assert!(lock.starts_with("version = 2\ntables = \"t1\"\n"), "{lock}");
    assert_eq!(lock.matches("\ntable = \"t1:").count(), 2, "{lock}");
    // It stays on, and saying it again changes nothing.
    for again in [&["git", "on"][..], &["git", "on", "--table-ids"]] {
        p.ok(again);
        assert_eq!(p.read("dvn.lock"), lock)
    }
    p.record("with table IDs");
    assert_eq!(state_of(&p, "data/a.csv"), ("same".into(), Value::Null));
    // The same rows in another order and with other ends of lines: another file, and
    // the same table.
    p.write("data/a.csv", "loan,rate\r\n3,2.0\r\n1,3.5\r\n2,4.0\r\n");
    assert_eq!(
        state_of(&p, "data/a.csv"),
        ("changed".into(), Value::Bool(true))
    );
    let said = p.ok(&["status", "--lock"]).out;
    assert!(said.contains("the same table"), "{said}");
    // Somebody with the lock and the files alone learns the same.
    let reader = w.folder("reader");
    reader.write("dvn.lock", &lock);
    reader.write("data/a.csv", "rate,loan\n3.5,1\n4.0,2\n2.0,3\n");
    reader.write("data/b.csv", B2);
    assert_eq!(
        state_of(&reader, "data/a.csv"),
        ("different".into(), Value::Bool(true))
    );
    assert_eq!(
        state_of(&reader, "data/b.csv"),
        ("different".into(), Value::Bool(false))
    );
    // Another value is another table, and a commit gives the lock the ID of the new one.
    p.write("data/a.csv", A2);
    assert_eq!(
        state_of(&p, "data/a.csv"),
        ("changed".into(), Value::Bool(false))
    );
    p.save("second");
    let second = p.read("dvn.lock");
    let table = |lock: &str, path: &str| {
        let part = lock.split_once(&format!("[\"{path}\"]")).unwrap().1;
        let line = part.lines().find(|line| line.starts_with("table = "));
        line.unwrap().to_string()
    };
    assert_ne!(table(&second, "data/a.csv"), table(&lock, "data/a.csv"));
    assert_eq!(table(&second, "data/b.csv"), table(&lock, "data/b.csv"));
    assert_eq!(state_of(&p, "data/a.csv"), ("same".into(), Value::Null));
    // Off again, the lock is what it would have been.
    p.ok(&["git", "on", "--no-table-ids"]);
    let off = p.read("dvn.lock");
    assert!(
        off.starts_with("version = 1\n") && !off.contains("table"),
        "{off}"
    );
    assert_eq!(ids(&off), ids(&second));
    assert_ne!(off, plain)
}

#[test]
fn table_ids_on_one_branch_do_not_stand_in_the_way_of_a_merge() {
    let w = World::new();
    let p = project(&w);
    p.git(&["checkout", "-q", "-b", "side"]);
    p.ok(&["git", "on", "--table-ids"]);
    p.record("table IDs");
    p.git(&["checkout", "-q", "main"]);
    p.write("data/b.csv", B2);
    p.save("more funds");
    p.git(&["merge", "-q", "side", "-m", "merged"]);
    let lock = p.read("dvn.lock");
    assert!(lock.starts_with("version = 2\ntables = \"t1\"\n"), "{lock}");
    assert!(!lock.contains("<<<<<<<"), "{lock}");
    assert_eq!(p.read("data/b.csv"), B2);
    assert!(
        p.states().values().all(|state| state == "same"),
        "{:?}",
        p.states()
    );
    // The next commit fills in the table that the merge could not know.
    p.write("data/a.csv", A2);
    p.save("after the merge");
    let lock = p.read("dvn.lock");
    assert_eq!(lock.matches("\ntable = \"t1:").count(), 2, "{lock}")
}
