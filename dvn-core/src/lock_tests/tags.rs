use super::*;

#[test]
fn a_lock_that_git_replaces_meanwhile_is_kept() {
    let (s, one, two) = branches();
    let mut repo = s.open();
    s.write("b.csv", "3\n");
    let tip = repo.state.tip;
    s.switch(&one);
    let e = repo.commit("b").unwrap_err();
    assert_eq!((e.name, e.code), ("file-changed-during-read", 3));
    let e = repo.checkout_lock(&[], true).unwrap_err();
    assert_eq!(e.name, "file-changed-during-read");
    assert_eq!((repo.state.tip, s.lock()), (tip, one));
    assert!(!s.has(".dvn/transactions/active"));
    // It goes on once the lock is as it was.
    s.switch(&two);
    repo.commit("b").unwrap();
    // After the commit is made, only the lock is left as it is.
    let tree = head(&repo);
    let mut seen = repo.known().unwrap().seen;
    seen.followed = Some(Lock::parse(&two).unwrap().tree().unwrap());
    s.switch(&two);
    let e = repo
        .follow(&tree, repo.state.tip, seen, tree.clone())
        .unwrap_err();
    assert!(e.message.contains("is made, but dvn.lock"));
    assert_eq!(s.lock(), two);
    // The next commit writes it, although nothing else is new.
    drop(repo);
    let done = s.open().commit("again").unwrap();
    assert!(!done.new && done.lock_written);
    assert!(s.lock().contains(&hex(&tree["b.csv"])));
}

#[test]
#[cfg(windows)]
fn a_commit_stands_if_the_lock_cannot_be_written() {
    let (s, _, two) = branches();
    let path = s.0.join(Lock::NAME);
    let protect = |on| {
        let mut access = fs::metadata(&path).unwrap().permissions();
        access.set_readonly(on);
        fs::set_permissions(&path, access).unwrap()
    };
    protect(true);
    s.write("b.csv", "3\n");
    let mut repo = s.open();
    let e = repo.commit("b").unwrap_err();
    assert!(e.message.contains("is made, but dvn.lock"), "{}", e.message);
    assert_eq!(repo.log(None, &[]).unwrap().all, 2);
    assert_eq!(repo.before(&[repo.state.tip.unwrap()]).unwrap().len(), 3);
    assert_eq!(s.lock(), two);
    protect(false);
    let left = s
        .files()
        .into_keys()
        .filter(|name| name.starts_with(".dvn-"));
    assert_eq!(left.count(), 0);
    let done = repo.commit("b").unwrap();
    assert!(!done.new && done.lock_written);
}

#[test]
fn an_interrupted_checkout_of_the_lock_is_undone() {
    let (s, one, _) = branches();
    let repo = s.open();
    crate::checkout::tests::interrupt(&repo, "b.csv", "1\n");
    assert!(!s.has("b.csv"));
    drop(repo);
    // Git replaces the lock before dvn runs again.
    s.switch(&one);
    let mut repo = s.open();
    assert!(matches!(repo.recovery(), Recovery::Undone));
    assert_eq!(s.read("b.csv"), "1\n");
    hints_are_true(&repo);
    repo.checkout_lock(&[], false).unwrap();
    assert_eq!(s.read("a.csv"), "1\n");
}

#[test]
fn a_named_version_cannot_stage_files_never_stored_here() {
    let s = Sandbox::with(&[("a.csv", "one\n")]);
    let mut repo = s.open();
    let far = Lock::parse(&lock_of(&[("a.csv", "two\n")])).unwrap();
    repo.name_version("git:far", &far).unwrap();
    let before = repo.state_id;
    let path = paths_of(&["a.csv"]);
    let error = repo.unstage(Some("git:far"), &path).unwrap_err();
    assert_eq!(error.name, "not-held");
    s.write("a.csv", "two\n");
    let error = repo.checkout("git:far", &path, true).unwrap_err();
    assert_eq!(error.name, "not-held");
    assert_eq!(repo.state_id, before);
    repo.verify().unwrap();
}

