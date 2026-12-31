use super::*;

#[test]
fn equal_data_has_one_id_wherever_it_is() {
    let w = World::new();
    let (p, q) = (w.folder("paper"), w.folder("elsewhere"));
    // Two histories by two people, with the same files at the end.
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["git", "on"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data"]);
    p.save("first");
    p.write("data/a.csv", A2);
    p.save("second");
    let q = q.with("DVN_AUTHOR", "Somebody Else");
    q.ok(&["init"]);
    q.write("data/a.csv", A2);
    q.ok(&["add", "data"]);
    q.ok(&["commit", "-m", "all at once"]);
    let (ours, theirs) = (p.json(&["log"]), q.json(&["log"]));
    let data = ours[0]["data"].as_str().unwrap().to_string();
    assert_eq!(data.len(), 64);
    assert_eq!(theirs[0]["data"], data.as_str());
    assert_ne!(ours[0]["id"], theirs[0]["id"]);
    assert_ne!(ours[1]["data"], data.as_str());
    let short = &data[..12];
    assert!(p.ok(&["log"]).out.contains(&format!("data: {short}")));
    // The lock says it too, with or without a repository.
    let end = p.json(&["status", "--lock"]).pop().unwrap();
    assert_eq!(end["data"], data.as_str(), "{end}");
    let bare = w.folder("bare");
    bare.write("dvn.lock", &p.read("dvn.lock"));
    bare.write("data/a.csv", A2);
    let end = bare.json(&["status", "--lock"]).pop().unwrap();
    assert_eq!(
        (&end["data"], &end["same"]),
        (&data.as_str().into(), &true.into())
    );
    assert!(bare.ok(&["status", "--lock"]).out.contains(&data));
    // It names the files wherever a revision goes, in full or by its start.
    let first = ours[1]["data"].as_str().unwrap().to_string();
    let rev = format!("data:{}", &first[..10]);
    p.ok(&["checkout", &rev, "--into", "old"]);
    assert_eq!(p.read("old/data/a.csv"), A1);
    let shown = p.ok(&["show", &format!("{rev}:data/a.csv")]).out;
    assert!(
        shown.contains("3.5") && shown.contains("4 lines"),
        "{shown}"
    );
    p.ok(&["diff", &rev, &format!("data:{data}")]);
    // The same data twice in a history is the newer commit, and no doubt.
    p.write("data/a.csv", A1);
    p.save("back");
    let back = p.json(&["log"]);
    assert_eq!(back[0]["data"], first.as_str());
    p.ok(&["checkout", &rev, "--into", "again"]);
    for wrong in ["data:", "data:12345", "data:zzzzzzzzzz", "data:0000000000"] {
        p.refused(&["checkout", wrong, "--into", "none"], "unknown-revision");
    }
    q.refused(&["checkout", &rev, "--into", "none"], "unknown-revision");
}

#[test]
fn a_commit_says_who_made_it_and_with_which_code() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["git", "on"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data"]);
    // No commit of Git yet: who, and no code.
    p.ok(&["commit", "-m", "first"]);
    let first = &p.json(&["log"])[0];
    assert_eq!(first["author"], "Test", "{first}");
    assert_eq!(first["email"], "test@example.com", "{first}");
    assert!(first.get("code").is_none(), "{first}");
    p.git(&["commit", "-q", "-m", "first"]);
    let head = p.git(&["rev-parse", "HEAD"]).out.trim().to_string();
    // The configuration of the clone, where no variable says it.
    p.git(&["config", "user.name", "Grace Hopper"]);
    p.git(&["config", "user.email", "grace@example.org"]);
    let plain = p.with("GIT_AUTHOR_NAME", "").with("GIT_AUTHOR_EMAIL", "");
    p.write("data/a.csv", A2);
    plain.ok(&["commit", "-m", "second"]);
    let second = &p.json(&["log"])[0];
    assert_eq!(second["author"], "Grace Hopper", "{second}");
    assert_eq!(second["email"], "grace@example.org", "{second}");
    assert_eq!(second["code"], head.as_str(), "{second}");
    let text = p.ok(&["log"]).out;
    let line = format!(
        "  author: Grace Hopper <grace@example.org>  code: {}  data: ",
        &head[..12]
    );
    assert!(text.contains(&line), "{text}");
    // DVN_AUTHOR wins, and empty it names nobody. A revert says it as a commit does.
    let ada = p.with("DVN_AUTHOR", " Ada Lovelace  <ada@example.org> ");
    ada.ok(&["revert", "HEAD"]);
    let third = &p.json(&["log"])[0];
    assert_eq!(third["author"], "Ada Lovelace", "{third}");
    assert_eq!(third["email"], "ada@example.org", "{third}");
    p.write("data/a.csv", "x\n1\n");
    p.with("DVN_AUTHOR", "").ok(&["commit", "-m", "fourth"]);
    let fourth = &p.json(&["log"])[0];
    assert!(fourth.get("author").is_none() && fourth.get("email").is_none());
    assert_eq!(fourth["code"], head.as_str(), "{fourth}");
    // A name is one line, whatever it holds.
    p.write("data/a.csv", "x\n2\n");
    p.with("DVN_AUTHOR", "A\u{1b}[31m, \"B\"\tC")
        .ok(&["commit", "-m", "fifth"]);
    let fifth = &p.json(&["log"])[0];
    assert_eq!(fifth["author"], "A[31m, \"B\"C", "{fifth}");
    p.ok(&["verify"]);
}
// The lock.

#[test]
fn the_same_data_has_one_data_id_and_can_have_two_histories() {
    let w = World::new();
    let p = project(&w);
    let q = w.folder("other");
    q.git(&["init", "-q", "-b", "main"]);
    q.ok(&["init"]);
    // Another history, order and way to the same files.
    q.write("data/b.csv", B2);
    q.ok(&["add", "data/b.csv"]);
    q.ok(&["commit", "-m", "one"]);
    q.ok(&["git", "on"]);
    let one = q.read("dvn.lock");
    assert_ne!(one, p.read("dvn.lock"));
    q.write("data/b.csv", B1);
    q.write("data/a.csv", A1);
    q.ok(&["add", "data/a.csv"]);
    assert!(q.ignored("data/a.csv"), "add keeps .gitignore up to date");
    assert_eq!(q.read("dvn.lock"), one, "only commit writes the lock");
    q.ok(&["commit", "-m", "two"]);
    assert_eq!(q.lock(), p.lock());
    assert_ne!(q.read("dvn.lock"), p.read("dvn.lock"));
    assert_eq!(q.json(&["log"])[0]["data"], p.json(&["log"])[0]["data"]);
    // What is not tracked any more leaves the lock, and stays ignored.
    q.ok(&["rm", "--cached", "--", "data/a.csv"]);
    q.ok(&["commit", "-m", "three"]);
    assert_eq!(q.lock().into_keys().collect::<Vec<_>>(), ["data/b.csv"]);
    assert!(q.ignored("data/a.csv"));
}

#[test]
fn a_commit_starts_from_the_lock_and_not_from_the_latest_one() {
    let w = World::new();
    let p = two_branches(&w);
    // The latest commit is that of the other branch.
    assert_eq!(p.json(&["diff"]).pop().unwrap()["different"], false);
    assert_eq!(p.json(&["diff", "HEAD"]).pop().unwrap()["different"], false);
    assert_eq!(p.json(&["diff", "side"]).pop().unwrap()["different"], true);
    let (lock, commits) = (p.read("dvn.lock"), p.commits());
    let line = &p.json(&["commit", "-m", "nothing new"])[0];
    assert_eq!(line["new"], false, "{line}");
    assert_eq!((p.read("dvn.lock"), p.commits()), (lock, commits));
    let before = p.lock();
    p.write("data/b.csv", B3);
    p.write("data/f.csv", "not part of it\n");
    let line = &p.json(&["commit", "-m", "only b", "--", "data/b.csv"])[0];
    let counts = ["new", "added", "modified", "removed"].map(|field| &line[field]);
    let expected: [Value; 4] = [true.into(), 0.into(), 1.into(), 0.into()];
    assert_eq!(
        counts,
        expected.each_ref(),
        "assumed: counted from the lock: {line}"
    );
    // Every other file is that of this branch.
    let mut after = p.lock();
    assert_ne!(after["data/b.csv"], before["data/b.csv"]);
    after.insert("data/b.csv".into(), before["data/b.csv"].clone());
    assert_eq!(after, before);
    let of = |rev: &str, path| p.ok(&["checkout", rev, "--output", "-", "--", path]).out;
    assert_eq!(of("HEAD", "data/a.csv"), A1);
    assert_eq!(of("HEAD", "data/b.csv"), B3);
    assert_eq!(of("HEAD~1", "data/a.csv"), A1);
    assert_eq!(of("side", "data/a.csv"), A2);
    assert_eq!(p.states()["data/f.csv"], "changed");
    // Only this branch is in the log.
    let log = p.json(&["log"]);
    let line: Vec<_> = log.iter().filter(|line| line["type"] == "commit").collect();
    assert_eq!(line.len() as u64, commits + 1);
    assert!(
        line.windows(2)
            .all(|pair| pair[0]["parent"] == pair[1]["id"])
    );
    p.ok(&["commit", "-m", "all"]);
    p.record("main goes on");
    p.settled();
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.data(), side_data());
    p.ok(&["verify"]);
}

