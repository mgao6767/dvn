use super::*;

// Data that no commit holds is never lost.

/// Ways to have data that only the disk has: what it is, where, and how it came about. All
/// of them begin on `main` and are in the way of `side`.
type Threat = (&'static str, &'static str, fn(&Folder));
const THREATS: [Threat; 9] = [
    ("an edit", "a", |p| p.write("data/a.csv", "edited\n")),
    ("an edit that shows in no size or time", "a", |p| {
        let path = p.dir.join("data/a.csv");
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        p.write("data/a.csv", PRECIOUS);
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(time).unwrap()
    }),
    ("an edit of a file that only this branch has", "d", |p| {
        p.write("data/d.csv", PRECIOUS)
    }),
    ("an edit of a file that is the same on both", "f", |p| {
        p.write("data/f.csv", PRECIOUS)
    }),
    (
        "a file of nobody where the other branch has one",
        "c",
        |p| p.write("data/c.csv", PRECIOUS),
    ),
    ("a new file where the other branch has one", "c", |p| {
        p.write("data/c.csv", PRECIOUS);
        p.ok(&["add", "data/c.csv"]);
        p.git(&["checkout", "-q", "--", ".gitignore"]);
    }),
    ("a new file that no branch has", "e", |p| {
        p.write("data/e.csv", PRECIOUS);
        p.ok(&["add", "data/e.csv"]);
        p.git(&["checkout", "-q", "--", ".gitignore"]);
    }),
    ("an edit that a failed commit stored in part", "a", |p| {
        p.write("data/a.csv", PRECIOUS);
        let killed = p.with("DVN_TEST_STOP", "before-head");
        let killed = killed.run(&["commit", "-m", "killed"]);
        assert_eq!(killed.code, Some(86), "{}", killed.all);
    }),
    ("an edit, and what dvn noted is damaged", "a", |p| {
        p.write("data/a.csv", PRECIOUS);
        p.write(".dvn/seen", "garbage\n")
    }),
];

/// Go from `main` to the lock of `side` in this way with every threat, one at a time.
fn nothing_is_lost(threats: &[Threat], hook: bool, go: fn(&Folder) -> Answer) {
    for (what, name, spoil) in threats {
        let w = World::new();
        let p = two_branches(&w);
        let wanted = p.git(&["show", "side:dvn.lock"]).out;
        spoil(&p);
        let before = p.data();
        let went = go(&p);
        // Git did its part, and all of the data is as it was, not only the file at risk.
        assert_eq!(p.read("dvn.lock"), wanted, "{what}: {}", went.all);
        assert_eq!(p.data(), before, "{what}: {}", went.all);
        assert!(
            !hook || went.err.matches("dvn:").count() == 1,
            "{what}, and it is not said once: {}",
            went.all
        );
        let answer = p.run(&["--json", "checkout", "--lock"]).failed();
        let error = error_of(&answer);
        let name = format!("data/{name}.csv");
        assert!(
            error["error"] == "pending-changes" || error["error"] == "destination-exists",
            "{what}: {error}"
        );
        assert_eq!(
            (&error["exit"], &error["path"]),
            (&3.into(), &name.as_str().into())
        );
        assert_eq!(p.data(), before, "{what}: {}", answer.all);
        assert_eq!(p.states()[&name], "changed", "{what}");
    }
}
pub(super) fn switch(p: &Folder) -> Answer {
    p.git(&["switch", "-q", "side"])
}
pub(super) fn merge(p: &Folder) -> Answer {
    p.write("main.py", "print(2)\n");
    p.git(&["add", "main.py"]);
    p.git(&["commit", "-q", "-m", "code"]);
    p.git(&["merge", "-q", "--no-edit", "side"])
}
pub(super) fn reset(p: &Folder) -> Answer {
    p.git(&["reset", "-q", "--hard", "side"])
}
pub(super) fn pull(p: &Folder) -> Answer {
    p.git(&["init", "-q", "--bare", "../shared.git"]);
    p.git(&["push", "-q", "../shared.git", "side"]);
    p.git(&["pull", "-q", "--ff-only", "../shared.git", "side"])
}
// In parts, so that they run side by side.
#[test]
fn switching_loses_nothing() {
    nothing_is_lost(&THREATS[..5], true, switch)
}

#[test]
fn switching_loses_nothing_that_is_new_or_half_stored() {
    nothing_is_lost(&THREATS[5..], true, switch)
}

#[test]
fn merging_loses_nothing() {
    nothing_is_lost(&THREATS[..5], true, merge)
}

