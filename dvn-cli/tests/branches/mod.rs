//! Branches and `HEAD`: what the first step of the Git model promises.
use super::{Sandbox, crash, repository_fixture};
use serde_json::Value;
use std::fs;

fn json(s: &Sandbox, args: &[&str]) -> Vec<Value> {
    let out = s.ok(&[&["--json"], args].concat());
    out.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}
/// The name of the error and the exit code.
fn failed(s: &Sandbox, args: &[&str]) -> (String, i64) {
    let out = s.run(&[&["--json"], args].concat());
    assert!(!out.status.success(), "{args:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    let name = error["error"].as_str().unwrap().to_string();
    (name, error["exit"].as_i64().unwrap())
}
/// The branch of `HEAD`, or nothing, and its commit.
fn head(s: &Sandbox) -> (Option<String>, Option<String>) {
    let end = json(s, &["branch"]).pop().unwrap();
    let text = |v: &Value| v.as_str().map(str::to_string);
    (text(&end["head"]), text(&end["commit"]))
}
fn names(s: &Sandbox) -> Vec<String> {
    let all = json(s, &["branch"]);
    let name = |b: &Value| b["name"].as_str().map(str::to_string);
    all.iter().filter_map(name).collect()
}
fn clean(s: &Sandbox) -> bool {
    json(s, &["status"]).pop().unwrap()["clean"] == true
}
fn header(s: &Sandbox) -> String {
    String::from_utf8(s.read(".dvn/FORMAT")).unwrap()
}
/// `main` with `a` and `b`, and `side` after it, where `a` differs and `c` is new.
fn two_branches() -> Sandbox {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("a", b"a on main");
    s.write("b", b"b on both");
    s.ok(&["add", "--", "a", "b"]);
    s.ok(&["commit", "-a", "-m", "first"]);
    s.ok(&["switch", "-c", "side"]);
    s.write("a", b"a on side");
    s.write("c", b"c on side");
    s.ok(&["add", "--", "c"]);
    s.ok(&["commit", "-a", "-m", "on side"]);
    s
}

#[test]
fn a_repository_of_0_5_0_opens_with_the_branch_main() {
    let s = repository_fixture(include_str!("../fixtures/format-1.hex"));
    let old = header(&s);
    let (branch, commit) = head(&s);
    assert_eq!(branch.as_deref(), Some("main"));
    let all = json(&s, &["branch"]);
    assert_eq!(all.len(), 2);
    assert_eq!(all[0]["name"], "main");
    assert_eq!(all[0]["current"], true);
    assert_eq!(all[0]["commit"].as_str(), commit.as_deref());
    assert_eq!(s.ok(&["log", "main", "--json"]), s.ok(&["log", "--json"]));
    assert_eq!(header(&s), old);
    // A commit on its one branch leaves it as an older dvn reads it.
    s.write("sample", b"once more");
    s.ok(&["commit", "-a", "-m", "next"]);
    assert!(!header(&s).contains("refs-v1"));
    s.ok(&["verify"]);
    // Its first other branch says so in the header, and tells the person once.
    let out = s.run(&["branch", "side"]);
    assert!(out.status.success());
    let told = String::from_utf8(out.stderr).unwrap();
    assert!(told.contains("0.5.0"), "{told}");
    assert!(header(&s).contains(",notes-v1,refs-v1\n"));
    let out = s.run(&["branch", "other"]);
    assert!(out.status.success() && out.stderr.is_empty());
    assert_eq!(names(&s), ["main", "other", "side"]);
    s.ok(&["verify"]);
}

#[test]
fn a_repository_stays_readable_for_0_5_0_until_it_has_names() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("a", b"one");
    s.ok(&["add", "--", "a"]);
    // What is staged is more than an older dvn knows, until it is committed.
    assert!(header(&s).contains("refs-v1"));
    s.ok(&["commit", "-m", "first"]);
    let plain = header(&s);
    assert!(!plain.contains("refs-v1"));
    // What only reads, or fails, leaves the header alone.
    s.ok(&["branch"]);
    s.ok(&["log", "--oneline", "main"]);
    assert_eq!(failed(&s, &["branch", "bad name"]).0, "bad-name");
    assert_eq!(failed(&s, &["switch", "never"]).0, "unknown-revision");
    s.ok(&["restore", "--source", "HEAD", "a"]);
    s.ok(&["switch", "main"]);
    assert_eq!(header(&s), plain);
    // Leaving the branch for its own commit is a name already.
    s.ok(&["switch", "--detach"]);
    assert!(header(&s).contains(",notes-v1,refs-v1\n"));
    // A dvn that does not know a capability names it and reads nothing.
    let later = header(&s).replace("refs-v1", "refs-v1,packs-v9");
    s.write(".dvn/FORMAT", later.as_bytes());
    let out = s.run(&["--json", "status"]);
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["error"], "newer-repository");
    assert!(error["message"].as_str().unwrap().contains("packs-v9"));
    assert_eq!(out.status.code(), Some(5));
}

