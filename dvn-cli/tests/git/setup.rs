use super::*;

// The tests themselves.

#[test]
fn the_tests_use_their_own_git_and_the_built_dvn() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    let config = p.git(&["config", "--list", "--show-origin"]).out;
    // The Git that Apple ships reads a file of its own that nothing switches off. It names
    // the keychain and the first branch, and no test depends on either.
    let own = |line: &str| {
        line.starts_with("file:.git/config")
            || line.starts_with("file:/Library/Developer/")
                && line.contains("/usr/share/git-core/gitconfig\t")
    };
    assert!(config.lines().all(own), "{config}");
    p.set_hook("pre-commit", "#!/bin/sh\ndvn --version >&2\n");
    let version = format!("dvn {}", env!("CARGO_PKG_VERSION"));
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    assert_eq!(p.git(&commit).err.trim(), version);
    p.set_hook("pre-commit", "#!/bin/sh\ncommand -v dvn\nexit 0\n");
    assert_eq!(p.without_dvn().git(&commit).err, "");
    assert_eq!(p.git(&["log", "--format=%an %s"]).out, "Test x\nTest x\n");
}
// Without a lock.

#[test]
fn without_a_lock_nothing_is_different() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.write("data/a.csv", A2);
    let end = p.json(&["status"]).pop().unwrap();
    assert_eq!((&end["pending"], &end["clean"]), (&1.into(), &false.into()));
    p.ok(&["commit", "-a", "-m", "second"]);
    for name in ["dvn.lock", ".gitignore", ".gitattributes"] {
        assert!(!p.exists(name), "{name}")
    }
    p.git(&["commit", "-q", "--allow-empty", "-m", "x"]);
    p.git(&["switch", "-q", "-c", "side"]);
    p.ok(&["checkout", "HEAD~1", "--", "."]);
    assert_eq!(p.read("data/a.csv"), A1);
    // The latest commit is still what everything is compared with.
    assert_eq!(p.json(&["status"]).pop().unwrap()["pending"], 1);
    assert!(
        p.json(&["log"])
            .iter()
            .all(|line| line.get("tags").is_none())
    );
    p.run(&["checkout", "--lock"]).failed();
    assert_eq!(p.read("data/a.csv"), A1);
    assert!(!p.exists("dvn.lock"));
}

#[test]
fn a_git_commit_without_a_lock_leaves_the_data_alone() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.write("code.py", "print(1)\n");
    p.record("before dvn");
    p.git(&["branch", "old"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    p.record("with dvn");
    p.git(&["switch", "-q", "old"]);
    assert!(!p.exists("dvn.lock"));
    assert_eq!(p.read("data/a.csv"), A1);
    p.write("data/a.csv", PRECIOUS);
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.read("data/a.csv"), PRECIOUS);
}
// Turning it on and off.

#[test]
fn commit_all_warns_about_an_output_neither_program_tracks() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["git", "on"]);
    p.write("run.do", "save data/sample.dta, replace");
    p.write(".dvnignore", "private.dta\n");
    p.write(".gitignore", "scratch.dta\n");
    p.git(&["add", "run.do", ".dvnignore"]);
    p.write("private.dta", "private");
    p.write("scratch.dta", "temporary");
    p.write("data/sample.dta", A1);
    let first = p.ok(&["commit", "-am", "first"]);
    assert!(
        first.err.contains("warning[untracked-files]"),
        "{}",
        first.all
    );
    assert!(first.err.contains("data/sample.dta"), "{}", first.all);
    for name in [
        "run.do",
        "private.dta",
        "scratch.dta",
        ".gitignore",
        ".gitattributes",
        "dvn.lock",
    ] {
        assert!(!first.err.contains(name), "{}", first.all);
    }
    p.ok(&["add", "data/sample.dta"]);
    p.ok(&["commit", "-m", "first"]);
    let again = p.ok(&["commit", "-am", "same"]);
    assert!(again.err.is_empty(), "{}", again.all);
    let lock = p.read("dvn.lock");
    p.write("data/keys.dta", B1);
    let later = p.ok(&["commit", "-am", "keys", "--json"]);
    let warning: Value = serde_json::from_str(later.err.trim()).unwrap();
    assert_eq!(warning["warning"], "untracked-files");
    assert_eq!(warning["next"][0]["command"], "git status -s");
    assert!(later.err.contains("data/keys.dta"));
    assert!(!later.err.contains("sample.dta"));
    assert_eq!(later.lines()[0]["new"], false);
    assert_eq!(p.read("dvn.lock"), lock);
}

