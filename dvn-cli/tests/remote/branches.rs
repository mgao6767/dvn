use super::*;

#[test]
fn a_damaged_tag_stops_clone_and_fetch_before_updating_references() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, far);
        ann.commit("data", "original", "first");
        ann.ok(&["tag", "release"]);
        ann.ok(&["push", "--tags"]);
        let id = hub.read("tags/release");
        hub.write("tags/release", "");
        let root = desk(&s, "", BOB);
        let damaged = ("damaged-data".into(), 4);
        let source = at(&s, "shared.dvn", far);
        assert_eq!(root.failed(&["clone", &source, "copy"]), damaged);
        assert!(!s.0.join("copy").exists());
        assert_eq!(bob.failed(&["fetch"]), damaged);
        assert!(!bob.ok(&["branch", "-a"]).contains("origin/main"));
        hub.write("tags/release", &id);
        bob.ok(&["fetch"]);
        assert_eq!(bob.read(".dvn/tags/release"), id);
    }
}

#[test]
fn a_damaged_tag_never_replaces_the_complete_server_listing() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("data", "original", "first");
    for tag in ["first", "second", "good"] {
        ann.ok(&["tag", tag]);
    }
    let listing = ".dvn/info/tags";
    let before = ann.read(listing);
    ann.write(".dvn/tags/first", "");
    ann.write(".dvn/tags/second", "");
    assert_eq!(
        ann.failed(&["update-server-info"]),
        ("damaged-data".into(), 4)
    );
    assert_eq!(ann.read(listing), before);
    ann.commit("data", "changed", "second");
    ann.ok(&["tag", "-d", "first"]);
    assert_eq!(ann.read(listing), before);
    ann.ok(&["tag", "-d", "second"]);
    assert_eq!(
        ann.read(listing),
        format!("{} good\n", ann.read(".dvn/tags/good"))
    );
    assert_eq!(ann.end(&["update-server-info"])["tags"], 1);
}

#[test]
fn pushing_all_tags_reports_a_damaged_local_tag() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("a", "one", "base");
    ann.ok(&["push"]);
    ann.ok(&["tag", "release"]);
    let original = ann.read(".dvn/tags/release");
    ann.write(".dvn/tags/release", "");
    let damaged = ("damaged-data".into(), 4);
    assert_eq!(ann.failed(&["push", "--tags"]), damaged);
    let before = hub.ids();
    ann.commit("a", "two", "edit");
    ann.ok(&["tag", "another"]);
    assert_eq!(ann.failed(&["push", "--force", "--tags"]), damaged);
    assert_eq!(hub.ids(), before);
    assert!(!hub.dir.join("tags/another").exists());
    ann.write(".dvn/tags/release", &original);
    assert_eq!(ann.end(&["push", "--tags"])["tags"], 2);
    assert_eq!(hub.read("tags/release"), original);
    hub.ok(&["fsck"]);
}