#[test]
fn two_branches_take_different_commits_and_switch_puts_their_files_in_place() {
    let s = two_branches();
    let (on, side) = head(&s);
    assert_eq!(on.as_deref(), Some("side"));
    s.ok(&["switch", "main"]);
    let (on, main) = head(&s);
    assert_eq!(on.as_deref(), Some("main"));
    assert_ne!(main, side);
    assert_eq!(s.read("a"), b"a on main");
    assert!(!s.0.join("c").exists());
    // Each takes its own commits.
    s.write("b", b"b on main");
    s.ok(&["commit", "-a", "-m", "on main"]);
    let (_, main) = head(&s);
    let said = |rev: &str| -> Vec<String> {
        let mut all = json(&s, &["log", rev]);
        all.pop();
        let message = |c: &Value| c["message"].as_str().unwrap().to_string();
        all.iter().map(message).collect()
    };
    assert_eq!(said("main"), ["on main", "first"]);
    assert_eq!(said("side"), ["on side", "first"]);
    assert_eq!(said("refs/heads/side"), ["on side", "first"]);
    assert_eq!(said("main..side"), ["on side"]);
    assert_eq!(said("side..main"), ["on main"]);
    assert_eq!(said("side.."), ["on main"]);
    assert_eq!(said("side~1"), ["first"]);
    assert_eq!(said("side^"), ["first"]);
    for _ in 0..2 {
        s.ok(&["switch", "side"]);
        assert_eq!(head(&s), (Some("side".into()), side.clone()));
        assert_eq!(s.read("a"), b"a on side");
        assert_eq!(s.read("b"), b"b on both");
        assert_eq!(s.read("c"), b"c on side");
        assert!(clean(&s));
        s.ok(&["switch", "main"]);
        assert_eq!(head(&s), (Some("main".into()), main.clone()));
        assert_eq!(s.read("a"), b"a on main");
        assert_eq!(s.read("b"), b"b on main");
        assert!(!s.0.join("c").exists());
        assert!(clean(&s));
    }
    s.ok(&["verify"]);
    // Nothing that a branch leads to is unused.
    s.ok(&["gc"]);
    s.ok(&["switch", "side"]);
    assert_eq!(s.read("c"), b"c on side");
    s.ok(&["verify"]);
}

#[test]
fn a_switch_keeps_changes_where_the_commits_agree_and_loses_none() {
    let s = two_branches();
    // b is the same in both commits, so its change comes along, as in Git.
    s.write("b", b"b in progress");
    s.ok(&["switch", "main"]);
    assert_eq!(s.read("b"), b"b in progress");
    assert_eq!(s.read("a"), b"a on main");
    s.ok(&["switch", "side"]);
    assert_eq!(s.read("b"), b"b in progress");
    // a differs between them, so a change to it would be lost.
    s.write("a", b"a in progress");
    assert_eq!(
        failed(&s, &["switch", "main"]),
        ("pending-changes".into(), 3)
    );
    assert_eq!(failed(&s, &["checkout", "main"]).0, "pending-changes");
    let detach = ["switch", "--detach", "main"];
    assert_eq!(failed(&s, &detach).0, "pending-changes");
    assert_eq!(head(&s).0.as_deref(), Some("side"));
    assert_eq!(s.read("a"), b"a in progress");
    // A file of the other branch that is in the way and not tracked is not replaced.
    s.ok(&["restore", "a", "b"]);
    s.ok(&["switch", "main"]);
    s.write("c", b"mine");
    assert_eq!(failed(&s, &["switch", "side"]).1, 3);
    assert_eq!(s.read("c"), b"mine");
    assert_eq!(head(&s).0.as_deref(), Some("main"));
    // Said in so many words, the changes go.
    s.remove("c");
    s.write("a", b"a in progress");
    s.ok(&["switch", "--discard-changes", "side"]);
    assert_eq!(s.read("a"), b"a on side");
    assert!(clean(&s));
}