#[test]
fn on_writes_the_lock_and_all_that_git_needs() {
    let w = World::new();
    let p = w.folder("paper");
    let alone = p.ok(&["init"]).out;
    assert!(!alone.contains("Git"), "{alone}");
    fs::remove_dir_all(p.dir.join(".dvn")).unwrap();
    p.git(&["init", "-q", "-b", "main"]);
    let said = p.ok(&["init"]).out;
    assert!(said.contains("dvn git on"), "{said}");
    // Not in the order of the paths.
    p.write("data/b.csv", B1);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/b.csv"]);
    p.ok(&["add", "data/a.csv"]);
    let changes = p.json(&["diff", "--staged"]);
    let id = |path: &str| {
        let line = changes.iter().find(|line| line["path"] == path).unwrap();
        line["new_id"].as_str().unwrap().to_string()
    };
    let (a, b) = (id("data/a.csv"), id("data/b.csv"));
    p.ok(&["commit", "-m", "first"]);
    let said = p.ok(&["git", "on"]);
    let said = said.out + &said.err;
    for word in ["names", "sizes", "IDs"] {
        assert!(said.contains(word), "assumed: what becomes visible: {said}")
    }
    let (la, lb) = (A1.len(), B1.len());
    let log = p.json(&["log"]);
    let commit = log[0]["id"].as_str().unwrap();
    let lock = format!(
        "version = 1\n# dvn commit {commit}\n\n[\"data/a.csv\"]\nid = \"{a}\"\nbytes = {la}\n\n[\"data/b.csv\"]\nid = \"{b}\"\nbytes = {lb}\n"
    );
    assert_eq!(p.read("dvn.lock"), lock);
    let ignore = p.read(".gitignore");
    assert!(
        ignore.starts_with("# Data files, tracked by dvn"),
        "{ignore}"
    );
    assert!(p.ignored("data/a.csv") && p.ignored("data/b.csv"));
    // The patterns are for these files, and not for others with their names.
    assert!(!p.ignored("a.csv") && !p.ignored("other/data/a.csv"));
    assert!(!p.ignored("dvn.lock"));
    let attributes = p.read(".gitattributes");
    let line = "dvn.lock text eol=lf diff=dvn merge=dvn";
    assert!(attributes.lines().any(|l| l == line), "{attributes}");
    let command = p.git(&["config", "--local", "--get", "diff.dvn.command"]);
    assert!(command.out.contains("git diff-driver"), "{}", command.out);
    for name in [
        "post-checkout",
        "post-merge",
        "post-rewrite",
        "post-index-change",
        "pre-commit",
    ] {
        let hook = fs::read_to_string(p.hook(name)).unwrap();
        assert!(hook.starts_with("#!/bin/sh\n"), "{hook}");
        assert!(hook.contains(&format!("git hook {name}")), "{hook}");
        assert!(hook.trim_end().ends_with("exit 0"), "{hook}");
    }
    p.record("first");
    let tracked = p.git(&["ls-files"]).out;
    assert_eq!(tracked, ".gitattributes\n.gitignore\ndvn.lock\n");
    p.settled();
}

#[test]
fn on_twice_changes_nothing() {
    let w = World::new();
    let p = project(&w);
    let look = || {
        let hooks = p.hook("x").parent().unwrap().to_path_buf();
        let mut found = Vec::new();
        for file in fs::read_dir(hooks).unwrap() {
            let path = file.unwrap().path();
            let text = fs::read(&path).unwrap();
            found.push((path, text))
        }
        found.sort();
        let names = ["dvn.lock", ".gitignore", ".gitattributes", ".git/config"];
        (found, names.map(|name| p.read(name)))
    };
    let before = look();
    p.ok(&["git", "on"]);
    assert!(before == look(), "a second time changes files");
    p.settled();
}