#[test]
fn a_commit_repairs_a_lock_that_is_behind() {
    let w = World::new();
    let p = project(&w);
    let old = p.read("dvn.lock");
    p.write("data/a.csv", A2);
    p.save("second");
    let new = p.read("dvn.lock");
    // The data is that of the latest commit, but the lock is not.
    p.write("dvn.lock", &old);
    assert_eq!(p.states()["data/a.csv"], "other");
    assert_eq!(p.json(&["status"]).pop().unwrap()["pending"], 1);
    // It looks as if Git had changed it, so the file has to be named.
    p.refused(&["commit", "-m", "again"], "behind-lock");
    assert_eq!(p.read("dvn.lock"), old);
    p.ok(&["commit", "-m", "again", "--", "data/a.csv"]);
    assert_eq!(p.read("dvn.lock"), new);
    p.settled();
}

/// Keeps files in a folder from being replaced. None if this user can do it all the same.
#[cfg(windows)]
fn keep(p: &Folder) -> Option<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // Others may read it, and that is all.
    let mut options = fs::OpenOptions::new();
    let options = options.read(true).share_mode(1);
    Some(options.open(p.dir.join("dvn.lock")).unwrap())
}

#[cfg(unix)]
struct Kept(PathBuf);

#[cfg(unix)]
impl Drop for Kept {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755)).unwrap()
    }
}

