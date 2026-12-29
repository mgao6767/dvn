use super::*;

/// Two commits with a lock each, as two branches have them. The newer one is there.
pub(super) fn branches() -> (Sandbox, String, String) {
    let s = Sandbox::with(&[("a.csv", "1\n"), ("b.csv", "1\n"), ("old.csv", "o\n")]);
    let mut repo = s.open();
    repo.start_lock().unwrap();
    let one = s.lock();
    s.write("a.csv", "2\n");
    s.write("new.csv", "n\n");
    repo.track(&["old.csv".into()], false).unwrap();
    fs::remove_file(s.0.join("old.csv")).unwrap();
    repo.track(&["new.csv".into()], true).unwrap();
    repo.commit("second").unwrap();
    let two = s.lock();
    (s, one, two)
}

#[test]
fn a_switch_brings_the_files_of_the_lock() {
    let (s, one, two) = branches();
    s.switch(&one);
    let mut repo = s.open();
    let found = states(&repo);
    let expected = [
        ("a.csv", "other", true),
        ("b.csv", "same", true),
        ("new.csv", "other", true),
        ("old.csv", "missing", true),
    ];
    assert_eq!(found, expected.map(|(p, s, h)| (p.to_string(), s, h)));
    assert_eq!(state(&repo, "a.csv"), Some(FileState::Modified));
    assert_eq!(state(&repo, "b.csv"), Some(FileState::Unchanged));
    let done = repo.checkout_lock(&[], false).unwrap();
    assert_eq!(done.from, Lock::NAME);
    assert_eq!(
        done.text().lines().next().unwrap(),
        "restored from dvn.lock: 3 files changed"
    );
    assert_eq!(repo.tracked(), ["a.csv", "b.csv", "old.csv"]);
    assert_eq!((s.read("a.csv"), s.has("new.csv")), ("1\n".into(), false));
    assert_eq!(s.lock(), one);
    assert!(states(&repo).iter().all(|(_, state, _)| *state == "same"));
    assert!(repo.status(false).unwrap().text(None).starts_with("clean"));
    hints_are_true(&repo);
    // Nothing is read again now: every file is known by its size and time.
    let known = repo.known().unwrap();
    for (p, id) in repo.base_tree().unwrap() {
        let now = scan::stamp(&s.0, &p).unwrap().unwrap().hint();
        assert_eq!(known.id(&p, now), Some(id), "{p}");
    }
    drop(known);
    let state_id = repo.state_id;
    assert!(repo.checkout_lock(&[], false).unwrap().files.is_empty());
    assert_eq!(repo.state_id, state_id);
    // An older branch goes on from its own tip.
    let tip = repo.history_tip().unwrap();
    assert_ne!(tip, repo.state.tip);
    assert!(!repo.commit("none").unwrap().new);
    s.write("b.csv", "3\n");
    let done = repo.commit_files("b", &["b.csv".into()], nothing).unwrap();
    assert_eq!((done.added, done.modified, done.removed), (0, 1, 0));
    let three = [("a.csv", "1\n"), ("b.csv", "3\n"), ("old.csv", "o\n")];
    assert_eq!(s.lock(), at_tip(&repo, &three));
    assert_eq!(head(&repo), repo.base_tree().unwrap());
    assert_eq!(
        repo.commit_obj(repo.state.tip.unwrap()).unwrap().parent,
        tip
    );
    hints_are_true(&repo);
    assert!(repo.status(false).unwrap().text(None).starts_with("clean"));
    drop(repo);
    s.switch(&two);
    s.open().checkout_lock(&[], false).unwrap();
    assert_eq!((s.read("a.csv"), s.has("old.csv")), ("2\n".into(), false));
    s.open().verify().unwrap();
}