#[test]
fn a_script_can_check_the_branch_before_it_adds_a_file() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    assert_eq!(s.ok(&["symbolic-ref", "HEAD"]), "refs/heads/main\n");
    assert_eq!(s.ok(&["symbolic-ref", "--short", "HEAD"]), "main\n");
    s.write("a", b"one");
    s.ok(&["add", "a"]);
    assert!(s.ok(&["commit", "-m", "first"]).contains("on main"));
    s.ok(&["switch", "-c", "data/loans"]);
    assert_eq!(
        json(&s, &["symbolic-ref", "--short", "HEAD"])[0]["branch"],
        "data/loans"
    );
    s.write("a", b"two");
    assert_eq!(
        json(&s, &["commit", "-a", "-m", "next"])[0]["branch"],
        "data/loans"
    );
    s.ok(&["checkout", "HEAD~1"]);
    let out = s.run(&["symbolic-ref", "-q", "HEAD"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty() && out.stderr.is_empty());
    assert_eq!(
        failed(&s, &["symbolic-ref", "--short", "HEAD"]),
        ("detached-head".into(), 3)
    );
    assert!(
        s.run(&["symbolic-ref", "HEAD", "refs/heads/main"])
            .status
            .code()
            != Some(0)
    );
    assert!(head(&s).0.is_none());
}

#[test]
fn a_commit_on_no_branch_says_how_to_keep_it() {
    let s = two_branches();
    s.ok(&["checkout", "HEAD~1"]);
    s.write("a", b"from the script");
    let out = s.run(&["commit", "-a", "-m", "from Stata"]);
    assert!(out.status.success());
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains("on no branch")
    );
    let warning = String::from_utf8(out.stderr).unwrap();
    assert!(
        warning.contains("warning[detached-head]") && warning.contains("dvn switch -c"),
        "{warning}"
    );
    s.write("a", b"another edit");
    s.ok(&["add", "a"]);
    let out = s.run(&["commit", "-m", "staged", "--json"]);
    assert!(out.status.success());
    let warning: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(warning["warning"], "detached-head");
    let text = String::from_utf8(out.stdout).unwrap();
    let commit: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(commit.get("branch"), Some(&Value::Null));
    s.ok(&["switch", "-c", "keep"]);
    assert_eq!(head(&s).1.as_deref(), commit["id"].as_str());
}

#[test]
fn head_can_name_a_commit_and_what_is_left_behind_is_told() {
    let s = two_branches();
    let (_, side) = head(&s);
    s.ok(&["checkout", "main"]);
    let (_, main) = head(&s);
    // As in Git, a revision that is no branch leaves the branches.
    let end = json(&s, &["checkout", "side~0"]).pop().unwrap();
    assert!(end["branch"].is_null());
    assert_eq!(head(&s), (None, side.clone()));
    assert_eq!(s.read("a"), b"a on side");
    s.write("a", b"a alone");
    s.ok(&["commit", "-a", "-m", "alone"]);
    let (none, alone) = head(&s);
    assert!(none.is_none() && alone != side);
    // The branches stayed where they were.
    let at = |name: &str| {
        let all = json(&s, &["branch"]);
        let branch = all.iter().find(|b| b["name"] == name).unwrap();
        branch["commit"].as_str().map(str::to_string)
    };
    assert_eq!((at("main"), at("side")), (main, side));
    let end = json(&s, &["switch", "main"]).pop().unwrap();
    assert_eq!(end["left"].as_str(), alone.as_deref());
    let alone = alone.unwrap();
    // Until gc it can still get a name.
    s.ok(&["branch", "kept", &alone]);
    s.ok(&["gc"]);
    s.ok(&["switch", "kept"]);
    assert_eq!(s.read("a"), b"a alone");
    let end = json(&s, &["switch", "main"]).pop().unwrap();
    assert!(end["left"].is_null());
    // Without a name the reflog still keeps it. Once that lets it go, gc removes it,
    // and what the branches lead to stays.
    s.ok(&["branch", "-D", "kept"]);
    s.ok(&["gc"]);
    s.ok(&["log", &alone]);
    s.ok(&["reflog", "expire", "--expire=now", "--all"]);
    s.ok(&["gc"]);
    assert_eq!(failed(&s, &["log", &alone]).0, "unknown-revision");
    s.ok(&["verify"]);
    s.ok(&["switch", "side"]);
    assert_eq!(s.read("c"), b"c on side");
}

