use super::*;

// Revisions of Git.

#[test]
fn a_revision_of_git_stands_wherever_one_of_dvn_does() {
    let w = World::new();
    let p = two_branches(&w);
    p.git(&["tag", "-a", "v1-submitted", "-m", "submitted", "main"]);
    p.git(&["branch", "with/slash", "side"]);
    let id = p.git(&["rev-parse", "side"]).out;
    let id = id.trim();
    let changes = |args: &[&str]| -> Vec<(String, String)> {
        let lines = p.json(&[&["diff"], args].concat());
        let files = lines.iter().filter(|line| line["type"] == "file");
        let text = |line: &Value, field: &str| line[field].as_str().unwrap().to_string();
        files
            .map(|l| (text(l, "path"), text(l, "change")))
            .collect()
    };
    let all = [
        ("a", "modified"),
        ("b", "modified"),
        ("c", "added"),
        ("d", "removed"),
    ]
    .map(|(name, change)| (format!("data/{name}.csv"), change.to_string()));
    let there = [
        "git:side".to_string(),
        "git:with/slash".into(),
        format!("git:{id}"),
        format!("git:{}", &id[..10]),
    ];
    for side in &there {
        assert_eq!(changes(&["git:v1-submitted", side]), all, "{side}");
    }
    assert_eq!(changes(&["git:main", "git:side~1"]), []);
    // With a revision of dvn, and with the files on the disk.
    assert_eq!(changes(&["git:main", "HEAD"]), []);
    assert_eq!(changes(&["HEAD", "side"]), all);
    assert_eq!(changes(&["git:main"]), []);
    assert_eq!(changes(&["git:side"]).len(), 4);
    assert_eq!(
        changes(&["git:main", "git:side", "--", "data/a.csv"]),
        all[..1]
    );
    let one = changes(&["git:main:data/a.csv", "git:side:data/a.csv"]);
    assert_eq!(one.len(), 1);
    assert_eq!(
        changes(&["git:side:data/a.csv", "HEAD:data/a.csv"]).len(),
        1
    );
    let shown = p.ok(&["show", "git:side:data/a.csv"]).out;
    assert!(shown.contains("9.25"), "{shown}");
    let out = ["checkout", "git:side", "--output", "-", "--", "data/a.csv"];
    assert_eq!(p.ok(&out).out, A2);
    let missing = p.run(&["show", "git:side:data/d.csv"]).failed();
    assert!(missing.err.contains("data/d.csv"), "{}", missing.all);
    // Git does not learn of it, and the variables of a hook do not lead it astray.
    let other = w.folder("other");
    other.git(&["init", "-q", "-b", "main"]);
    let mut lost = p.clone();
    for (name, value) in [
        ("GIT_DIR", ".git"),
        ("GIT_WORK_TREE", "."),
        ("GIT_INDEX_FILE", "nothing"),
        ("GIT_PREFIX", "data/"),
    ] {
        lost = lost.with(name, other.dir.join(value))
    }
    assert_eq!(lost.ok(&out).out, A2);
    let lock = p.read("dvn.lock");
    p.ok(&["checkout", "git:side"]);
    assert_eq!(p.data(), side_data());
    assert_eq!(
        p.read("dvn.lock"),
        lock,
        "assumed: only commit writes the lock"
    );
    // The lock is still that of main, so the files of side count as changes.
    p.refused(&["checkout", "git:v1-submitted"], "pending-changes");
    assert_eq!(p.data(), side_data());
    p.ok(&["checkout", "--force", "git:v1-submitted"]);
    assert_eq!(p.data(), main_data());
    p.settled();
}

#[test]
fn a_checkout_of_a_git_revision_loses_nothing() {
    let w = World::new();
    let p = two_branches(&w);
    p.write("data/a.csv", PRECIOUS);
    let before = p.data();
    p.refused(&["checkout", "git:side"], "pending-changes");
    assert_eq!(p.data(), before);
    p.write("data/a.csv", A1);
    p.write("data/c.csv", PRECIOUS);
    p.refused(&["checkout", "git:side"], "destination-exists");
    assert_eq!(p.read("data/c.csv"), PRECIOUS);
}

