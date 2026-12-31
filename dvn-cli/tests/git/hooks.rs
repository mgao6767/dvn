use super::*;

// Hooks.

#[test]
fn before_a_commit_one_line_says_what_is_wrong() {
    let w = World::new();
    let p = project(&w);
    let commit = |args: &[&str]| {
        let base = ["commit", "-q", "--allow-empty", "-m", "x"];
        p.git(&[&base[..], args].concat())
    };
    let quiet = |args: &[&str]| {
        let answer = commit(args);
        assert_eq!(answer.err, "", "nothing is wrong: {}", answer.all)
    };
    let warns = |args: &[&str]| {
        let answer = commit(args);
        assert!(answer.err.contains("dvn"), "{}", answer.all);
        assert_eq!(answer.err.lines().count(), 1, "{}", answer.all)
    };
    quiet(&[]);
    p.write("data/a.csv", A2);
    warns(&[]);
    // The data is committed, and the lock was taken out of the index of Git again.
    p.ok(&["commit", "-m", "second"]);
    p.git(&["restore", "--staged", "dvn.lock"]);
    warns(&[]);
    // Git takes it now, with an index of its own for this commit.
    quiet(&["-a"]);
    p.write("data/a.csv", A3);
    // A commit of dvn puts it there.
    p.ok(&["commit", "-m", "third"]);
    quiet(&[]);
    assert_eq!(p.git(&["log", "--format=%s"]).out.lines().count(), 6);
    p.settled();
}

#[test]
fn a_busy_repository_does_not_hold_git_up() {
    let w = World::new();
    let p = two_branches(&w);
    let (ready, started) = mpsc::channel();
    let (stop, stopped) = mpsc::channel::<()>();
    let dir = p.dir.clone();
    // It lets go in the end, so that a hook that waits for it fails this test and ends.
    let user = thread::spawn(move || {
        let repo = dvn_core::Repo::open(&dir, true).unwrap();
        ready.send(()).unwrap();
        let _ = stopped.recv_timeout(Duration::from_secs(40));
        drop(repo)
    });
    started.recv().unwrap();
    let start = Instant::now();
    let switched = p.git(&["switch", "-q", "side"]);
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    let committed = p.git(&commit);
    let took = start.elapsed();
    assert_eq!(p.data(), main_data());
    let _ = stop.send(());
    user.join().unwrap();
    assert!(
        took < Duration::from_secs(20),
        "{took:?}\n{}\n{}",
        switched.all,
        committed.all
    );
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.data(), side_data());
}

#[test]
fn git_works_without_dvn() {
    let w = World::new();
    let p = two_branches(&w);
    let alone = p.without_dvn();
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    for args in [
        &["switch", "-q", "side"][..],
        &commit,
        &["switch", "-q", "main"],
        &["merge", "-q", "--no-edit", "side"],
    ] {
        assert_eq!(alone.git(args).err, "", "{args:?}")
    }
    assert_eq!(p.data(), main_data());
}

#[test]
fn a_hook_never_makes_git_fail() {
    let w = World::new();
    let p = two_branches(&w);
    p.git(&["switch", "-q", "-c", "broken"]);
    p.write("dvn.lock", "not a lock\n");
    p.git(&["commit", "-q", "-a", "-m", "broken"]);
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.data(), main_data());
    p.git(&["merge", "-q", "broken"]);
    assert_eq!(p.data(), main_data());
    p.git(&["reset", "-q", "--hard", "HEAD~1"]);
    // Called by hand, with too little, too much and nonsense.
    let folder = p.dir.to_str().unwrap();
    for args in [
        &["git", "hook", "post-checkout", folder][..],
        &["git", "hook", "post-checkout", folder, "x", "y", "z", "1"],
        &["git", "hook", "post-merge", folder],
        &["git", "hook", "pre-commit", "no such folder"],
    ] {
        p.ok(args);
    }
    // The repository is damaged, and then gone.
    let head = p.read(".dvn/HEAD");
    p.write(".dvn/HEAD", "garbage");
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    p.git(&["switch", "-q", "side"]);
    p.git(&commit);
    p.write(".dvn/HEAD", &head);
    assert_eq!(p.data(), main_data());
    fs::remove_dir_all(p.dir.join(".dvn")).unwrap();
    p.git(&["switch", "-q", "main"]);
    p.git(&commit);
    p.git(&["merge", "-q", "--no-edit", "side"]);
    assert_eq!(p.data(), main_data());
}
// Names.