#[test]
fn branches_are_made_renamed_and_deleted_with_care() {
    let s = two_branches();
    for bad in [
        "a b",
        "a..b",
        "x.lock",
        "refs/",
        "/a",
        "a/",
        "HEAD",
        "deadbeef01",
        "a\\b",
        ".a",
        "a.",
    ] {
        assert_eq!(failed(&s, &["branch", bad]).0, "bad-name", "{bad}");
    }
    assert_eq!(failed(&s, &["branch", "side"]), ("branch-exists".into(), 3));
    assert_eq!(failed(&s, &["switch", "-c", "main"]).0, "branch-exists");
    assert_eq!(
        failed(&s, &["branch", "-d", "side"]),
        ("branch-in-use".into(), 3)
    );
    s.ok(&["branch", "topic/one", "main"]);
    s.ok(&["tag", "v1", "main"]);
    assert_eq!(failed(&s, &["branch", "v1"]).0, "branch-exists");
    assert_eq!(failed(&s, &["tag", "side"]).0, "branch-exists");
    s.ok(&["switch", "main"]);
    // side has a commit that main does not lead to.
    assert_eq!(
        failed(&s, &["branch", "-d", "side"]),
        ("not-merged".into(), 3)
    );
    s.ok(&["branch", "-d", "topic/one"]);
    s.ok(&["branch", "-m", "side", "paper"]);
    s.ok(&["branch", "-m", "trunk"]);
    assert_eq!(head(&s).0.as_deref(), Some("trunk"));
    assert_eq!(names(&s), ["paper", "trunk"]);
    s.ok(&["switch", "paper"]);
    assert_eq!(s.read("c"), b"c on side");
    s.ok(&["verify"]);
}

#[test]
fn renaming_a_branch_keeps_its_reflog() {
    let s = two_branches();
    let second = head(&s).1.unwrap();
    s.ok(&["reset", "--hard", "HEAD^"]);
    s.ok(&["switch", "main"]);
    // Only the branch reflog remembers the reset commit.
    fs::remove_file(s.0.join(".dvn/logs/HEAD")).unwrap();
    s.ok(&["branch", "-m", "side", "paper"]);
    let log = json(&s, &["reflog", "paper"]);
    assert_eq!(
        log[0]["what"],
        "Branch: renamed refs/heads/side to refs/heads/paper"
    );
    assert_eq!(log[0]["from"], log[0]["commit"]);
    assert_eq!(log[2]["commit"], second);
    assert!(!s.0.join(".dvn/logs/heads/=side").exists());
    assert!(!s.0.join(".dvn/logs/HEAD").exists());
    s.ok(&["branch", "-m", "trunk"]);
    let log = json(&s, &["reflog"]);
    assert_eq!(
        log[0]["what"],
        "Branch: renamed refs/heads/main to refs/heads/trunk"
    );
    assert_eq!(
        json(&s, &["reflog", "trunk"])[1]["what"],
        "commit (initial): first"
    );
    s.ok(&["gc"]);
    assert_eq!(json(&s, &["log", "-n", "1", "paper@{2}"])[0]["id"], second);
}

#[test]
fn a_new_repository_can_start_on_another_branch() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.ok(&["switch", "-c", "trunk"]);
    assert_eq!(head(&s), (Some("trunk".into()), None));
    s.write("a", b"one");
    s.ok(&["add", "--", "a"]);
    s.ok(&["commit", "-a", "-m", "first"]);
    assert_eq!(names(&s), ["trunk"]);
    assert_eq!(head(&s).0.as_deref(), Some("trunk"));
    assert_eq!(failed(&s, &["switch", "main"]).0, "unknown-revision");
    s.ok(&["verify"]);
}