/// A repository without working files answers what needs none, and says what it is to
/// the rest.
#[test]
fn a_bare_repository_has_no_working_files() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("a.csv", "k\n1\n", "first");
    ann.ok(&["tag", "v1"]);
    ann.ok(&["push", "--tags"]);
    assert!(!hub.dir.join(".dvn").exists());
    let root = desk(&s, "", ANN);
    for args in [
        &["status"][..],
        &["add", "."],
        &["commit", "-m", "x"],
        &["diff"],
        &["switch", "-c", "side"],
        &["checkout", "v1"],
        &["restore", "a.csv"],
        &["merge", "v1"],
        &["pull"],
        &["reset", "--hard"],
    ] {
        assert_eq!(hub.failed(args), ("bare-repository".into(), 2), "{args:?}");
    }
    assert_eq!(hub.ids(), ann.ids());
    assert!(hub.ok(&["branch"]).contains("main"));
    assert!(hub.ok(&["tag"]).contains("v1"));
    assert!(hub.ok(&["config", "--list"]).contains("core.bare=true"));
    hub.ok(&["fsck"]);
    hub.ok(&["gc"]);
    // Its content can still be read and written out.
    assert_eq!(
        hub.failed(&["checkout", "v1", "--output", "out.csv", "--", "a.csv"])
            .0,
        "unsupported-path"
    );
    let out = s.0.join("out.csv").display().to_string();
    hub.ok(&["checkout", "v1", "--output", &out, "--", "a.csv"]);
    assert_eq!(root.read("out.csv"), "k\n1\n");
    // From inside it, the folder itself is found, and a clone of it can be bare too.
    fs::create_dir(hub.dir.join("deep")).unwrap();
    assert_eq!(desk(&s, "shared.dvn/deep", ANN).ids(), ann.ids());
    // Without a folder it would be named like its source, which is there.
    assert_eq!(
        root.failed(&["clone", "--bare", "shared.dvn"]),
        ("destination-exists".into(), 3)
    );
    let cloned = root.end(&["clone", "--bare", "shared.dvn", "mirror.dvn"]);
    assert_eq!(cloned["bare"], true);
    let mirror = desk(&s, "mirror.dvn", ANN);
    assert!(mirror.dir.join("FORMAT").is_file());
    assert_eq!(mirror.ids(), ann.ids());
    assert!(mirror.ok(&["tag"]).contains("v1"));
    assert_eq!(mirror.failed(&["status"]).0, "bare-repository");
    // An existing folder is taken only if it is empty.
    assert_eq!(root.failed(&["init", "--bare", "ann"]).1, 3);
    assert_eq!(
        root.failed(&["clone", "shared.dvn", "ann"]),
        ("destination-exists".into(), 3)
    );
    assert_eq!(
        root.failed(&["clone", "nowhere"]),
        ("not-a-repository".into(), 2)
    );
    assert_eq!(
        root.failed(&["clone", "ftp://example.org/data.dvn"]),
        ("unsupported".into(), 5)
    );
    assert!(!s.0.join("data").exists() && !s.0.join("nowhere").exists());
    // An address may be a path or file:// and a path.
    let address = format!(
        "file:///{}",
        hub.dir
            .display()
            .to_string()
            .replace('\\', "/")
            .replace(' ', "%20")
    );
    let address = address.replace("file:////", "file:///");
    root.ok(&["clone", &address, "by address"]);
    assert_eq!(desk(&s, "by address", ANN).read("a.csv"), "k\n1\n");
}