#[test]
fn names_of_every_kind_work() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    let names = [
        "#hash.csv",
        "!bang.csv",
        "[ab].csv",
        "-dash.csv",
        "two  words.csv",
        "it's & 50% $x.csv",
        "\u{e9}t\u{e9}.csv",
        "\u{6570}\u{636e}.csv",
        "sub folder/#deep.csv",
    ];
    for name in names {
        p.write(name, A1)
    }
    p.ok(&[&["add", "--"], &names[..]].concat());
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    for name in names {
        assert!(p.ignored(name), "{name}\n{}", p.read(".gitignore"))
    }
    for other in [
        "a.csv",
        "b.csv",
        "hash.csv",
        "sub folder/#hash.csv",
        "x/[ab].csv",
    ] {
        assert!(!p.ignored(other), "{other}\n{}", p.read(".gitignore"))
    }
    p.record("first");
    let tracked = p.git(&["ls-files"]).out;
    assert_eq!(tracked, ".gitattributes\n.gitignore\ndvn.lock\n");
    let mut sorted = names.map(String::from);
    sorted.sort();
    assert_eq!(p.lock().into_keys().collect::<Vec<_>>(), sorted);
    p.settled();
    p.git(&["switch", "-q", "-c", "side"]);
    for name in names {
        p.write(name, A2)
    }
    p.save("second");
    p.git(&["switch", "-q", "main"]);
    for name in names {
        assert_eq!(p.read(name), A1, "{name}")
    }
    p.settled();
    let shown = p.git(&["diff", "main", "side"]).out;
    for name in names {
        assert!(shown.contains(name), "{name}\n{shown}");
        let out = ["checkout", "git:side", "--output", "-", "--", name];
        assert_eq!(p.ok(&out).out, A2, "{name}");
    }
    p.ok(&["git", "on"]);
    assert_eq!(p.git(&["status", "--porcelain"]).out, "");
}
// Tags of dvn.

/// Three versions of one file, without Git.
pub(super) fn three_versions(w: &World) -> Folder {
    let p = w.folder("plain");
    p.ok(&["init"]);
    for (n, text) in [A1, A2, A3].into_iter().enumerate() {
        p.write("a.csv", text);
        p.ok(&["add", "a.csv"]);
        p.ok(&["commit", "-m", &format!("version {}", n + 1)]);
    }
    p
}
pub(super) fn tags(p: &Folder) -> Vec<Value> {
    let mut lines = p.json(&["tag"]);
    lines.pop();
    lines
}
// What Git does to folders that it ignores.