#[test]
fn a_named_index_can_leave_out_a_file_that_is_still_staged() {
    let s = Sandbox::with(&[("a.csv", "one\n")]);
    let path = paths_of(&["a.csv"]);
    let mut repo = s.open();
    s.write("a.csv", "two\n");
    repo.add(&s.0, &path, crate::AddOptions::default(), |_| {
        ControlFlow::Continue(())
    })
    .unwrap();
    repo.name_version(crate::index::INDEX, &Lock::default())
        .unwrap();
    repo.restore_worktree(None, &path).unwrap();
    assert!(!s.has("a.csv"));
    // Without the name, the staged version is still available.
    drop(repo);
    let mut repo = s.open();
    repo.restore_worktree(None, &path).unwrap();
    assert_eq!(s.read("a.csv"), "two\n");
    repo.verify().unwrap();
}

#[test]
fn a_named_version_works_like_a_revision() {
    let (s, one, _) = branches();
    let mut repo = s.open();
    let far = lock_of(&[("a.csv", "far\n"), ("b.csv", "1\n"), ("far.csv", "f\n")]);
    let far = Lock::parse(&far).unwrap();
    repo.name_version("git:one", &Lock::parse(&one).unwrap())
        .unwrap();
    repo.name_version("git:far", &far).unwrap();
    let diff = |revs: &[&str], opts: &DiffOptions| {
        let mut out = Vec::new();
        let done = repo.diff(&paths_of(revs), &[], opts, &mut out).unwrap();
        (done, String::from_utf8(out).unwrap())
    };
    let plain = DiffOptions::default();
    assert_eq!(
        diff(&["git:one", "HEAD"], &plain),
        diff(&["HEAD~1", "HEAD"], &plain)
    );
    assert_eq!(diff(&["git:one"], &plain), diff(&["HEAD~1"], &plain));
    // What is not held is told, and the rest is compared.
    let (done, out) = diff(&["git:one", "git:far"], &plain);
    assert_eq!((done.different, done.compared), (3, 4));
    assert!(
        out.contains("modified  a.csv  not held here (2 -> 4 bytes)"),
        "{out}"
    );
    assert!(
        out.contains("added  far.csv  not held here (2 bytes)"),
        "{out}"
    );
    assert!(out.contains("removed  old.csv  2 bytes"), "{out}");
    let (_, out) = diff(&["git:far", "git:far"], &plain);
    assert_eq!(out, "identical: 3 files\n");
    let mut views = [plain.clone(), plain.clone(), plain.clone(), plain.clone()];
    views[1].stat = true;
    views[2].regions = true;
    views[3].bytes = true;
    for mut view in views {
        diff(&["git:far", "HEAD"], &view);
        diff(&["git:far"], &view);
        view.json = true;
        let (_, out) = diff(&["git:far", "HEAD"], &view);
        assert_eq!(out.matches("\"not_held\":\"old\"").count(), 2, "{out}");
    }
    let mut sides = Vec::new();
    repo.diff_items(&paths_of(&["HEAD", "git:far"]), &[], &plain, |item| {
        if let DiffItem::File(file) = item {
            sides.push((file.path, file.not_held, file.new_bytes))
        }
        ControlFlow::Continue(())
    })
    .unwrap();
    assert_eq!(
        sides,
        [
            ("a.csv".into(), Some("new"), 4),
            ("far.csv".into(), Some("new"), 2),
            ("new.csv".into(), None, 0)
        ]
    );
    // One file, and a checkout.
    let show = |rev, path| repo.show(rev, path, &ShowOptions::default(), Vec::new());
    show("git:one", "old.csv").unwrap();
    assert_eq!(show("git:far", "a.csv").unwrap_err().name, "not-held");
    assert_eq!(show("git:far", "none").unwrap_err().name, "unknown-path");
    assert_eq!(
        show("git:none", "a.csv").unwrap_err().name,
        "unknown-revision"
    );
    let between = |a, b| repo.diff_between(a, b, &plain, Vec::new());
    between(("git:one", "a.csv"), ("HEAD", "a.csv")).unwrap();
    assert!(between(("git:far", "a.csv"), ("HEAD", "a.csv")).is_err());
    let to = s.0.join("copy");
    assert_eq!(
        repo.export("git:far", "a.csv", &to).unwrap_err().name,
        "not-held"
    );
    assert_eq!(repo.export("git:one", "a.csv", &to).unwrap(), 2);
    let e = repo.tag("t", "git:one").unwrap_err();
    assert_eq!(e.name, "unknown-revision");
    let before = s.files();
    let e = repo.checkout("git:far", &[], true).unwrap_err();
    assert_eq!((e.name, e.path.as_deref()), ("not-held", Some("a.csv")));
    assert_eq!(s.files(), before);
    let done = repo.checkout("git:one", &[], false).unwrap();
    assert_eq!(done.from, "git:one");
    assert!(done.text().starts_with("restored from git:one: "));
    assert_eq!(s.read("a.csv"), "1\n");
    // The lock did not follow, so an ordinary checkout asks for force now.
    let e = repo.checkout("HEAD", &[], false).unwrap_err();
    assert_eq!(e.name, "pending-changes");
    repo.checkout_lock(&[], false).unwrap();
    assert_eq!(s.read("a.csv"), "2\n");
}