/// The names of other repositories, and who commits.
#[test]
fn remotes_and_settings_are_kept_with_the_names() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, false);
    ann.commit("a.csv", "k\n1\n", "first");
    ann.ok(&["push"]);
    ann.ok(&["switch", "-c", "side"]);
    ann.ok(&["push", "-u", "origin", "side"]);
    ann.ok(&["switch", "main"]);
    bob.ok(&["pull"]);
    assert!(bob.ok(&["branch", "-a"]).contains("origin/side"));
    // A path is kept in full.
    let listed = bob.json(&["remote"]).0;
    let address = listed[0]["address"].as_str().unwrap().to_string();
    assert!(PathBuf::from(&address).is_absolute());
    assert!(bob.ok(&["remote", "-v"]).contains(&address));
    assert_eq!(bob.ok(&["remote"]), "origin\n");
    bob.ok(&["remote", "add", "second", "../ann"]);
    assert_eq!(
        bob.failed(&["remote", "add", "second", "../ann"]),
        ("remote-exists".into(), 3)
    );
    assert_eq!(
        bob.failed(&["remote", "add", "a/b", "../ann"]).0,
        "bad-name"
    );
    assert_eq!(
        bob.failed(&["remote", "add", "far", "ftp://example.org/x"]),
        ("unsupported".into(), 5)
    );
    assert_eq!(
        bob.failed(&["fetch", "nobody"]),
        ("unknown-remote".into(), 2)
    );
    let fetched = bob.json(&["fetch", "--all"]).0;
    assert!(fetched.iter().any(|line| line["name"] == "second/main"));
    // A name that starts like a remote would mean two things.
    assert_eq!(bob.failed(&["switch", "-c", "second/mine"]).0, "bad-name");
    bob.ok(&["branch", "team/x"]);
    assert_eq!(
        bob.failed(&["remote", "add", "team", "../ann"]),
        ("branch-exists".into(), 3)
    );
    // A rename takes along what is known, and a removal drops it.
    bob.ok(&["remote", "rename", "origin", "hub"]);
    let all = bob.ok(&["branch", "-a"]);
    assert!(all.contains("hub/main") && !all.contains("origin/main"));
    assert_eq!(bob.end(&["status"])["upstream"], "hub/main");
    let config = bob.ok(&["config", "--list"]);
    assert!(config.contains("branch.main.remote=hub\n"));
    assert!(config.contains("branch.main.merge=refs/heads/main\n"));
    assert!(config.contains(&format!("remote.hub.url={address}\n")));
    bob.ok(&["branch", "-m", "main", "trunk"]);
    assert!(
        bob.ok(&["config", "--list"])
            .contains("branch.trunk.remote=hub\n")
    );
    assert_eq!(bob.end(&["status"])["upstream"], "hub/main");
    bob.ok(&["pull"]);
    bob.ok(&["branch", "-m", "trunk", "main"]);
    bob.ok(&["remote", "set-url", "second", "../shared.dvn"]);
    assert!(
        bob.end(&["remote", "set-url", "second", "../shared.dvn"])["address"]
            .as_str()
            .unwrap()
            .ends_with("shared.dvn")
    );
    bob.ok(&["remote", "remove", "hub"]);
    let all = bob.ok(&["branch", "-a"]);
    assert!(!all.contains("hub/") && all.contains("second/main"));
    assert_eq!(bob.end(&["status"]).get("upstream"), None);
    assert_eq!(bob.failed(&["push"]), ("no-upstream".into(), 2));
    assert_eq!(
        bob.failed(&["remote", "remove", "hub"]),
        ("unknown-remote".into(), 2)
    );
    // A branch that is gone there goes here when that is asked.
    ann.ok(&["push", "--delete", "origin", "side"]);
    bob.ok(&["fetch", "second"]);
    assert!(bob.ok(&["branch", "-a"]).contains("second/side"));
    let pruned = bob.json(&["fetch", "--prune", "second"]).0;
    assert_eq!(pruned[0]["change"], "deleted");
    assert!(!bob.ok(&["branch", "-a"]).contains("second/side"));
    bob.ok(&["fsck"]);
    // Who commits: what is set here comes before what Git has.
    assert_eq!(bob.run(&["config", "user.name"]).status.code(), Some(1));
    bob.ok(&["config", "user.name", "Ada Lovelace"]);
    bob.ok(&["config", "user.email", "ada@example.org"]);
    assert_eq!(bob.ok(&["config", "user.name"]), "Ada Lovelace\n");
    assert_eq!(
        bob.failed(&["config", "core.bare", "true"]),
        ("unknown-key".into(), 2)
    );
    bob.write("a.csv", "k\n2\n");
    let out = bob
        .command(&["commit", "-a", "-m", "by Ada"])
        .env_remove("DVN_AUTHOR")
        .env_remove("GIT_AUTHOR_NAME")
        .env_remove("GIT_AUTHOR_EMAIL")
        .output()
        .unwrap();
    assert!(out.status.success());
    let log = bob.json(&["log", "-n", "1"]).0;
    assert_eq!(log[0]["author"], "Ada Lovelace");
    assert_eq!(log[0]["email"], "ada@example.org");
    // The variable still comes first.
    bob.write("a.csv", "k\n3\n");
    bob.ok(&["commit", "-a", "-m", "by Bob"]);
    assert_eq!(bob.json(&["log", "-n", "1"]).0[0]["author"], "Bob");
    bob.ok(&["config", "--unset", "user.name"]);
    bob.ok(&["config", "--unset", "user.email"]);
    assert_eq!(bob.run(&["config", "user.name"]).status.code(), Some(1));
    assert!(!bob.ok(&["config", "--list"]).contains("user."));
}

