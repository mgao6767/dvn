use super::*;

// The data follows Git.

#[test]
fn switching_brings_the_data_along() {
    let w = World::new();
    let p = two_branches(&w);
    p.settled();
    let answer = p.git(&["switch", "-q", "side"]);
    assert!(
        !answer.err.trim().is_empty(),
        "one line says what was restored"
    );
    assert_eq!(answer.err.lines().count(), 1, "{}", answer.all);
    assert_eq!(p.data(), side_data());
    p.settled();
    // A tag, the branch before, and the older command.
    p.git(&["tag", "v1", "main"]);
    p.git(&["checkout", "-q", "v1"]);
    assert_eq!(p.data(), main_data());
    p.git(&["switch", "-q", "-"]);
    assert_eq!(p.data(), side_data());
    p.git(&["checkout", "-q", "main"]);
    assert_eq!(p.data(), main_data());
    p.settled();
    // A new branch at the same place has nothing to do.
    p.git(&["switch", "-q", "-c", "third"]);
    assert_eq!(p.data(), main_data());
    // Nothing that a branch needs is removed.
    p.ok(&["gc"]);
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.data(), side_data());
    p.ok(&["verify"]);
}

#[test]
fn taking_only_the_lock_from_git_moves_no_data() {
    let w = World::new();
    let p = two_branches(&w);
    p.git(&["checkout", "-q", "side", "--", "dvn.lock"]);
    assert_eq!(p.data(), main_data());
    let states = p.states();
    let state = |name: &str| states[&format!("data/{name}.csv")].as_str();
    let found = ["a", "b", "c", "f"].map(state);
    assert_eq!(found, ["other", "other", "missing", "same"]);
    assert_eq!(
        state("d"),
        "other",
        "assumed: a commit holds it, the lock has no such file"
    );
    p.ok(&["checkout", "--lock", "--", "data/b.csv"]);
    let mut half = main_data();
    half.insert("b.csv".into(), B2.into());
    assert_eq!(p.data(), half);
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.data(), side_data());
    // Once more there is nothing to do.
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.data(), side_data());
}

#[test]
fn the_state_of_every_file_is_told() {
    let w = World::new();
    let p = two_branches(&w);
    let code = |args: &[&str]| p.run(&[&["status", "--lock"], args].concat()).code;
    assert_eq!(code(&["--exit-code"]), Some(0));
    p.write("data/a.csv", A2);
    p.write("data/b.csv", PRECIOUS);
    p.remove("data/d.csv");
    p.write("data/new.csv", "new\n");
    p.ok(&["add", "data/new.csv"]);
    let states = p.states();
    let state = |name: &str| states[&format!("data/{name}.csv")].as_str();
    let found = ["a", "b", "d", "f"].map(state);
    assert_eq!(found, ["other", "changed", "missing", "same"]);
    assert_eq!(state("new"), "changed", "assumed: no commit holds it");
    assert!(p.held("data/a.csv") && p.held("data/d.csv"));
    assert_eq!(code(&[]), Some(0));
    assert_eq!(code(&["--exit-code"]), Some(1));
    assert_eq!(code(&["--exact", "--exit-code"]), Some(1));
}

#[test]
fn merging_brings_both_changes() {
    let w = World::new();
    let p = project(&w);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("a on side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/b.csv", B2);
    p.save("b on main");
    p.git(&["merge", "-q", "--no-edit", "side"]);
    assert_eq!(p.data(), files(&[("a.csv", A2), ("b.csv", B2)]));
    p.settled();
    // Git made the merge. Repeating a commit makes no extra version.
    let commits = p.commits();
    assert_eq!(commits, 4);
    p.ok(&["tag", "merged"]);
    for _ in 0..2 {
        assert_eq!(p.json(&["commit", "-m", "merged"])[0]["new"], false);
        assert_eq!(p.git(&["status", "--porcelain"]).out, "");
        assert_eq!(p.commits(), commits);
    }
    assert_eq!(p.json(&["log", "merged^2"])[0]["message"], "a on side");
    // This one only moves the branch forward.
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.data(), files(&[("a.csv", A2), ("b.csv", B1)]));
    p.git(&["merge", "-q", "--ff-only", "main"]);
    assert_eq!(p.data(), files(&[("a.csv", A2), ("b.csv", B2)]));
    p.settled();
}