#[test]
fn an_interrupted_switch_ends_on_one_branch_with_its_files() {
    for point in [
        "plan",
        "staged-0",
        "backup-0",
        "install-0",
        "backup-1",
        "before-head",
        "after-head",
    ] {
        let s = two_branches();
        let (_, side) = head(&s);
        crash(&s, &["switch", "main"], point);
        s.ok(&["recover"]);
        let (branch, commit) = head(&s);
        match branch.as_deref() {
            Some("main") => {
                assert_ne!(commit, side, "{point}");
                assert_eq!(s.read("a"), b"a on main", "{point}");
                assert!(!s.0.join("c").exists(), "{point}");
            }
            Some("side") => {
                assert_eq!(commit, side, "{point}");
                assert_eq!(s.read("a"), b"a on side", "{point}");
                assert_eq!(s.read("c"), b"c on side", "{point}");
            }
            other => panic!("{point}: {other:?}"),
        }
        assert!(clean(&s), "{point}");
        s.ok(&["verify"]);
        // Both ways still work.
        s.ok(&["switch", "main"]);
        s.ok(&["switch", "side"]);
        assert_eq!(s.read("c"), b"c on side", "{point}");
    }
}

#[test]
fn an_interrupted_change_of_names_is_whole_or_not_there() {
    for (point, there) in [("before-head", false), ("after-head", true)] {
        let s = two_branches();
        crash(&s, &["branch", "new", "main"], point);
        assert_eq!(names(&s).contains(&"new".to_string()), there, "{point}");
        crash(&s, &["branch", "-m", "side", "moved"], point);
        let now = if there { "moved" } else { "side" };
        assert_eq!(head(&s).0.as_deref(), Some(now));
        s.ok(&["verify"]);
        s.ok(&["gc"]);
        s.ok(&["switch", "main"]);
        assert_eq!(s.read("a"), b"a on main");
    }
    // The first name of a repository: the header is ahead of the state, never behind.
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("a", b"one");
    s.ok(&["add", "--", "a"]);
    s.ok(&["commit", "-a", "-m", "first"]);
    crash(&s, &["branch", "new"], "before-head");
    assert!(header(&s).contains("refs-v1"));
    assert_eq!(names(&s), ["main"]);
    s.ok(&["branch", "new"]);
    s.ok(&["verify"]);
}

#[test]
fn any_commit_can_be_reverted_if_its_files_were_not_changed_again() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("a", b"a1");
    s.write("b", b"b1");
    s.ok(&["add", "--", "a", "b"]);
    s.ok(&["commit", "-a", "-m", "one"]);
    s.write("a", b"a2");
    s.write("new", b"n");
    s.ok(&["add", "--", "new"]);
    s.ok(&["commit", "-a", "-m", "two"]);
    s.write("b", b"b2");
    s.ok(&["commit", "-a", "-m", "three"]);
    let two = json(&s, &["log"])[1]["id"].as_str().unwrap().to_string();
    // What two did goes back, and what three did stays.
    let end = json(&s, &["revert", "HEAD~1"]).pop().unwrap();
    assert_eq!(end["undone"].as_str(), Some(&two[..]));
    assert_eq!((s.read("a"), s.read("b")), (b"a1".to_vec(), b"b2".to_vec()));
    assert!(!s.0.join("new").exists());
    let log = json(&s, &["log"]);
    assert_eq!(log[0]["message"], format!("Revert {two}"));
    assert_eq!(log[0]["parent"], log[1]["id"]);
    assert!(clean(&s));
    // Twice is nothing, and a file that changed again is not guessed at.
    assert_eq!(failed(&s, &["revert", &two]).0, "nothing-to-undo");
    s.write("b", b"b3");
    s.ok(&["commit", "-a", "-m", "five"]);
    assert_eq!(failed(&s, &["revert", "HEAD~2"]), ("conflict".into(), 3));
    assert_eq!(s.read("b"), b"b3");
    // The latest one goes back as it always did.
    let end = json(&s, &["revert", "HEAD"]).pop().unwrap();
    assert!(end.get("undone").is_none());
    assert_eq!(s.read("b"), b"b2");
    s.ok(&["verify"]);
}

#[test]
fn forgetting_keeps_what_the_tip_of_a_branch_holds() {
    let s = two_branches();
    s.ok(&["switch", "main"]);
    s.write("a", b"a newer on main");
    s.ok(&["commit", "-a", "-m", "newer"]);
    s.ok(&["forget", "--force", "a"]);
    // The first version on main is gone, and the one of side is its latest there.
    s.ok(&["verify"]);
    let old = s.run(&["checkout", "main~1", "--output", "-", "--", "a"]);
    assert!(!old.status.success());
    s.ok(&["switch", "side"]);
    assert_eq!(s.read("a"), b"a on side");
    assert!(fs::metadata(s.0.join("c")).is_ok());
}