#[test]
fn bad_revisions_of_git_are_refused() {
    let w = World::new();
    let p = project(&w);
    assert_eq!(
        p.refused(&["diff", "git:nope"], "unknown-revision")["exit"],
        2
    );
    p.refused(&["checkout", "git:nope"], "unknown-revision");
    p.refused(&["show", "git:nope:data/a.csv"], "unknown-revision");
    p.refused(&["show", "git:HEAD~9:data/a.csv"], "unknown-revision");
    // A commit without a lock. This is the empty tree, which every repository knows.
    let empty = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    p.git(&["hash-object", "-w", "-t", "tree", "--stdin"]);
    let id = p.git(&["commit-tree", empty, "-m", "empty"]).out;
    p.run(&["diff", &format!("git:{}", id.trim())]).failed();
    for bad in [
        "git:",
        "git:-p",
        "git:--output=stolen",
        "git:--ext-diff",
        "git: --output=stolen",
    ] {
        p.run(&["diff", bad]).failed();
        p.run(&["checkout", bad]).failed();
        p.run(&["show", &format!("{bad}:data/a.csv")]).failed();
    }
    let stolen = fs::read_dir(&p.dir).unwrap();
    let stolen = stolen.map(|e| e.unwrap().file_name().into_string().unwrap());
    assert!(!stolen.into_iter().any(|name| name.contains("stolen")));
    let alone = p.without_git();
    alone.refused(&["diff", "git:main"], "git-not-found");
    alone.ok(&["status"]);
    p.settled();
}
// Git's own diff.

/// Colours add nothing but their codes, and Git decides about them in its own output.
#[test]
fn colours_change_no_word() {
    let bare = |text: &str| {
        let mut parts = text.split("\x1b[");
        let first = parts.next().unwrap().to_string();
        parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
    };
    let w = World::new();
    let p = two_branches(&w);
    let painted = p.with("CLICOLOR_FORCE", "1");
    let same = |args: &[&str]| {
        let (plain, painted) = (p.run(args), painted.run(args));
        assert!(!plain.all.contains('\x1b'), "{}", plain.all);
        assert!(painted.all.contains('\x1b'), "{}", painted.all);
        assert_eq!(bare(&painted.out), plain.out);
        assert_eq!(bare(&painted.err), plain.err);
        assert_eq!(painted.code, plain.code);
    };
    same(&["git", "on"]);
    same(&["tag"]);
    p.ok(&["tag", "sent"]);
    same(&["tag"]);
    same(&["tag", "sent", "HEAD~1"]);
    same(&["status", "--lock"]);
    p.write("data/a.csv", PRECIOUS);
    p.remove("data/b.csv");
    same(&["status", "--lock"]);
    same(&["status", "--lock", "--limit", "1"]);
    same(&["checkout", "--lock"]);
    same(&["add", "data"]);
    p.write("old.lock", &p.git(&["show", "main:dvn.lock"]).out);
    p.write("new.lock", &p.git(&["show", "side:dvn.lock"]).out);
    same(&["diff", "--lock", "old.lock", "new.lock"]);
    same(&["diff", "--lock", "old.lock", "old.lock"]);
    // A clone without a repository of dvn.
    let clone = w.folder("clone");
    for name in ["old.lock", "new.lock"] {
        clone.write(name, &p.read(name))
    }
    let args = ["diff", "--lock", "old.lock", "new.lock"];
    let plain = clone.ok(&args).out;
    let coloured = clone.with("CLICOLOR_FORCE", "1").ok(&args).out;
    assert!(coloured.contains("\x1b[32m") && plain.contains("not held here"));
    assert_eq!(bare(&coloured), plain);
    // Git says whether a diff is coloured.
    let shown = ["diff", "main", "side", "--", "dvn.lock"];
    assert!(!painted.git(&shown).out.contains('\x1b'));
    let always = [&["-c", "color.diff=always"], &shown[..]].concat();
    assert_eq!(bare(&p.git(&always).out), p.git(&shown).out);
    assert!(p.git(&always).out.contains('\x1b'));
    assert_eq!(p.with("NO_COLOR", "1").git(&always).out, p.git(&shown).out);
    assert!(painted.ok(&["git", "off"]).out.starts_with("\x1b[1moff:"));
    same(&["git", "off"]);
    let on = painted.ok(&["git", "on"]).out;
    assert!(on.starts_with("\x1b[1m\x1b[32mon:\x1b[0m "), "{on}");
    assert!(on.contains("\x1b[32mwritten\x1b[0m  "), "{on}");
}