#[test]
fn a_folder_is_compared_without_a_repository() {
    let big = "x".repeat(700_000);
    let files = [
        ("a", "1"),
        ("b", "2"),
        ("big", &big[..]),
        ("c", "3"),
        ("d/e", "4"),
    ];
    let lock = Lock::parse(&lock_of(&files)).unwrap();
    let s = Sandbox::new();
    s.write("a", "1");
    s.write("b", "x");
    s.write("big", &big);
    s.write("d/e", "longer");
    s.write("other", "");
    let found = check_lock(&s.0, &lock, Limits::default()).unwrap();
    let found: Vec<_> = found
        .iter()
        .map(|f| (&f.path[..], f.state.name()))
        .collect();
    assert_eq!(
        found,
        [
            ("a", "same"),
            ("b", "different"),
            ("big", "same"),
            ("c", "missing"),
            ("d/e", "different")
        ]
    );
}

#[test]
fn tags_name_commits() {
    let s = Sandbox::with(&[("a.csv", "1\n")]);
    let mut repo = s.open();
    assert_eq!(repo.tags().unwrap(), []);
    let log = repo.log(None, &[]).unwrap().json();
    assert!(!log.contains("tags"));
    s.write("a.csv", "2\n");
    repo.commit("second").unwrap();
    let first = repo.tag("v1-sent", "HEAD~1").unwrap();
    assert_eq!((&first.name[..], &first.message[..]), ("v1-sent", "first"));
    repo.tag("tmp-1-2-3", "HEAD").unwrap();
    for (name, error) in [
        ("v1-sent", "tag-exists"),
        ("V1-Sent", "tag-exists"),
        ("", "usage"),
        ("head", "usage"),
        ("abcdef01", "usage"),
        ("a.lock", "usage"),
        ("a.", "usage"),
        ("-a", "usage"),
        ("a/b", "usage"),
        ("a~1", "usage"),
        ("com1", "usage"),
        ("ü", "usage"),
        (&"a".repeat(101)[..], "usage"),
    ] {
        assert_eq!(repo.tag(name, "HEAD").unwrap_err().name, error, "{name}");
    }
    repo.tag("abcdef0", "tmp-1-2-3~1").unwrap();
    for rev in ["v1-sent", "tmp-1-2-3~1", "abcdef0", "v1-sent~0"] {
        assert_eq!(hex(&repo.resolve(rev).unwrap()), first.commit);
    }
    for rev in ["v1-sent~1", "V1-sent", "v1-sent~x", "none", "v1-sent~"] {
        assert_eq!(repo.resolve(rev).unwrap_err().name, "unknown-revision");
    }
    repo.gc(false).unwrap();
    repo.verify().unwrap();
    let log = repo.log(None, &[]).unwrap();
    assert_eq!(log.commits[1].tags, ["abcdef0", "v1-sent"]);
    assert!(log.json().contains("\"tags\":[\"abcdef0\",\"v1-sent\"]"));
    assert!(log.text().contains("0 removed  tags: abcdef0, v1-sent\n"));
    assert_eq!(repo.tags().unwrap()[2], first.clone());
    assert_eq!(
        repo.checkout("v1-sent", &[], false).unwrap().from,
        first.commit
    );
    assert_eq!(s.read("a.csv"), "1\n");
    assert_eq!(repo.untag("v1-sent").unwrap(), first);
    assert_eq!(repo.untag("v1-sent").unwrap_err().name, "unknown-revision");
    // A damaged one says so, and can go.
    fs::write(s.0.join(".dvn/tags/abcdef0"), "x").unwrap();
    assert_eq!(repo.resolve("abcdef0").unwrap_err().name, "damaged-data");
    repo.untag("abcdef0").unwrap();
    assert_eq!(repo.tags().unwrap().len(), 1);
}