#[test]
fn on_works_in_a_folder_of_the_git_repository() {
    let w = World::new();
    let top = w.folder("paper");
    top.git(&["init", "-q", "-b", "main"]);
    let p = w.folder("paper/my study");
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    top.record("first");
    assert!(p.exists("dvn.lock") && !top.exists("dvn.lock"));
    assert!(p.ignored("data/a.csv"));
    let tracked = top.git(&["ls-files"]).out;
    assert!(!tracked.contains("a.csv"), "{tracked}");
    top.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.ok(&["commit", "-m", "second"]);
    let shown = top.git(&["diff", "--cached"]).out;
    assert!(
        shown.contains("data/a.csv") && shown.contains("4.0->9.25"),
        "{shown}"
    );
    let shown = p.within("data").git(&["diff", "--cached"]).out;
    assert!(shown.contains("4.0->9.25"), "{shown}");
    let quiet = top.git(&["commit", "-q", "-a", "-m", "second"]);
    assert_eq!(quiet.err, "", "nothing is wrong: {}", quiet.all);
    // From the top, from the folder and from one below it.
    top.git(&["switch", "-q", "main"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.within("data").git(&["switch", "-q", "side"]);
    assert_eq!(p.read("data/a.csv"), A2);
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    assert_eq!(
        p.ok(&["checkout", "git:side", "--output", "-", "--", "data/a.csv"])
            .out,
        A2
    );
    let below = p.within("data");
    let shown = below.ok(&["show", "git:side:a.csv"]).out;
    assert!(shown.contains("9.25"), "{shown}");
}

#[test]
fn on_leaves_a_hook_of_someone_else_and_says_what_to_add() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    let own = "#!/bin/sh\necho mine >&2\n";
    p.set_hook("post-checkout", own);
    let said = p.ok(&["git", "on"]);
    p.by_hand();
    assert_eq!(fs::read_to_string(p.hook("post-checkout")).unwrap(), own);
    assert!(p.hook("post-merge").exists() && p.hook("pre-commit").exists());
    let said = format!("{}{}", said.out, said.err);
    let line = said.lines().find(|l| l.contains("git hook post-checkout"));
    let line = line
        .unwrap_or_else(|| panic!("no line to add: {said}"))
        .trim();
    p.record("first");
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("second");
    let switched = p.git(&["switch", "-q", "main"]);
    assert!(switched.err.contains("mine"), "{}", switched.all);
    assert_eq!(p.read("data/a.csv"), A2, "nothing of dvn ran");
    // The line does what it is for.
    p.set_hook("post-checkout", &format!("{own}{line}\n"));
    p.git(&["switch", "-q", "side"]);
    let switched = p.git(&["switch", "-q", "main"]);
    assert!(switched.err.contains("mine"), "{}", switched.all);
    assert_eq!(
        p.read("data/a.csv"),
        A1,
        "assumed: the line can be added as it is printed: {line}"
    );
    p.ok(&["git", "off"]);
    let kept = fs::read_to_string(p.hook("post-checkout")).unwrap();
    assert!(kept.starts_with(own), "{kept}");
}

#[test]
fn on_adds_to_files_without_a_last_line_break() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.write(".gitignore", "*.log");
    p.write(".gitattributes", "*.py text");
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    assert!(p.read(".gitignore").starts_with("*.log\n"));
    assert!(p.read(".gitattributes").starts_with("*.py text\n"));
    assert!(p.ignored("x.log") && p.ignored("data/a.csv"));
    let seen = p.git(&["check-attr", "text", "diff", "--", "x.py", "dvn.lock"]);
    for line in [
        "x.py: text: set",
        "dvn.lock: text: set",
        "dvn.lock: diff: dvn",
    ] {
        assert!(seen.out.lines().any(|l| l == line), "{}", seen.all)
    }
    p.ok(&["git", "off"]);
    assert_eq!(p.read(".gitattributes").trim_end(), "*.py text");
}