#[test]
fn old_spellings_still_work() {
    let s = two_branches();
    assert_eq!(s.ok(&["log", "--limit", "1"]), s.ok(&["log", "-n", "1"]));
    s.ok(&["tag", "v1"]);
    s.ok(&["tag", "--delete", "v1"]);
    s.ok(&["tag", "v1"]);
    s.ok(&["tag", "-d", "v1"]);
    assert_eq!(s.ok(&["tag", "-l"]), s.ok(&["tag"]));
}

#[test]
fn path_checkout_reads_the_index_and_leaves_it_in_place() {
    let s = two_branches();
    s.write("a", b"staged");
    s.ok(&["add", "a"]);
    for args in [&["checkout", "-f", "--", "a"][..], &["checkout", "--", "a"]] {
        s.write("a", b"later");
        s.ok(args);
        assert_eq!(s.read("a"), b"staged");
        assert_eq!(
            s.run(&["diff", "--staged", "--exit-code", "--", "a"])
                .status
                .code(),
            Some(1)
        );
    }
}

#[test]
fn all_with_a_path_stages_only_that_path() {
    let s = two_branches();
    s.remove("a");
    s.write("b", b"later");
    let before = s.read(".dvn/HEAD");
    assert!(!s.run(&["add", "-A", "--", "absent"]).status.success());
    assert_eq!(before, s.read(".dvn/HEAD"));
    s.ok(&["add", "-A", "--", "a"]);
    s.ok(&["diff", "--staged", "--exit-code", "--", "b"]);
    s.ok(&["commit", "-m", "only a"]);
    s.ok(&["restore", "b"]);
    assert_eq!(s.read("b"), b"b on both");
    assert!(!s.0.join("a").exists());
}

#[test]
fn a_bad_rebase_target_leaves_the_original_branch_in_place() {
    let s = two_branches();
    let before = s.read(".dvn/HEAD");
    let log = s.read(".dvn/logs/HEAD");
    for args in [
        &["rebase", "missing", "main"][..],
        &["rebase", "--onto", "missing", "side", "main"],
    ] {
        assert_eq!(failed(&s, args).0, "unknown-revision");
        assert_eq!(s.read(".dvn/HEAD"), before);
        assert_eq!(s.read(".dvn/logs/HEAD"), log);
        assert_eq!(s.read("a"), b"a on side");
    }
}

#[test]
fn parent_steps_reject_non_ascii_suffixes() {
    let s = two_branches();
    for rev in ["HEAD~1é", "HEAD^一", "HEAD~1..HEAD^0é"] {
        assert_eq!(failed(&s, &["log", rev]).0, "unknown-revision");
    }
}

#[test]
fn pathspecs_follow_subtrees_and_the_index() {
    let s = two_branches();
    fs::create_dir(s.0.join("folder")).unwrap();
    s.write("folder/a.csv", b"v\n2\n");
    s.write("folder/b.txt", b"untracked");
    s.ok(&["add", "--", "*.csv"]);
    s.ok(&["commit", "-m", "csv"]);
    s.ok(&["gc"]);
    for name in [".", "folder", "*.csv", "folder/?.csv"] {
        let log = s.ok(&["log", "--oneline", "--", name]);
        assert!(log.contains("csv"));
    }
    s.write("folder/a.csv", b"v\n3\n");
    s.ok(&["restore", "--", "folder/*.csv"]);
    assert_eq!(s.read("folder/a.csv"), b"v\n2\n");
    assert_eq!(s.read("folder/b.txt"), b"untracked");
    s.ok(&["diff", "--exit-code", "HEAD", "--", "."]);
    assert!(!s.run(&["log", "--", "*.dta"]).status.success());
}

#[test]
fn shared_revision_names_follow_checkout_and_reset() {
    let s = two_branches();
    let old = head(&s).1.unwrap();
    s.ok(&["switch", "main"]);
    assert_eq!(json(&s, &["log", "@{-1}"])[0]["id"], old);
    s.ok(&["checkout", "-"]);
    s.ok(&["reset", "--hard", "HEAD~1"]);
    assert_eq!(json(&s, &["log", "ORIG_HEAD"])[0]["id"], old);
}