#[test]
fn merging_loses_nothing_that_is_new_or_half_stored() {
    nothing_is_lost(&THREATS[5..], true, merge)
}

#[test]
fn a_checkout_of_the_lock_loses_nothing() {
    nothing_is_lost(&THREATS[..5], false, reset)
}

#[test]
fn a_checkout_of_the_lock_loses_nothing_that_is_new_or_half_stored() {
    nothing_is_lost(&THREATS[5..], false, reset)
}

#[test]
fn pulling_loses_nothing() {
    nothing_is_lost(&THREATS[..5], true, pull)
}

#[test]
fn pulling_loses_nothing_that_is_new_or_half_stored() {
    nothing_is_lost(&THREATS[5..], true, pull)
}

#[test]
fn data_that_is_safe_elsewhere_is_replaced() {
    // The same rule from the other side: it does not refuse where nothing is at risk.
    let w = World::new();
    let p = two_branches(&w);
    // An older version, a file that is there already, and one that a commit holds.
    p.write("data/a.csv", A3);
    p.ok(&["commit", "-m", "one more", "--", "data/a.csv"]);
    p.git(&["checkout", "-q", "HEAD", "--", "dvn.lock"]);
    p.write("data/c.csv", C);
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.data(), side_data());
    p.settled();
    // With --force, and only with it, an edit goes.
    p.write("data/a.csv", PRECIOUS);
    p.write("data/b.csv", PRECIOUS);
    p.refused(&["checkout", "--lock"], "pending-changes");
    p.refused(
        &["checkout", "--lock", "--", "data/a.csv"],
        "pending-changes",
    );
    p.ok(&["checkout", "--lock", "--force", "--", "data/a.csv"]);
    assert_eq!(p.read("data/a.csv"), A2);
    assert_eq!(p.read("data/b.csv"), PRECIOUS);
    // Kept with a commit, it can be left and found again.
    p.save("precious");
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.data(), main_data());
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.read("data/b.csv"), PRECIOUS);
    p.remove("data/b.csv");
    p.ok(&["checkout", "--lock", "--force"]);
    assert_eq!(p.read("data/b.csv"), PRECIOUS);
    p.settled();
}
// Clones, and data that is not here.

#[test]
fn a_pull_from_another_clone_names_data_that_is_not_held() {
    let w = World::new();
    let p = project(&w);
    let c = colleague(&w);
    p.write("data/a.csv", A2);
    p.write("data/b.csv", B2);
    p.save("new data");
    let before = c.data();
    let pulled = c.git(&["pull", "-q", "--ff-only"]);
    assert_eq!(c.data(), before, "nothing is done by half: {}", pulled.all);
    assert!(
        pulled.err.contains("dvn"),
        "one line says so: {}",
        pulled.all
    );
    assert_eq!(c.states()["data/a.csv"], "other");
    assert!(!c.held("data/a.csv") && c.held("data/b.csv"));
    for args in [
        &["checkout", "--lock"][..],
        &["checkout", "--lock", "--force"],
        &["checkout", "--lock", "--", "data/a.csv"],
        &["diff"],
        &["checkout", "git:HEAD"],
        &["checkout", "git:HEAD", "--output", "-", "--", "data/a.csv"],
        &["show", "git:HEAD:data/a.csv"],
        &["commit", "-m", "x"],
    ] {
        let error = c.refused(args, "not-held");
        let text = error.to_string();
        assert!(text.contains("data/a.csv"), "{args:?}: {text}");
        assert_eq!(c.data(), before, "{args:?}");
    }
    // Git shows what it can, and does not fail.
    let shown = c.git(&["diff", "HEAD~1"]);
    let line = shown.out.lines().find(|line| line.contains("data/a.csv"));
    assert!(
        line.is_some() && shown.out.contains("not held here"),
        "{}",
        shown.all
    );
    assert!(
        shown.out.contains("3000"),
        "the rows of b are there: {}",
        shown.all
    );
    // What is held can be had by name.
    c.ok(&["checkout", "--lock", "--", "data/b.csv"]);
    assert_eq!(c.data(), files(&[("a.csv", A1), ("b.csv", B2)]));
    // The file arrives in another way, and is the right one.
    c.write("data/a.csv", A2);
    assert_eq!(c.states()["data/a.csv"], "same");
    c.ok(&["commit", "-m", "from a colleague"]);
    assert!(c.held("data/a.csv"));
    c.settled();
    // Once more, now with an edit that nobody has.
    p.write("data/a.csv", A3);
    p.save("newer data");
    c.write("data/a.csv", PRECIOUS);
    c.git(&["pull", "-q", "--ff-only"]);
    assert_eq!(c.read("data/a.csv"), PRECIOUS);
    assert_eq!(c.states()["data/a.csv"], "changed");
    c.run(&["checkout", "--lock"]).failed();
    c.run(&["checkout", "--lock", "--force"]).failed();
    assert_eq!(c.read("data/a.csv"), PRECIOUS);
    // The colleague's version is replaced only by naming the file.
    c.refused(&["commit", "-m", "mine"], "not-held");
    c.ok(&["commit", "-m", "mine", "--", "data/a.csv"]);
    assert_eq!(c.states()["data/a.csv"], "same");
}