#[test]
fn on_names_data_that_git_tracks() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.write("data/a.csv", A1);
    p.write("data/b.csv", B1);
    p.git(&["add", "data/a.csv"]);
    p.git(&["commit", "-q", "-m", "data in Git"]);
    p.ok(&["init"]);
    p.ok(&["add", "data/a.csv", "data/b.csv"]);
    p.ok(&["commit", "-m", "first"]);
    let said = p.ok(&["git", "on"]);
    let said = said.out + &said.err;
    let line = said.lines().find(|line| line.contains("git rm --cached"));
    let line = line.unwrap_or_else(|| panic!("no next step: {said}"));
    assert!(
        line.contains("data/a.csv") && !line.contains("data/b.csv"),
        "assumed: file and command are in one line: {said}"
    );
    // Only the user takes it out of Git.
    assert_eq!(p.git(&["ls-files", "data"]).out, "data/a.csv\n");
    assert_eq!(p.git(&["diff", "--cached", "--name-only"]).out, "");
}

#[test]
fn on_needs_git_and_a_repository_of_each() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    let q = w.folder("no git");
    q.ok(&["init"]);
    q.write("a.csv", A1);
    q.ok(&["add", "a.csv"]);
    q.ok(&["commit", "-m", "first"]);
    q.run(&["git", "on"]).failed();
    q.git(&["init", "-q", "-b", "main"]);
    q.without_git().refused(&["git", "on"], "git-not-found");
    for name in ["dvn.lock", ".gitignore", ".gitattributes"] {
        assert!(!p.exists(name) && !q.exists(name), "{name}")
    }
    q.ok(&["git", "on"]);
    // With neither, nothing is started.
    let n = w.folder("nothing");
    n.run(&["git", "on"]).failed();
    assert!(!n.exists(".dvn"));
}

#[test]
fn on_starts_what_is_missing_where_git_is_used_already() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.write("code.do", "use data\n");
    p.git(&["add", "code.do"]);
    p.git(&["commit", "-q", "-m", "code"]);
    // One command, and no dvn init before it.
    let on = p.ok(&["git", "on"]);
    assert!(on.out.contains("a repository of dvn in"), "{}", on.all);
    assert!(p.exists(".dvn") && p.exists("dvn.lock"));
    p.write("data/a.csv", A1);
    p.write("data/c.csv", A2);
    p.ok(&["add", "data"]);
    p.ok(&["commit", "-m", "first"]);
    p.git(&["add", "-A"]);
    p.git(&["commit", "-q", "-m", "data"]);
    assert_eq!(p.states()["data/a.csv"], "same");
    let again = p.json(&["git", "on"]);
    let end = again.last().unwrap();
    assert_eq!(end["changed"], false, "{end}");
    assert!(end.get("initialised").is_none(), "{end}");

    // A co-author clones, puts the data in its place, and runs the same one command.
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    assert!(!c.exists(".dvn") && c.exists("dvn.lock"));
    c.write("data/a.csv", A1);
    c.write("data/b.csv", A1);
    let on = c.within("data").json(&["git", "on"]);
    let end = on.last().unwrap();
    assert!(
        end["initialised"].as_str().unwrap().ends_with("clone"),
        "{end}"
    );
    assert_eq!(end["taken"], serde_json::json!(["data/a.csv"]), "{end}");
    assert!(c.exists(".dvn") && !c.exists("data/.dvn"));
    assert_eq!(c.states()["data/a.csv"], "same");
    assert!(c.held("data/a.csv"));
    assert_eq!(c.commits(), 1);
    // The lock is as it came, and nothing is left to do for Git.
    assert_eq!(c.lock(), p.lock());
    let left = c.git(&["status", "--porcelain"]).out;
    assert!(!left.contains("dvn.lock"), "{left}");
    assert!(!c.held("data/c.csv") && !c.exists("data/c.csv"));
    // From here on the clone is as any other: Git takes the data along.
    p.write("data/a.csv", A2);
    p.save("second");
    c.git(&["pull", "-q"]);
    assert!(!c.held("data/a.csv"));
    assert_eq!(c.read("data/a.csv"), A1);
}