#[cfg(unix)]
fn keep(p: &Folder) -> Option<Kept> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&p.dir, fs::Permissions::from_mode(0o555)).unwrap();
    let kept = Kept(p.dir.clone());
    fs::write(p.dir.join("probe"), "").is_err().then_some(kept)
}

#[test]
fn a_commit_stands_if_only_the_lock_cannot_be_written() {
    let w = World::new();
    let p = project(&w);
    let lock = p.read("dvn.lock");
    let commits = p.commits();
    p.write("data/a.csv", A2);
    let Some(kept) = keep(&p) else {
        return;
    };
    let answer = p.run(&["commit", "-m", "second"]).failed();
    assert!(answer.err.contains("dvn.lock"), "{}", answer.all);
    // HEAD follows the old lock. The commit is safe on the local branch.
    assert_eq!(p.commits(), commits);
    assert_eq!(p.json(&["log", "HEAD@{0}"])[0]["message"], "second");
    drop(kept);
    assert_eq!(p.read("dvn.lock"), lock);
    assert_eq!(p.states()["data/a.csv"], "other");
    p.ok(&["commit", "-m", "again"]);
    p.record("second");
    p.settled();
    assert_eq!(p.read("data/a.csv"), A2);
}

#[test]
fn line_breaks_of_windows_do_no_harm() {
    let w = World::new();
    let p = project(&w);
    let lock = p.read("dvn.lock");
    p.write("dvn.lock", &lock.replace('\n', "\r\n"));
    assert!(p.states().values().all(|state| state == "same"));
    let line = &p.json(&["commit", "-m", "x"])[0];
    assert_eq!(line["new"], false);
    p.git(&["checkout", "-q", "--", "dvn.lock"]);
    // Git must not convert it, whatever the settings are. It does convert .gitignore.
    let clone = ["clone", "-q", "-c", "core.autocrlf=true", "paper", "clone"];
    w.folder(".").git(&clone);
    let c = w.folder("clone");
    assert_eq!(c.read("dvn.lock"), lock);
    assert!(c.read(".gitignore").contains("\r\n"));
    c.ok(&["init"]);
    c.write("data/a.csv", A1);
    c.write("data/b.csv", B1);
    c.ok(&["add", "data/a.csv", "data/b.csv"]);
    c.ok(&["commit", "-m", "first"]);
    c.ok(&["git", "on"]);
    c.settled();
    c.write("data/c.csv", C);
    c.ok(&["add", "data/c.csv"]);
    let ignore = c.read(".gitignore");
    for name in ["data/a.csv", "data/b.csv", "data/c.csv"] {
        assert!(c.ignored(name), "{name}");
        let lines = ignore.lines().filter(|line| line.contains(name));
        assert_eq!(lines.count(), 1, "{ignore}");
    }
}