#[test]
fn checking_a_lock_reads_the_file_even_if_its_size_and_time_match() {
    let w = World::new();
    let p = project(&w);
    let path = p.dir.join("data/a.csv");
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(A1.len(), PRECIOUS.len());
    p.write("data/a.csv", PRECIOUS);
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    let exact = p.json(&["status", "--lock", "--exact"]);
    assert_eq!(exact[0]["state"], "changed");
    assert_eq!(p.json(&["status", "--lock"]), exact);
    assert_eq!(p.run(&["status", "--lock", "--exit-code"]).code, Some(1));
    p.refused(&["checkout", "--lock"], "pending-changes");
    p.refused(
        &["checkout", "--lock", "--", "data/a.csv"],
        "pending-changes",
    );
    let on = p.ok(&["git", "on"]);
    assert!(on.out.contains("dvn status --lock"), "{}", on.all);
    assert_eq!(p.read("data/a.csv"), PRECIOUS);
}

#[test]
fn a_clone_is_checked_without_a_repository() {
    let w = World::new();
    let p = project(&w);
    p.write("data/c.csv", C);
    p.ok(&["add", "data/c.csv"]);
    p.save("three files");
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    let missing = |state: &String| state == "missing";
    assert!(c.states().values().all(missing));
    c.write("data/a.csv", A1);
    // As long as the right one, and another.
    c.write("data/b.csv", &B1.replace("10", "11"));
    let states = c.states();
    let states: Vec<_> = states.iter().map(|(p, s)| (&p[..], &s[..])).collect();
    let expected = [
        ("data/a.csv", "same"),
        ("data/b.csv", "different"),
        ("data/c.csv", "missing"),
    ];
    assert_eq!(states, expected);
    assert_eq!(c.run(&["status", "--lock"]).code, Some(0));
    assert_eq!(c.run(&["status", "--lock", "--exit-code"]).code, Some(1));
    c.write("data/b.csv", B1);
    c.write("data/c.csv", C);
    assert_eq!(c.run(&["status", "--lock", "--exit-code"]).code, Some(0));
    assert!(!c.exists(".dvn"), "nothing is made");
    // Everything else still needs a repository.
    c.refused(&["status"], "not-a-repository");
    w.folder("empty folder").run(&["status", "--lock"]).failed();
}

#[test]
fn another_worktree_leaves_the_data_of_the_first_alone() {
    let w = World::new();
    let p = two_branches(&w);
    p.write("data/a.csv", PRECIOUS);
    let mut before = main_data();
    before.insert("a.csv".into(), PRECIOUS.into());
    // One beside the first, and one within it.
    p.git(&["worktree", "add", "-q", "../second tree", "side"]);
    p.git(&["worktree", "add", "-q", "--detach", "inner", "side"]);
    assert_eq!(p.data(), before);
    p.write("data/a.csv", A1);
    p.within("inner")
        .git(&["checkout", "-q", "--detach", "main"]);
    p.within("inner")
        .git(&["checkout", "-q", "--detach", "side"]);
    assert_eq!(p.data(), main_data());
    let s = w.folder("second tree");
    assert!(s.states().values().all(|state| state == "missing"));
    s.git(&["switch", "-q", "-c", "third"]);
    assert_eq!(p.data(), main_data());
    // It can have a repository of its own.
    s.ok(&["init"]);
    for (name, text) in side_data() {
        s.write(&format!("data/{name}"), &text);
        s.ok(&["add", &format!("data/{name}")]);
    }
    s.ok(&["commit", "-m", "here as well"]);
    s.settled();
    s.write("data/a.csv", A3);
    s.save("third");
    s.git(&["switch", "-q", "side"]);
    assert_eq!(s.data(), side_data());
    assert_eq!(p.data(), main_data());
    assert!(p.states().values().all(|state| state == "same"));
}