#[test]
fn hints_mean_the_last_commit_whatever_the_lock_says() {
    let (s, one, _) = branches();
    // The files are those of the last commit, and the lock is the older one.
    s.switch(&one);
    let mut repo = s.open();
    repo.commit_files("b", &["b.csv".into()], nothing).unwrap();
    // b.csv was as in the lock, so there was nothing to commit.
    assert_eq!(repo.log(None, &[]).unwrap().all, 1);
    hints_are_true(&repo);
    s.write("b.csv", "3\n");
    repo.commit_files("b", &["b.csv".into()], nothing).unwrap();
    // The last commit has the older a.csv now, and the working file has not.
    assert_eq!(repo.state.tracked["a.csv"], None);
    assert_eq!(state(&repo, "a.csv"), Some(FileState::Modified));
    hints_are_true(&repo);
    let now = scan::stamp(&s.0, "a.csv").unwrap().unwrap().hint();
    assert!(repo.known().unwrap().id("a.csv", now).is_some());
    // Without what was noted, everything is the same.
    for damage in [&b"damaged"[..], b""] {
        fs::write(s.0.join(".dvn/seen"), damage).unwrap();
        assert_eq!(state(&repo, "a.csv"), Some(FileState::Modified));
    }
    // Without the lock, too.
    drop(repo);
    fs::remove_file(s.0.join(Lock::NAME)).unwrap();
    assert_eq!(state(&s.open(), "a.csv"), Some(FileState::Modified));
}

#[test]
fn nothing_that_no_commit_holds_is_replaced() {
    let (s, one, _) = branches();
    let refuse = |name: &str, about: &str| {
        let (before, mut repo) = (s.files(), s.open());
        let (state, tip) = (repo.state_id, repo.state.tip);
        let e = repo.checkout_lock(&[], false).unwrap_err();
        assert_eq!((e.name, e.path.as_deref()), (name, Some(about)));
        assert_eq!((repo.state_id, repo.state.tip), (state, tip));
        assert_eq!(s.files(), before);
        e
    };
    s.switch(&one);
    s.write("a.csv", "mine\n");
    let e = refuse("pending-changes", "a.csv");
    assert_eq!(next(&e)[1], "dvn checkout --force --lock -- a.csv");
    let found = states(&s.open());
    assert_eq!(found[0], ("a.csv".into(), "changed", true));
    // The same for a file that would go.
    s.write("a.csv", "2\n");
    s.write("new.csv", "mine\n");
    refuse("pending-changes", "new.csv");
    // A file in the way that nobody tracks, unless it is the right one.
    s.write("new.csv", "n\n");
    s.write("old.csv", "mine\n");
    refuse("destination-exists", "old.csv");
    s.write("old.csv", "o\n");
    s.open().checkout_lock(&[], false).unwrap();
    assert!(!s.has("new.csv") && s.read("a.csv") == "1\n");
    assert_eq!(s.open().tracked(), ["a.csv", "b.csv", "old.csv"]);
    // A choice of files leaves the others alone, and force takes what is asked for.
    s.write("a.csv", "mine\n");
    s.write("b.csv", "mine\n");
    let mut repo = s.open();
    let e = repo.checkout_lock(&["x".into()], false).unwrap_err();
    assert_eq!(e.name, "unknown-path");
    repo.checkout_lock(&["b.csv".into()], true).unwrap();
    assert_eq!(
        (s.read("a.csv"), s.read("b.csv")),
        ("mine\n".into(), "1\n".into())
    );
    // An ordinary checkout goes by the lock as well.
    let e = repo.checkout("HEAD", &[], false).unwrap_err();
    assert_eq!(
        (e.name, e.path.as_deref()),
        ("pending-changes", Some("a.csv"))
    );
    repo.checkout_lock(&["a.csv".into()], true).unwrap();
    repo.checkout("HEAD", &[], false).unwrap();
    assert_eq!(s.read("a.csv"), "1\n");
    repo.checkout("main", &[], false).unwrap();
    assert_eq!(s.read("a.csv"), "2\n");
}

