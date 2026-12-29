use super::*;

#[test]
fn a_git_merge_with_one_data_history_keeps_the_recorded_corrections() {
    let w = World::new();
    let p = share(&w);
    p.git(&["switch", "-c", "code"]);
    p.write("code.py", "print(2)\n");
    p.record("only code");
    p.git(&["switch", "main"]);
    p.git(&["merge", "--no-ff", "--no-commit", "code"]);
    p.write("data/a.csv", A2);
    p.ok(&["commit", "-m", "first correction"]);
    p.write("data/a.csv", A3);
    p.ok(&["commit", "-m", "second correction"]);
    let before = p.json(&["log"]);
    p.record("include the new code");
    p.ok(&["push"]);
    let r = reader(&w);
    r.ok(&["fetch"]);
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.read("data/a.csv"), A3);
    let log = r.json(&["log"]);
    assert_eq!(log[0]["id"], before[0]["id"], "{log:?}");
    assert_eq!(log[1]["id"], before[1]["id"]);
    assert_eq!(log[3]["commits"], 3);
    assert_eq!(r.json(&["show", "git:HEAD"])[0]["id"], before[0]["id"]);
    assert_eq!(p.json(&["log"])[0]["id"], before[0]["id"]);
    assert_eq!(
        r.ok(&["checkout", "HEAD~1", "--output", "-", "--", "data/a.csv"])
            .out,
        A2
    );
    r.ok(&["verify"]);
}

#[test]
fn a_merge_that_restores_the_original_bytes_still_needs_the_new_history() {
    let w = World::new();
    let p = share(&w);
    p.ok(&["push"]);
    p.git(&["switch", "-c", "code"]);
    p.write("code.py", "print(2)\n");
    p.record("only code");
    p.git(&["switch", "main"]);
    p.git(&["merge", "--no-ff", "--no-commit", "code"]);
    p.write("data/a.csv", A2);
    p.ok(&["commit", "-m", "try a correction"]);
    p.write("data/a.csv", A1);
    p.ok(&["commit", "-m", "withdraw it"]);
    p.record("merge code");
    let r = reader(&w);
    r.ok(&["fetch"]);
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.read("data/a.csv"), A1);
    r.refused(&["log"], "not-held");
    r.refused(&["log", "git:HEAD"], "not-held");
    r.refused(&["push"], "not-held");
    p.ok(&["push"]);
    r.ok(&["fetch"]);
    let log = r.json(&["log"]);
    assert_eq!(log[0]["message"], "withdraw it");
    assert_eq!(log[1]["message"], "try a correction");
    assert_eq!(log[2]["message"], "first");
    r.ok(&["verify"]);
}