#[test]
fn a_lock_that_makes_no_sense_is_refused() {
    let w = World::new();
    let p = project(&w);
    let good = p.read("dvn.lock");
    let id = &p.lock()["data/a.csv"];
    let before = p.data();
    let q = w.folder("no repository");
    let version = "version = 1";
    for bad in [
        good.replace(version, "version = 0"),
        good.replace(version, "version = 1\nsize = 3"),
        good.replace(id, "12ab"),
        good.replace(id, &"z".repeat(64)),
        good.replace(
            "id = ",
            "<<<<<<< HEAD\nid = \"0\"\n=======\n>>>>>>> side\nid = ",
        ),
        "not a lock".to_string(),
    ] {
        p.write("dvn.lock", &bad);
        q.write("dvn.lock", &bad);
        for error in [
            p.refused(&["status"], "bad-lock"),
            p.refused(&["checkout", "--lock", "--force"], "bad-lock"),
            p.refused(&["commit", "-m", "x"], "bad-lock"),
            p.refused(&["git", "on"], "bad-lock"),
            q.refused(&["status", "--lock"], "bad-lock"),
        ] {
            assert_eq!(error["exit"], 2, "{error}");
            let next = commands(&error);
            assert!(
                CONFLICT.iter().all(|step| next.contains(step)),
                "{bad}\n{error}"
            );
        }
        assert_eq!(p.read("dvn.lock"), bad);
    }
    // Names that lead elsewhere, or that are one file on some systems.
    p.write("../evil.csv", "outside");
    let head = p.read(".dvn/HEAD");
    for name in [
        "../evil.csv",
        ".dvn/HEAD",
        ".git/hooks/post-commit",
        "data/.GIT/config",
        "git~1/hooks/post-commit",
        ".g\u{200c}it/hooks/post-commit",
        "/evil.csv",
        "data/A.csv",
        "data/../b.csv",
    ] {
        p.write(
            "dvn.lock",
            &format!(
                "{good}\n[\"{name}\"]\nid = \"{id}\"\nbytes = {}\n",
                A1.len()
            ),
        );
        p.run(&["checkout", "--lock", "--force"]).failed();
        p.run(&["status", "--lock"]).failed();
    }
    assert_eq!(p.read("../evil.csv"), "outside");
    assert_eq!(p.read(".dvn/HEAD"), head);
    assert_eq!(p.data(), before);
    assert!(!p.hook("post-commit").exists());
    p.refused(&["add", ".git/config"], "unsupported-path");
    // A later version may say more about a file.
    p.write("dvn.lock", &good.replace("bytes = ", "rows = 3\nbytes = "));
    assert!(p.states().values().all(|state| state == "same"));
}

#[test]
fn hiding_untracked_files_in_git_status_does_not_hide_the_first_lock() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.git(&["config", "status.showUntrackedFiles", "no"]);
    p.ok(&["git", "on"]);
    p.write("a.csv", A1);
    p.ok(&["add", "a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    assert_eq!(p.git(&["ls-files"]).out, ".gitignore\ndvn.lock\n");
    assert_eq!(p.git(&["show", ":dvn.lock"]).out, p.read("dvn.lock"));
    assert_eq!(p.git(&["show", ":.gitignore"]).out, p.read(".gitignore"));
}

#[test]
fn a_hidden_ignored_lock_and_partial_gitignore_edit_stay_out_of_the_index() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.git(&["config", "status.showUntrackedFiles", "no"]);
    p.write(".gitignore", "/dvn.lock\n");
    p.git(&["add", ".gitignore"]);
    p.write(".gitignore", "/dvn.lock\n*.log\n");
    p.ok(&["git", "on"]);
    p.write("a.csv", A1);
    p.ok(&["add", "a.csv"]);
    let answer = p.ok(&["commit", "-m", "first"]);
    assert_eq!(answer.err, "");
    assert_eq!(p.git(&["ls-files"]).out, ".gitignore\n");
    assert_eq!(p.git(&["show", ":.gitignore"]).out, "/dvn.lock\n");
    assert!(p.read(".gitignore").contains("*.log\n"));
}