#[test]
fn on_takes_no_file_that_is_not_what_the_lock_names() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["git", "on"]);
    p.write("data/a.csv", A1);
    p.write("data/b.csv", A1);
    p.ok(&["add", "data"]);
    p.save("first");
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    c.write("data/a.csv", A2);
    let on = c.ok(&["git", "on"]);
    assert!(on.out.contains("dvn status --lock"), "{}", on.all);
    assert!(!on.out.contains("taken into the history"), "{}", on.all);
    assert_eq!(c.commits(), 0);
    assert_eq!(c.read("data/a.csv"), A2);
    assert!(!c.exists("data/b.csv"));
    assert_eq!(c.lock(), p.lock());
}

#[test]
fn on_uses_the_folder_for_hooks_that_git_names() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.git(&["config", "core.hooksPath", "my hooks"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    assert!(p.exists("my hooks/post-checkout"));
    assert!(!p.exists(".git/hooks/post-checkout"));
    p.record("first");
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("second");
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.read("data/a.csv"), A1);
}

#[test]
fn commit_does_not_stage_user_rules_or_extra_blank_lines() {
    for edit in ["/a.csv\n", "\n\n"] {
        let w = World::new();
        let p = w.folder("paper");
        p.git(&["init", "-q", "-b", "main"]);
        p.write(".gitignore", "*.log\n");
        p.git(&["add", ".gitignore"]);
        p.ok(&["init"]);
        p.ok(&["git", "on"]);
        p.write(".gitignore", &format!("*.log\n{edit}"));
        p.write("a.csv", A1);
        p.write("b.csv", B1);
        p.ok(&["add", "a.csv", "b.csv"]);
        let working = p.read(".gitignore");
        p.ok(&["commit", "-m", "first"]);
        assert_eq!(p.git(&["show", ":.gitignore"]).out, "*.log\n");
        assert_eq!(p.read(".gitignore"), working);
        assert!(p.git(&["show", ":dvn.lock"]).out.contains("a.csv"));
    }
}

#[test]
fn only_git_converted_line_endings_can_be_staged_with_new_rules() {
    for convert in ["false", "true"] {
        let w = World::new();
        let p = w.folder("paper");
        p.git(&["init", "-q", "-b", "main"]);
        p.git(&["config", "core.autocrlf", convert]);
        p.write(".gitignore", "*.log\n");
        p.git(&["add", ".gitignore"]);
        p.ok(&["init"]);
        p.ok(&["git", "on"]);
        p.write(".gitignore", "*.log\r\n");
        p.write("a.csv", A1);
        p.ok(&["add", "a.csv"]);
        let working = p.read(".gitignore");
        p.ok(&["commit", "-m", "first"]);
        assert_eq!(p.read(".gitignore"), working);
        let index = p.git(&["show", ":.gitignore"]).out;
        if convert == "true" {
            assert_eq!(index, working.replace("\r\n", "\n"));
        } else {
            assert_eq!(index, "*.log\n");
        }
    }
}

#[test]
fn removing_data_rules_preserves_matching_user_exclusions() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    let path = ".git/info/exclude";
    p.write(path, "# user\r\n/a.csv\r\n");
    p.ok(&["init"]);
    p.ok(&["git", "on"]);
    p.write("a.csv", A1);
    p.write("b.csv", B1);
    p.write("c.csv", C);
    p.ok(&["add", "a.csv", "b.csv", "c.csv"]);
    // Git already ignored a. A user later adds their own rule for b.
    let before = p.read(path);
    assert!(before.contains("/b.csv\r\n/c.csv\r\n"));
    let before = format!("{before}# user again\r\n/b.csv");
    p.write(path, &before);
    p.ok(&["rm", "--cached", "--", "a.csv", "b.csv"]);
    let after = before.replace("/b.csv\r\n", "");
    assert_eq!(p.read(path), after);
    p.ok(&["git", "off"]);
    assert_eq!(p.read(path), after.replace("/c.csv\r\n", ""));
}