#[test]
fn a_conflict_is_solved_with_the_steps_that_the_error_names() {
    let w = World::new();
    let p = project(&w);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/a.csv", A3);
    p.save("main");
    let before = p.data();
    for (step, wanted) in CONFLICT.iter().zip([A2, A3]) {
        let merged = p.run_git(&["merge", "side"]);
        assert_eq!(merged.code, Some(1), "{}", merged.all);
        let marked = p.read("dvn.lock");
        assert!(marked.contains("<<<<<<<"), "{marked}");
        for args in [
            &["status"][..],
            &["status", "--lock"],
            &["diff"],
            &["commit", "-m", "x"],
            &["checkout", "--lock"],
            &["checkout", "--lock", "--force"],
        ] {
            let error = p.refused(args, "bad-lock");
            assert_eq!(error["exit"], 2);
            assert!(commands(&error).contains(step), "{error}");
        }
        assert_eq!(p.read("dvn.lock"), marked);
        assert_eq!(p.data(), before);
        let args: Vec<_> = step.split(' ').skip(1).collect();
        p.git(&args);
        assert_eq!(p.data(), before, "Git moves no data here");
        p.ok(&["checkout", "--lock"]);
        assert_eq!(p.read("data/a.csv"), wanted);
        p.git(&["add", "dvn.lock"]);
        p.git(&["commit", "-q", "-m", "merged"]);
        p.settled();
        p.git(&["reset", "-q", "--hard", "HEAD~1"]);
        p.ok(&["checkout", "--lock"]);
        assert_eq!(p.data(), before);
    }
}

#[test]
fn what_a_choice_in_a_conflict_drops_is_in_the_history() {
    // Two branches that add a file at the same place are a conflict for Git, in a clone
    // where dvn does not merge the lock.
    let w = World::new();
    let p = project(&w);
    p.git(&["config", "--unset", "merge.dvn.driver"]);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/c.csv", C);
    p.ok(&["add", "data/c.csv"]);
    p.save("c on side");
    p.git(&["switch", "-q", "main"]);
    assert!(!p.exists("data/c.csv"));
    p.write("data/d.csv", D);
    p.ok(&["add", "data/d.csv"]);
    p.save("d on main");
    let merged = p.run_git(&["merge", "side"]);
    assert_eq!(merged.code, Some(1), "{}", merged.all);
    assert_eq!(p.read("data/d.csv"), D);
    p.git(&["checkout", "--theirs", "--", "dvn.lock", ".gitignore"]);
    p.ok(&["checkout", "--lock"]);
    assert!(!p.exists("data/d.csv"));
    assert_eq!(p.read("data/c.csv"), C);
    let old = [
        "checkout",
        "git:main",
        "--output",
        "data/d.csv",
        "--",
        "data/d.csv",
    ];
    p.ok(&old);
    p.ok(&["add", "data/d.csv"]);
    p.save("both");
    let names: Vec<_> = p.data().into_keys().collect();
    assert_eq!(names, ["a.csv", "b.csv", "c.csv", "d.csv"]);
    p.settled();
}