#[test]
fn an_edit_that_hides_from_size_and_time_is_not_lost() {
    let (s, one, two) = branches();
    let hide = |text: &str| {
        let path = s.0.join("a.csv");
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, text).unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(time).unwrap()
    };
    // Once the hint of the last commit is deceived, and once what was noted at a checkout.
    for (lock, right) in [(&one, "1\n"), (&two, "2\n")] {
        let mut repo = s.open();
        repo.checkout_lock(&[], false).unwrap();
        drop(repo);
        s.switch(lock);
        let old = s.read("a.csv");
        hide("x\n");
        let e = s.open().checkout_lock(&[], false).unwrap_err();
        assert_eq!(
            (e.name, e.path.as_deref()),
            ("pending-changes", Some("a.csv"))
        );
        assert_eq!(s.read("a.csv"), "x\n");
        s.write("a.csv", &old);
        s.open().checkout_lock(&[], false).unwrap();
        assert_eq!(s.read("a.csv"), right);
    }
    // A missing file is put back without force.
    fs::remove_file(s.0.join("a.csv")).unwrap();
    s.open().checkout_lock(&[], false).unwrap();
    assert_eq!(s.read("a.csv"), "2\n");
}

#[test]
fn what_a_failed_commit_left_is_not_held() {
    let (s, one, _) = branches();
    s.write("a.csv", "mine\n");
    let mut repo = s.open();
    let id = repo.working_id("a.csv", None).unwrap().unwrap();
    // It fails after the lists of chunks are written, because the lock was replaced.
    let result = repo.commit_files("x", &[], |_| {
        s.switch(&one);
        ControlFlow::Continue(())
    });
    assert_eq!(result.unwrap_err().name, "file-changed-during-read");
    assert!(repo.db.join("manifests").join(hex(&id)).is_file());
    drop(repo);
    let mut repo = s.open();
    assert_eq!(states(&repo)[0], ("a.csv".into(), "changed", true));
    let e = repo.checkout_lock(&[], false).unwrap_err();
    assert_eq!(e.name, "pending-changes");
    // Nor does a lock that names it make it so.
    drop(repo);
    s.switch(&lock_of(&[
        ("a.csv", "mine\n"),
        ("b.csv", "1\n"),
        ("new.csv", "n\n"),
    ]));
    let mut repo = s.open();
    assert_eq!(states(&repo)[0], ("a.csv".into(), "same", false));
    let e = repo.checkout("HEAD", &[], false).unwrap_err();
    assert_eq!(
        (e.name, e.path.as_deref()),
        ("pending-changes", Some("a.csv"))
    );
    // What the lock names is committed then, although nothing differs from it.
    let done = repo.commit("x").unwrap();
    assert!(done.new && !done.lock_written);
    assert_eq!(states(&repo)[0], ("a.csv".into(), "same", true));
    repo.verify().unwrap();
    repo.checkout("HEAD~1", &[], false).unwrap();
    repo.checkout_lock(&[], false).unwrap();
    assert_eq!(s.read("a.csv"), "mine\n")
}