#[test]
fn git_diff_shows_rows() {
    let w = World::new();
    let p = two_branches(&w);
    let answer = p.git(&["diff", "main", "side", "--", "dvn.lock"]);
    let line = |name: &str| {
        let mut lines = answer.out.lines();
        let found = lines.find(|line| line.contains(&format!("data/{name}.csv")));
        found.unwrap_or_else(|| panic!("{name}: {}", answer.all))
    };
    assert!(line("a").contains("modified"));
    assert!(line("c").contains("added"));
    assert!(line("d").contains("removed"));
    assert!(answer.out.contains("4.0->9.25"), "{}", answer.all);
    let id = &p.lock()["data/a.csv"];
    assert!(!answer.out.contains(id), "no IDs: {}", answer.all);
    // As it is, without dvn.
    let plain = p.git(&["diff", "--no-ext-diff", "main", "side", "--", "dvn.lock"]);
    assert!(plain.out.contains(id), "{}", plain.all);
    // Every commit, from the first, which has nothing before it.
    let log = p.git(&[
        "log",
        "-p",
        "--ext-diff",
        "--format=@@@ %s",
        "side",
        "--",
        "dvn.lock",
    ]);
    let commits: Vec<_> = log.out.split("@@@ ").skip(1).collect();
    assert_eq!(commits.len(), 3, "{}", log.all);
    assert!(commits[0].contains("4.0->9.25"), "{}", log.all);
    assert!(commits[2].contains("data/a.csv"), "{}", log.all);
    p.git(&["show", "--ext-diff", "side"]);
    // What is on the disk, what is staged, and a lock that is gone.
    p.write("data/b.csv", B2);
    p.ok(&["commit", "-m", "b"]);
    p.git(&["restore", "--staged", "dvn.lock"]);
    let shown = p.git(&["diff"]).out;
    assert!(
        shown.contains("3000") && !shown.contains("data/a.csv"),
        "{shown}"
    );
    p.git(&["add", "dvn.lock"]);
    assert_eq!(p.git(&["diff"]).out, "");
    assert!(p.git(&["diff", "--cached"]).out.contains("3000"));
    p.git(&["rm", "-q", "-f", "--cached", "dvn.lock"]);
    let shown = p.git(&["diff", "--cached"]).out;
    assert!(shown.contains("data/a.csv"), "{shown}");
}

#[test]
fn git_diff_goes_on_after_data_that_is_not_held() {
    let w = World::new();
    let p = two_branches(&w);
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    c.ok(&["init"]);
    c.ok(&["git", "on"]);
    // This clone has no data at all.
    for args in [
        &["diff", "HEAD", "origin/side", "--", "dvn.lock"][..],
        &["log", "-p", "--ext-diff", "origin/side", "--", "dvn.lock"],
    ] {
        let shown = c.git(args);
        for name in ["data/a.csv", "data/c.csv", "data/d.csv", "not held here"] {
            assert!(shown.out.contains(name), "{name}: {}", shown.all)
        }
    }
    assert_eq!(
        c.read("dvn.lock"),
        p.read("dvn.lock"),
        "on keeps a lock that is there"
    );
}

#[test]
fn the_diff_driver_takes_what_git_gives() {
    let w = World::new();
    let p = two_branches(&w);
    // Git calls it with a single name if a merge left a conflict there.
    p.ok(&["git", "diff-driver", "dvn.lock"]);
    // With 9 words if the lock moved to another folder.
    p.write(
        ".gitattributes",
        "dvn.lock text eol=lf diff=dvn\nmoved/dvn.lock diff=dvn\n",
    );
    p.git(&["add", ".gitattributes"]);
    fs::create_dir(p.dir.join("moved")).unwrap();
    p.git(&["mv", "dvn.lock", "moved/dvn.lock"]);
    p.git(&["diff", "--cached", "-M"]);
}

#[test]
fn two_locks_are_compared() {
    let w = World::new();
    let p = two_branches(&w);
    p.write("old.lock", &p.git(&["show", "main:dvn.lock"]).out);
    p.write("new.lock", &p.git(&["show", "side:dvn.lock"]).out);
    let shown = p.ok(&["diff", "--lock", "old.lock", "new.lock"]).out;
    assert!(shown.contains("4.0->9.25"), "{shown}");
    let count = |old: &str, new: &str| {
        let lines = p.json(&["diff", "--lock", old, new]);
        lines.iter().filter(|line| line["type"] == "file").count()
    };
    assert_eq!(count("old.lock", "new.lock"), 4);
    assert_eq!(count("old.lock", "old.lock"), 0);
    let mut none = vec!["/dev/null"];
    if cfg!(windows) {
        none.push("nul")
    }
    for none in none {
        assert_eq!(count(none, "new.lock"), 4);
        assert_eq!(count("old.lock", none), 4);
    }
    p.write("bad.lock", "version = 7\n");
    p.refused(&["diff", "--lock", "old.lock", "bad.lock"], "bad-lock");
    p.run(&["diff", "--lock", "old.lock", "no such file"])
        .failed();
}