#[test]
fn the_data_follows_a_reset_a_stash_a_revert_and_a_cherry_pick() {
    let w = World::new();
    let p = project(&w);
    p.write("data/a.csv", A2);
    p.save("second");
    let state = || p.states()["data/a.csv"].clone();
    let went = p.git(&["reset", "-q", "--hard", "HEAD~1"]);
    assert!(went.err.contains("dvn: data/a.csv is now"), "{}", went.all);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    // A stash takes the lock, and the data goes with it and comes back with it.
    p.write("data/a.csv", A3);
    p.ok(&["commit", "-m", "third"]);
    p.git(&["stash", "-q"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    p.git(&["stash", "pop", "-q"]);
    assert_eq!((state(), p.read("data/a.csv")), ("same".into(), A3.into()));
    p.record("third");
    // These two are commits that Git makes itself.
    p.git(&["revert", "--no-edit", "HEAD"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    p.git(&["cherry-pick", "HEAD~1"]);
    assert_eq!(p.read("data/a.csv"), A3);
    p.settled();
    // The same from a folder below, and nothing is said where nothing is to do.
    let below = p.within("data");
    let went = below.git(&["reset", "-q", "--hard", "HEAD~1"]);
    assert_eq!(went.err.lines().count(), 1, "{}", went.all);
    assert_eq!(p.read("data/a.csv"), A1);
    let went = p.git(&["reset", "-q", "--hard"]);
    assert_eq!(went.err, "", "{}", went.all);
    // Data that no commit holds stays, and one line says so.
    p.write("data/a.csv", PRECIOUS);
    let went = p.git(&["reset", "-q", "--hard", "HEAD@{1}"]);
    assert!(went.err.contains("dvn"), "{}", went.all);
    assert_eq!(
        (state(), p.read("data/a.csv")),
        ("changed".into(), PRECIOUS.into())
    );
}

#[test]
fn status_tells_the_truth_where_git_runs_no_hook() {
    let w = World::new();
    let p = project(&w);
    p.write("data/a.csv", A2);
    p.save("second");
    p.by_hand();
    let state = || p.states()["data/a.csv"].clone();
    p.git(&["reset", "-q", "--hard", "HEAD~1"]);
    assert_eq!((state(), p.read("data/a.csv")), ("other".into(), A2.into()));
    assert_eq!(p.json(&["status"]).pop().unwrap()["pending"], 1);
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    // The stash takes the lock and leaves the data.
    p.write("data/a.csv", A3);
    p.ok(&["commit", "-m", "third"]);
    p.git(&["stash", "-q"]);
    assert_eq!((state(), p.read("data/a.csv")), ("other".into(), A3.into()));
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    p.git(&["stash", "pop", "-q"]);
    assert_eq!(state(), "other");
    p.ok(&["checkout", "--lock"]);
    assert_eq!((state(), p.read("data/a.csv")), ("same".into(), A3.into()));
}

#[test]
fn the_log_names_the_branches_and_tags_of_git() {
    let w = World::new();
    let p = two_branches(&w);
    p.git(&["tag", "v1"]);
    assert_eq!(
        p.json(&["log"])[0]["git"],
        serde_json::json!(["main", "v1"])
    );
    let log = p.json(&["log", "side"]);
    assert_eq!(log[0]["git"], serde_json::json!(["side"]));
    assert_eq!(log[1]["git"], serde_json::json!(["main", "v1"]));
    assert!(log[2].get("git").is_none(), "{}", log[2]);
    let text = p.ok(&["log", "side"]).out;
    let line = text.lines().find(|line| line.contains("git: ")).unwrap();
    assert!(line.ends_with("git: side"), "{text}");
    assert!(text.contains("git: main, v1\n"), "{text}");
    // A branch whose data no commit here holds is named nowhere, and without Git
    // nothing is.
    let alone = p.without_git().json(&["log"]);
    assert!(alone.iter().all(|line| line.get("git").is_none()));
}

#[test]
fn the_data_of_a_git_revision_is_written_into_a_folder() {
    let w = World::new();
    let p = two_branches(&w);
    let all = ["checkout", "git:side", "--into", "package"];
    let end = p.json(&all).pop().unwrap();
    assert_eq!(
        (&end["files"], &end["path"]),
        (&4.into(), &"package".into())
    );
    for (name, text) in side_data() {
        assert_eq!(p.read(&format!("package/data/{name}")), text)
    }
    assert_eq!(p.data(), main_data());
    // No file is replaced, and then none is written.
    p.remove("package/data/c.csv");
    let error = p.refused(&all, "destination-exists");
    assert_eq!(error["exit"], 3);
    assert!(!p.exists("package/data/c.csv"));
    // Only the files that are named, and from a commit of dvn as well.
    let one = ["checkout", "git:side", "--into", "one", "--", "data/c.csv"];
    assert_eq!(p.json(&one).pop().unwrap()["files"], 1);
    assert!(p.exists("one/data/c.csv") && !p.exists("one/data/a.csv"));
    p.ok(&["checkout", "HEAD", "--into", "latest"]);
    assert!(!p.exists("latest/data/c.csv"));
    assert!(p.exists("latest/data/d.csv"));
    let none = ["checkout", "git:main", "--into", "two", "--", "data/c.csv"];
    p.refused(&none, "unknown-path");
    assert!(!p.exists("two"));
    let inside = ["checkout", "git:side", "--into", ".dvn/x"];
    p.refused(&inside, "unsupported-path");
    assert!(!p.exists(".dvn/x"));
    p.run(&["checkout", "--lock", "--into", "three"]).failed();
}

#[test]
fn rebasing_brings_the_data_along() {
    let w = World::new();
    let p = project(&w);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/b.csv", B2);
    p.save("main");
    p.git(&["switch", "-q", "side"]);
    p.git(&["rebase", "-q", "main"]);
    assert_eq!(p.data(), files(&[("a.csv", A2), ("b.csv", B2)]));
    p.settled();
    // The same with data that no commit holds.
    p.git(&["reset", "-q", "--hard", "HEAD~1"]);
    p.write("code.py", "print(2)\n");
    p.git(&["commit", "-q", "-a", "-m", "code"]);
    p.write("data/a.csv", PRECIOUS);
    p.git(&["rebase", "-q", "--onto", "HEAD~2", "HEAD~1"]);
    assert_ne!(
        p.states()["data/b.csv"],
        "same",
        "the lock is another one now"
    );
    assert_eq!(p.data(), files(&[("a.csv", PRECIOUS), ("b.csv", B2)]));
}

#[test]
fn an_interrupted_checkout_of_the_lock_is_finished_or_undone() {
    let w = World::new();
    let p = two_branches(&w);
    p.by_hand();
    for point in ["plan", "backup-0", "install-0", "after-head"] {
        p.git(&["reset", "-q", "--hard", "side"]);
        let killed = p.with("DVN_TEST_STOP", point).run(&["checkout", "--lock"]);
        assert_eq!(killed.code, Some(86), "{point}: {}", killed.all);
        p.ok(&["recover"]);
        let found = p.data();
        assert!(
            found == main_data() || found == side_data(),
            "{point}: {found:?}"
        );
        p.ok(&["checkout", "--lock"]);
        assert_eq!(p.data(), side_data(), "{point}");
        p.git(&["reset", "-q", "--hard", "HEAD~1"]);
        p.ok(&["checkout", "--lock"]);
        assert_eq!(p.data(), main_data(), "{point}");
    }
    p.settled();
    p.ok(&["verify"]);
}