/// Whether Git would take the history into a commit or already ignores it.
fn history_is_out_of_git(p: &Folder) {
    p.git(&["add", "-A", "."]);
    let tracked = p.git(&["ls-files"]).out;
    assert!(!tracked.contains(".dvn"), "{tracked}");
    assert_eq!(
        p.git(&["status", "--porcelain"])
            .out
            .matches(".dvn")
            .count(),
        0
    );
}
fn history_is_whole(p: &Folder) {
    p.ok(&["checkout", "--force", "HEAD", "--", "data/a.csv"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.ok(&["verify"]);
}

#[test]
fn git_clean_and_stash_leave_the_history() {
    let w = World::new();
    let p = project(&w);
    assert_eq!(p.read(".dvn/.git"), "gitdir: ../.git/dvn\n");
    assert!(p.read(".git/info/exclude").contains("\n/.dvn/\n"));
    history_is_out_of_git(&p);
    // Git and the programs that ask it do not work in there.
    let inside = p.within(".dvn").run_git(&["status"]);
    assert_eq!(inside.code, Some(128), "{}", inside.all);
    assert!(inside.err.contains("extension"), "assumed: {}", inside.all);
    for clean in [
        &["clean", "-fdx"][..],
        &["clean", "-fdX"],
        &["stash", "--all"],
    ] {
        p.write("code.py", "print(2)\n");
        p.git(&[clean, &["-q"]].concat());
        // After the stash the data is back at once, since a commit holds it.
        match clean[0] {
            "stash" => assert_eq!(p.read("data/a.csv"), A1),
            _ => assert!(!p.exists("data"), "{clean:?}"),
        }
        history_is_whole(&p);
        history_is_out_of_git(&p);
    }
    // Whoever forces twice means it.
    p.git(&["clean", "-ffdxq"]);
    assert!(!p.exists(".dvn"));
}

#[test]
fn the_history_is_kept_from_git_as_soon_as_there_is_git() {
    let w = World::new();
    let p = w.folder("paper");
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    assert!(!p.exists(".dvn/.git"));
    let again = |p: &Folder| {
        p.git(&["init", "-q", "-b", "main"]);
        p.write(".gitignore", "/data/\n");
        // Git came after the last command of dvn, and nothing is in the way of either.
        history_is_out_of_git(p);
        p.ok(&["status"]);
        assert!(p.exists(".git/dvn/HEAD"));
        history_is_out_of_git(p);
        p.git(&["clean", "-fdxq"]);
        history_is_whole(p);
    };
    again(&p);
    // Another program left the empty folders out. One command of dvn puts them back.
    for folder in ["objects", "refs"] {
        fs::remove_dir(p.dir.join(".git/dvn").join(folder)).unwrap()
    }
    p.ok(&["log"]);
    p.git(&["clean", "-fdxq"]);
    history_is_whole(&p);
    // The lines of dvn git on come and go beside the one for the history.
    p.ok(&["git", "on"]);
    p.ok(&["git", "off"]);
    assert!(p.read(".git/info/exclude").contains("\n/.dvn/\n"));
    assert!(!p.read(".git/info/exclude").contains("a.csv"));
    // A new Git repository in the same place.
    fs::remove_dir_all(p.dir.join(".git")).unwrap();
    p.remove("dvn.lock");
    again(&p);
    // The project under another name, before dvn runs there.
    let moved = w.0.join("moved paper");
    fs::rename(&p.dir, &moved).unwrap();
    let p = w.folder("moved paper");
    p.git(&["clean", "-fdxq"]);
    history_is_whole(&p);
    // What is in the place of the file is left as it is.
    p.remove(".dvn/.git");
    fs::create_dir(p.dir.join(".dvn/.git")).unwrap();
    p.ok(&["status"]);
    assert!(p.dir.join(".dvn/.git").is_dir());
}

#[test]
fn local_exclusions_end_before_user_rules_appended_later() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    p.ok(&["git", "on"]);
    p.write("a.csv", A1);
    p.ok(&["add", "a.csv"]);
    let path = ".git/info/exclude";
    p.write(path, &format!("{}/private.env\n", p.read(path)));
    p.write("b.csv", B1);
    p.ok(&["add", "b.csv"]);
    p.ok(&["git", "off"]);
    let left = p.read(path);
    assert!(left.ends_with("/private.env\n"), "{left}");
    assert!(!left.contains("/a.csv") && !left.contains("/b.csv"));
    assert!(p.ignored("private.env"));
}

#[test]
fn upgrading_an_unterminated_exclude_block_does_not_claim_user_rules() {
    for extend in [false, true] {
        let w = World::new();
        let p = w.folder("paper");
        p.git(&["init", "-q", "-b", "main"]);
        p.ok(&["init"]);
        p.ok(&["git", "on"]);
        p.write("a.csv", A1);
        p.ok(&["add", "a.csv"]);
        let path = ".git/info/exclude";
        // Older writers left the data block open at the end of the file.
        let old = p.read(path);
        let (start, _) = old.split_once("/a.csv").unwrap();
        p.write(path, &format!("{start}/a.csv\n/private.env\n"));
        if extend {
            p.write("b.csv", B1);
            p.ok(&["add", "b.csv"]);
        }
        p.ok(&["git", "off"]);
        let left = p.read(path);
        assert!(left.contains("/private.env\n"), "{left}");
        assert!(!left.contains(".csv"), "{left}");
        assert!(p.ignored("private.env"));
    }
}

#[test]
fn later_git_exceptions_are_preserved_and_exposed_data_is_reported() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    p.ok(&["git", "on"]);
    p.write("a.csv", A1);
    p.ok(&["add", "a.csv"]);
    p.write(".gitignore", &format!("{}!b.csv\n", p.read(".gitignore")));
    p.write("b.csv", B1);
    let out = p.ok(&["add", "b.csv"]);
    assert!(!p.ignored("b.csv"));
    assert!(p.read(".gitignore").ends_with("!b.csv\n"));
    assert!(
        out.err.contains("b.csv") && out.err.contains("Git"),
        "{}",
        out.all
    );
    assert!(p.ok(&["git", "on"]).err.contains("b.csv"));
}

#[test]
fn the_history_is_kept_from_git_in_any_folder_of_it() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.write("code.py", "print(1)\n");
    p.record("code");
    // Two studies in one Git repository.
    for name in ["one [1]", "two"] {
        let study = p.within(name);
        fs::create_dir(&study.dir).unwrap();
        study.ok(&["init"]);
        study.write("data/a.csv", A1);
        study.ok(&["add", "data/a.csv"]);
        study.ok(&["commit", "-m", "first"]);
        assert_eq!(study.read(".dvn/.git"), "gitdir: ../../.git/dvn\n");
    }
    let exclude = p.read(".git/info/exclude");
    let lines = "\n# The history of dvn, which Git leaves alone\n/one \\[1]/.dvn/\n/two/.dvn/\n";
    assert!(exclude.ends_with(lines), "{exclude}");
    p.write(".gitignore", "data/\n");
    history_is_out_of_git(&p);
    p.git(&["clean", "-fdxq"]);
    for name in ["one [1]", "two"] {
        history_is_whole(&p.within(name))
    }
    // A working tree of its own has the mark among its own things in Git.
    p.record("ignore");
    p.git(&["worktree", "add", "-q", "-b", "side", "../tree"]);
    let t = w.folder("tree");
    t.run(&["init"]).done();
    let points = t.read(".dvn/.git");
    assert!(
        points.trim_end().ends_with("/.git/worktrees/tree/dvn"),
        "{points}"
    );
    t.write("data/a.csv", A1);
    t.ok(&["add", "data/a.csv"]);
    t.ok(&["commit", "-m", "first"]);
    history_is_out_of_git(&t);
    t.git(&["clean", "-fdxq"]);
    history_is_whole(&t);
}