/// `dvn branch -u` and what else Git has for the names of remotes.
#[test]
fn a_branch_follows_the_branch_that_it_is_told_to() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a.csv", "k\n1\n", "first");
    ann.ok(&["push"]);
    ann.ok(&["switch", "-c", "side"]);
    assert_eq!(ann.end(&["status"]).get("upstream"), None);
    assert_eq!(
        ann.failed(&["branch", "--unset-upstream"]),
        ("no-upstream".into(), 2)
    );
    let done = ann.end(&["branch", "-u", "origin/main"]);
    assert_eq!(
        (done["branch"].as_str(), done["upstream"].as_str()),
        (Some("side"), Some("origin/main"))
    );
    assert_eq!(ann.end(&["status"])["upstream"], "origin/main");
    assert!(
        ann.ok(&["config", "--list"])
            .contains("branch.side.remote=origin")
    );
    // Only a branch that was seen at a remote that there is.
    assert_eq!(
        ann.failed(&["branch", "-u", "origin/none"]),
        ("unknown-revision".into(), 2)
    );
    assert_eq!(
        ann.failed(&["branch", "-u", "nobody/main"]).0,
        "unknown-remote"
    );
    assert_eq!(ann.failed(&["branch", "-u", "main"]).1, 2);
    assert_eq!(
        ann.failed(&["branch", "-u", "origin/main", "nothing"]).0,
        "unknown-revision"
    );
    assert_eq!(ann.end(&["status"])["upstream"], "origin/main");
    ann.ok(&["branch", "--set-upstream-to", "origin/main", "main"]);
    let done = ann.end(&["branch", "--unset-upstream", "side"]);
    assert!(done["upstream"].is_null());
    assert_eq!(ann.end(&["status"]).get("upstream"), None);
    ann.ok(&["switch", "main"]);
    assert_eq!(ann.end(&["status"])["upstream"], "origin/main");
    // The address of a remote, and the short name of Git for removing one.
    ann.ok(&["remote", "add", "second", "../bob"]);
    assert!(
        ann.ok(&["remote", "get-url", "second"])
            .trim()
            .ends_with("bob")
    );
    assert_eq!(ann.end(&["remote", "get-url", "origin"])["name"], "origin");
    ann.ok(&["remote", "rm", "second"]);
    assert_eq!(
        ann.failed(&["remote", "get-url", "second"]),
        ("unknown-remote".into(), 2)
    );
    ann.ok(&["fsck"]);
}

#[test]
fn an_unchanged_branch_still_brings_its_tags_when_another_is_pruned() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, far);
        ann.commit("a", "one", "first");
        ann.commit("a", "two", "second");
        ann.ok(&["push"]);
        ann.ok(&["switch", "-c", "topic"]);
        ann.commit("b", "other", "third");
        ann.ok(&["push", "origin", "topic"]);
        bob.ok(&["pull"]);
        bob.ok(&["log", "origin/topic"]);

        ann.ok(&["switch", "main"]);
        ann.ok(&["push", "--delete", "origin", "topic"]);
        ann.ok(&["tag", "submitted", "HEAD~1"]);
        ann.ok(&["tag", "aside", "topic"]);
        ann.ok(&["push", "--tags"]);
        assert!(hub.ok(&["tag"]).contains("aside"));

        let end = bob.end(&["fetch", "--prune"]);
        assert_eq!(end["commits"], 0);
        assert_eq!(end["tags"], 1);
        assert!(bob.ok(&["tag"]).contains("submitted"));
        assert!(!bob.ok(&["tag"]).contains("aside"));
        assert!(!bob.ok(&["branch", "-a"]).contains("origin/topic"));
        bob.ok(&["fsck"]);
    }
}