#[test]
fn a_commit_puts_the_lock_into_the_next_commit_of_git() {
    let w = World::new();
    let p = project(&w);
    let cached = || p.git(&["diff", "--cached", "--name-only"]).out;
    p.write("data/a.csv", A2);
    let lines = p.json(&["commit", "-m", "second"]);
    let staged: Vec<&Value> = lines.iter().filter(|l| l["type"] == "staged").collect();
    assert_eq!(staged.len(), 1, "{lines:?}");
    assert_eq!(staged[0]["path"], "dvn.lock");
    assert_eq!(cached(), "dvn.lock\n");
    p.git(&["commit", "-q", "-m", "second"]);
    p.settled();
    // A new data file brings a line of .gitignore, which goes along.
    p.write("data/c.csv", C);
    p.ok(&["add", "data/c.csv"]);
    let said = p.ok(&["commit", "-m", "third"]).out;
    let line = "in the next commit of Git: dvn.lock, .gitignore";
    assert!(said.contains(line), "{said}");
    assert_eq!(cached(), ".gitignore\ndvn.lock\n");
    p.git(&["commit", "-q", "-m", "third"]);
    p.settled();
    // A line of someone else in .gitignore is theirs to add.
    let ignore = p.read(".gitignore");
    p.write(".gitignore", &format!("{ignore}*.log\n"));
    p.write("data/d.csv", D);
    p.ok(&["add", "data/d.csv"]);
    p.ok(&["commit", "-m", "fourth"]);
    assert_eq!(cached(), "dvn.lock\n");
    p.record("fourth");
    p.settled();
    // A commit that changes no data adds nothing, and a revert is a commit.
    let lines = p.json(&["commit", "-m", "nothing"]);
    assert!(lines.iter().all(|l| l["type"] != "staged"), "{lines:?}");
    p.ok(&["revert", "HEAD"]);
    assert_eq!(cached(), "dvn.lock\n");
    // Where Git ignores the lock, it is left out and nothing is said.
    p.record("fifth");
    let exclude = p.read(".git/info/exclude");
    p.write(".git/info/exclude", &format!("{exclude}/dvn.lock\n"));
    p.git(&["rm", "-q", "--cached", "dvn.lock"]);
    p.git(&["commit", "-q", "-m", "without"]);
    p.write("data/a.csv", A3);
    let went = p.ok(&["commit", "-m", "sixth"]);
    assert_eq!((cached(), went.err), (String::new(), String::new()));
}

#[test]
fn forgetting_names_what_the_branches_of_git_still_use() {
    let w = World::new();
    let p = project(&w);
    p.git(&["tag", "v1"]);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/a.csv", A3);
    p.save("third");
    let lines = p.json(&["forget", "--", "data/a.csv"]);
    let named: Vec<&Value> = lines.iter().filter(|l| l["type"] == "named").collect();
    assert_eq!(named.len(), 1, "{lines:?}");
    assert_eq!(named[0]["path"], "data/a.csv");
    assert_eq!(named[0]["by"], serde_json::json!(["v1"]));
    let said = p.ok(&["forget", "--", "data/a.csv"]).out;
    let line = "Git still names a version of data/a.csv that goes: v1";
    assert!(said.contains(line), "{said}");
    let said = p.ok(&["forget", "--force", "--", "data/a.csv"]).out;
    let line = "Git still names a version of data/a.csv that is gone: v1";
    assert!(said.contains(line), "{said}");
    // Local branch tips keep their files. A tag alone does not.
    p.settled();
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.read("data/a.csv"), A2);
    assert!(p.held("data/a.csv"));
    p.git(&["switch", "--detach", "v1"]);
    assert!(!p.held("data/a.csv"));
    p.git(&["switch", "-q", "main"]);
    p.write("data/b.csv", B2);
    p.save("fourth");
    p.write("data/b.csv", B3);
    p.save("fifth");
    p.git(&["tag", "-d", "v1"]);
    p.git(&["branch", "-q", "-D", "side"]);
    let lines = p.json(&["forget", "--", "data/b.csv"]);
    assert!(lines.iter().any(|l| l["type"] == "file"), "{lines:?}");
    assert!(lines.iter().all(|l| l["type"] != "named"), "{lines:?}");
}