#[test]
fn a_correction_made_while_resolving_a_merge_stays_on_its_side() {
    let w = World::new();
    let p = share(&w);
    p.git(&["switch", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("theirs");
    p.git(&["switch", "main"]);
    p.write("data/a.csv", A3);
    p.save("ours");
    assert_eq!(p.run_git(&["merge", "side"]).code, Some(1));
    p.git(&["checkout", "--ours", "--", "dvn.lock"]);
    p.git(&["add", "dvn.lock"]);
    p.write("data/a.csv", A1);
    p.ok(&["commit", "-m", "correct ours"]);
    let correction = p.json(&["log"])[0]["id"].clone();
    p.record("resolve");
    p.ok(&["push"]);
    let r = reader(&w);
    r.ok(&["fetch"]);
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.read("data/a.csv"), A1);
    assert_eq!(r.json(&["log"])[0]["parent"], correction);
    assert_eq!(r.json(&["log", "HEAD^1^"])[0]["message"], "ours");
    assert_eq!(r.json(&["log", "HEAD^2"])[0]["message"], "theirs");
    r.ok(&["verify"]);
}

#[test]
fn a_conflict_resolved_with_ours_keeps_the_other_history() {
    let w = World::new();
    let p = share(&w);
    p.git(&["switch", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("theirs");
    p.git(&["switch", "main"]);
    p.write("data/a.csv", A3);
    p.save("ours");
    p.git(&["tag", "before"]);
    assert_eq!(p.run_git(&["merge", "side"]).code, Some(1));
    p.git(&["checkout", "--ours", "--", "dvn.lock"]);
    p.record("keep ours");
    p.git(&["tag", "-a", "after", "-m", "merged"]);
    p.write("code.py", "print(2)\n");
    p.record("only code");
    p.ok(&["push"]);
    let r = reader(&w);
    r.ok(&["fetch"]);
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.read("data/a.csv"), A3);
    let log = r.json(&["log"]);
    assert_eq!(log[0]["message"], "keep ours");
    assert_eq!(
        log[0]["git"],
        serde_json::json!(["after", "main", "origin/main"])
    );
    assert_eq!(
        r.json(&["show", "HEAD^"])[0]["git"],
        serde_json::json!(["before"])
    );
    // A Git tag can still name the merge after Git has moved on to code edits.
    assert_eq!(r.json(&["show", "git:after"])[0]["id"], log[0]["id"]);
    assert_eq!(r.json(&["log", "git:before..git:after"])[2]["commits"], 2);
    assert_eq!(r.json(&["log", "git:after^2"])[0]["message"], "theirs");
    assert_eq!(r.json(&["log", "git:origin/side"])[0]["message"], "theirs");
    assert_eq!(
        r.json(&["diff", "git:before...git:origin/side"]),
        r.json(&["diff", "HEAD^1...HEAD^2"])
    );
    assert!(
        r.ok(&["log", "--oneline"])
            .out
            .lines()
            .next()
            .unwrap()
            .contains("git:main")
    );
    assert_eq!(r.json(&["log", "HEAD^1"])[0]["message"], "ours");
    assert_eq!(r.json(&["log", "HEAD^2"])[0]["message"], "theirs");
}

#[test]
fn the_same_correction_on_two_branches_keeps_each_message() {
    let w = World::new();
    let p = share(&w);
    p.git(&["switch", "-c", "private"]);
    p.write("data/a.csv", A2);
    p.save("private investigation");
    p.git(&["switch", "main"]);
    p.write("data/a.csv", A2);
    p.save("published correction");
    p.ok(&["push"]);
    let r = reader(&w);
    r.ok(&["fetch"]);
    assert_eq!(r.json(&["log"])[0]["message"], "published correction");
    assert!(!r.ok(&["log"]).out.contains("private investigation"));
}

#[test]
fn a_lock_copied_from_another_branch_cannot_send_its_history_by_accident() {
    let w = World::new();
    let p = share(&w);
    p.git(&["switch", "-c", "private"]);
    p.write("data/a.csv", PRECIOUS);
    p.save("not for main");
    p.git(&["switch", "main"]);
    p.git(&["restore", "--source=private", "dvn.lock"]);
    p.refused(&["push"], "pending-changes");
    assert_eq!(
        w.folder("data.dvn").json(&["verify"]).pop().unwrap()["commits"],
        0
    );
}

#[test]
fn after_a_fast_forward_a_coauthor_can_commit_on_the_new_tip() {
    let w = World::new();
    let p = share(&w);
    p.git(&["switch", "-c", "edit"]);
    p.write("data/a.csv", A2);
    p.save("first correction");
    p.write("data/a.csv", A3);
    p.save("second correction");
    p.git(&["switch", "main"]);
    p.git(&["merge", "--ff-only", "edit"]);
    p.ok(&["push"]);
    let r = reader(&w);
    r.ok(&["fetch"]);
    r.ok(&["checkout", "--lock"]);
    let log = r.json(&["log"]);
    assert_eq!(log[3]["commits"], 3);
    assert_eq!(log[0]["message"], "second correction");
    assert_eq!(log[1]["message"], "first correction");
    r.write("data/b.csv", B3);
    r.save("add funds");
    assert_eq!(r.json(&["log"])[0]["parent"], log[0]["id"]);
    r.ok(&["push"]);
}

#[test]
fn a_nested_merge_can_be_shared_in_one_push() {
    let w = World::new();
    let p = share(&w);
    p.git(&["switch", "-c", "rates"]);
    p.write("data/a.csv", A2);
    p.save("rates");
    p.git(&["switch", "main"]);
    p.write("data/b.csv", B2);
    p.save("funds");
    p.git(&["merge", "--no-edit", "rates"]);
    p.git(&["switch", "-c", "extra", "rates"]);
    p.write("data/c.csv", C);
    p.ok(&["add", "data/c.csv"]);
    p.save("extra");
    p.git(&["switch", "main"]);
    p.git(&["merge", "--no-edit", "extra"]);
    p.ok(&["push"]);
    let r = reader(&w);
    r.refused(&["log"], "not-held");
    r.refused(&["log", "git:HEAD"], "not-held");
    r.ok(&["fetch"]);
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.json(&["log", "HEAD^1^2"])[0]["message"], "rates");
    same_graph(&r);
    assert_eq!(r.json(&["log", "HEAD^2"])[0]["message"], "extra");
    assert_eq!(r.json(&["log"])[6]["commits"], 6);
    r.settled();
    r.ok(&["verify"]);
}