#[test]
fn off_takes_back_what_on_did_but_the_lock() {
    let w = World::new();
    let p = two_branches(&w);
    p.write(
        ".gitattributes",
        &format!("{}*.py text\n", p.read(".gitattributes")),
    );
    p.record("attributes");
    let kept = ["dvn.lock", ".gitignore"].map(|name| p.read(name));
    p.ok(&["git", "off"]);
    assert_eq!(kept, ["dvn.lock", ".gitignore"].map(|name| p.read(name)));
    assert_eq!(p.read(".gitattributes"), "*.py text\n");
    for name in [
        "post-checkout",
        "post-merge",
        "post-rewrite",
        "post-index-change",
        "pre-commit",
    ] {
        assert!(!p.hook(name).exists(), "{name}")
    }
    let config = p.run_git(&["config", "--local", "--get", "diff.dvn.command"]);
    assert_eq!(config.code, Some(1), "{}", config.all);
    p.ok(&["git", "off"]);
    p.record("off");
    // The data stays where it is, and the lock still works by hand.
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.data(), main_data());
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.data(), side_data());
    p.ok(&["git", "on"]);
    p.record("on again");
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.data(), main_data());
}

#[test]
fn a_repository_with_blocks_of_one_size_has_no_lock() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init", "--profile", "fixed"]);
    p.write("a.csv", A1);
    p.ok(&["add", "a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    assert_eq!(p.refused(&["git", "on"], "unsupported")["exit"], 5);
    for name in ["dvn.lock", ".gitignore", ".gitattributes"] {
        assert!(!p.exists(name), "{name}")
    }
    p.write("dvn.lock", "version = 1\n");
    p.refused(&["status"], "unsupported");
}

#[test]
fn staging_the_lock_preserves_a_staged_deletion_of_gitignore() {
    let w = World::new();
    let p = project(&w);
    p.git(&["rm", "-q", ".gitignore"]);
    p.write("data/c.csv", C);
    p.ok(&["add", "data/c.csv"]);
    let working = p.read(".gitignore");
    assert!(working.contains("/data/c.csv"));
    p.ok(&["commit", "-m", "add c"]);
    assert_eq!(p.read(".gitignore"), working);
    assert_eq!(p.git(&["ls-files", ".gitignore"]).out, "");
    assert!(p.git(&["show", ":dvn.lock"]).out.contains("data/c.csv"));
}

#[test]
fn staging_the_lock_leaves_an_unstaged_mode_change_alone() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.write(".gitignore", "*.log\n");
    // Give the index an executable file and leave its working copy
    // non-executable, even on systems where chmod is unavailable.
    p.git(&["add", "--chmod=+x", ".gitignore"]);
    p.git(&["commit", "-qm", "rules"]);
    p.git(&["config", "core.filemode", "true"]);
    let before = p.git(&["ls-files", "-s", ".gitignore"]).out;
    assert!(before.starts_with("100755 "));
    p.ok(&["init"]);
    p.ok(&["git", "on"]);
    p.write("a.csv", A1);
    p.ok(&["add", "a.csv"]);
    assert!(p.read(".gitignore").contains("/a.csv"));
    p.ok(&["commit", "-m", "first"]);
    assert_eq!(p.git(&["ls-files", "-s", ".gitignore"]).out, before);
    assert!(p.git(&["show", ":dvn.lock"]).out.contains("a.csv"));
}

#[cfg(unix)]
#[test]
fn staging_the_first_lock_respects_the_mode_of_a_new_gitignore() {
    use std::os::unix::fs::PermissionsExt;

    for filemode in ["true", "false"] {
        let w = World::new();
        let p = w.folder("paper");
        p.git(&["init", "-q", "-b", "main"]);
        p.git(&["config", "core.filemode", filemode]);
        p.ok(&["git", "on"]);
        p.write("a.csv", A1);
        p.ok(&["add", "a.csv"]);
        let path = p.dir.join(".gitignore");
        let rules = p.read(".gitignore");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o744)).unwrap();
        p.ok(&["commit", "-m", "first"]);
        assert_eq!(p.read(".gitignore"), rules);
        assert_ne!(fs::metadata(&path).unwrap().permissions().mode() & 0o100, 0);
        assert!(p.git(&["show", ":dvn.lock"]).out.contains("a.csv"));
        let entry = p.git(&["ls-files", "-s", ".gitignore"]).out;
        if filemode == "true" {
            assert!(entry.is_empty(), "{entry}");
        } else {
            assert!(entry.starts_with("100644 "), "{entry}");
        }
    }
}