#[test]
fn a_lock_may_name_what_is_not_here() {
    let big: String = (0..60_000).map(|n| format!("{n},{}\n", n * 7)).collect();
    let more = big.replacen("\n9,", "\n9,1", 1);
    let s = Sandbox::with(&[("a.csv", "1\n"), ("b.csv", &big)]);
    s.open().start_lock().unwrap();
    // It came by `git pull`, and a.csv and b.csv are newer there.
    s.switch(&lock_of(&[("a.csv", "new\n"), ("b.csv", &more)]));
    let before = s.files();
    let mut repo = s.open();
    let found = states(&repo);
    assert!(
        found
            .iter()
            .all(|(_, state, held)| *state == "other" && !held)
    );
    let e = repo.checkout_lock(&[], true).unwrap_err();
    assert_eq!((e.name, e.path.as_deref()), ("not-held", Some("a.csv")));
    let opts = DiffOptions::default();
    let e = repo.diff(&[], &[], &opts, Vec::new()).unwrap_err();
    assert_eq!((e.name, e.path.as_deref()), ("not-held", Some("a.csv")));
    let e = repo.commit("all").unwrap_err();
    assert_eq!((e.name, e.path.as_deref()), ("not-held", Some("a.csv")));
    assert_eq!(s.files(), before);
    // One file can be committed. The lock goes on naming the other, which nobody has here.
    let own = big.replacen("\n7,", "\n7,7", 1);
    s.write("b.csv", &own);
    let done = repo.commit_files("b", &["b.csv".into()], nothing).unwrap();
    assert_eq!((done.new, done.modified, done.removed), (true, 1, 0));
    assert_eq!(s.lock(), lock_of(&[("a.csv", "new\n"), ("b.csv", &own)]));
    assert!(lock_of(&[("a.csv", "1\n")]).contains(&hex(&head(&repo)["a.csv"])));
    assert_eq!(repo.commit("all").unwrap_err().name, "not-held");
    hints_are_true(&repo);
    drop(repo);
    s.switch(&lock_of(&[("a.csv", "new\n"), ("b.csv", &more)]));
    let mut repo = s.open();
    // The files come from elsewhere. Then all of them are stored.
    s.write("a.csv", "new\n");
    s.write("b.csv", &more);
    repo.diff(&[], &[], &opts, Vec::new()).unwrap();
    assert_eq!(state(&repo, "b.csv"), Some(FileState::Unchanged));
    let done = repo.commit("pulled").unwrap();
    assert!(done.new && done.stored_bytes > 0);
    // It builds on the last commit, as the version in the lock is not here.
    assert!(done.stored_bytes < 20_000, "{}", done.stored_bytes);
    repo.verify().unwrap();
    assert!(states(&repo).iter().all(|f| f.1 == "same" && f.2));
    let mut out = Vec::new();
    repo.write_revision_file("HEAD", "b.csv", &mut out).unwrap();
    assert_eq!(out, more.as_bytes());
}

#[test]
fn a_file_that_came_with_the_lock_is_not_dropped_by_accident() {
    let s = Sandbox::with(&[("a.csv", "1\n")]);
    let both = lock_of(&[("a.csv", "1\n"), ("c.csv", "c\n")]);
    s.switch(&both);
    let mut repo = s.open();
    s.write("a.csv", "2\n");
    let e = repo.commit("a").unwrap_err();
    assert_eq!((e.name, e.path.as_deref()), ("not-held", Some("c.csv")));
    assert_eq!(s.lock(), both);
    // It does not keep a checkout from its work, since nothing of it is here.
    repo.checkout_lock(&["a.csv".into()], true).unwrap();
    repo.checkout("HEAD", &[], false).unwrap();
    // The file is there: take it. Its content is stored with the next commit.
    s.write("c.csv", "c\n");
    let done = repo.checkout_lock(&["c.csv".into()], false).unwrap();
    assert!(done.files.is_empty());
    assert_eq!(repo.tracked(), ["a.csv", "c.csv"]);
    assert!(repo.commit("c").unwrap().new);
    // Or leave it out on purpose.
    drop(repo);
    s.switch(&lock_of(&[("a.csv", "1\n"), ("c.csv", "c\n"), ("z", "z")]));
    let mut repo = s.open();
    assert!(repo.commit("z").is_err());
    repo.commit_files("z", &["z".into()], nothing).unwrap();
    assert_eq!(
        s.lock(),
        at_tip(&repo, &[("a.csv", "1\n"), ("c.csv", "c\n")])
    );
    // A new clone of the Git repository has a lock and no commit yet.
    let s = Sandbox::new();
    Repo::init(&s.0).unwrap();
    s.switch(&both);
    s.write("a.csv", "1\n");
    s.write("c.csv", "c\n");
    let mut repo = s.open();
    // What is there by the name of the lock is taken, unless it is something else.
    s.write("a.csv", "3\n");
    assert_eq!(repo.commit("x").unwrap_err().name, "not-held");
    s.write("a.csv", "1\n");
    assert!(repo.commit("x").unwrap().new);
    assert_eq!(s.lock(), both);
    assert!(states(&repo).iter().all(|f| f.1 == "same" && f.2));
}