#[test]
fn a_pull_needs_the_branch_in_this_fetch() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (_, ann, bob) = shared(&s, far);
        ann.commit("a", "shared", "first");
        ann.ok(&["push"]);
        bob.ok(&["pull"]);
        ann.ok(&["switch", "-c", "topic"]);
        ann.commit("private", "topic", "other");
        ann.ok(&["push", "origin", "topic"]);
        bob.ok(&["fetch"]);
        ann.ok(&["push", "--delete", "origin", "topic"]);
        for args in [
            &["pull", "origin", "topic"][..],
            &["pull", "--rebase", "origin", "topic"],
        ] {
            assert_eq!(bob.failed(args).0, "unknown-revision");
            assert!(!bob.dir.join("private").exists());
            bob.ok(&["log", "origin/topic"]);
        }
        bob.ok(&["pull"]);
    }
}

#[test]
fn branch_deletion_checks_its_own_upstream() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "base", "first");
    ann.ok(&["push"]);
    ann.commit("a", "local", "second");
    ann.ok(&["branch", "work"]);
    ann.ok(&["branch", "-u", "origin/main", "work"]);
    assert_eq!(ann.failed(&["branch", "-d", "work"]).0, "not-merged");
    ann.ok(&["push"]);
    ann.ok(&["reset", "--hard", "HEAD~1"]);
    ann.ok(&["branch", "-d", "work"]);
}

#[test]
fn tracking_is_set_with_the_branch_and_only_guessed_once() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, false);
    ann.commit("a.csv", "k\n1\n", "first");
    ann.ok(&["push"]);
    ann.ok(&["branch", "topic"]);
    ann.ok(&["push", "origin", "topic"]);
    bob.ok(&["pull"]);
    bob.ok(&["branch", "local", "origin/topic"]);
    bob.ok(&["switch", "local"]);
    assert_eq!(bob.end(&["status"])["upstream"], "origin/topic");
    bob.ok(&["pull"]);
    bob.ok(&["checkout", "-b", "other", "origin/topic"]);
    assert_eq!(bob.end(&["status"])["upstream"], "origin/topic");
    bob.ok(&["switch", "topic"]);
    assert_eq!(bob.end(&["status"])["upstream"], "origin/topic");
    bob.failed(&["branch", "topic/sub"]);
    bob.ok(&["switch", "main"]);
    bob.ok(&["branch", "-m", "topic", "topic/sub"]);
    bob.failed(&["branch", "topic"]);
    bob.ok(&["branch", "-d", "topic/sub"]);
    bob.ok(&["remote", "add", "second", "../shared.dvn"]);
    bob.ok(&["fetch", "second"]);
    bob.failed(&["switch", "topic"]);
    bob.ok(&["switch", "--detach", "origin/topic"]);
    bob.ok(&["fsck"]);
}

#[test]
fn a_stopped_update_finishes_the_tags_of_the_published_state() {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, false);
    ann.commit("a.csv", "k\n1\n", "first");
    ann.ok(&["tag", "first"]);
    ann.ok(&["push", "--tags"]);
    ann.commit("a.csv", "k\n2\n", "next");
    ann.ok(&["tag", "-d", "first"]);
    ann.ok(&["tag", "first"]);
    ann.ok(&["tag", "second"]);
    let args = ["push", "--force", "--tags"];
    ann.crash(&args, "before-head");
    assert!(!hub.ok(&["tag"]).contains("second"));
    ann.crash(&args, "tag-listed");
    assert!(hub.ok(&["tag"]).contains("second"));
    assert_eq!(hub.read("tags/first"), hub.read("tags/second"));
    bob.crash(&["fetch"], "tag-listed");
    assert!(bob.ok(&["tag"]).contains("second"));
    assert_eq!(bob.read(".dvn/tags/first"), hub.read("tags/second"));
    bob.ok(&["fsck"]);
    hub.ok(&["fsck"]);
}
