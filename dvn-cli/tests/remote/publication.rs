use super::*;

#[test]
fn a_forced_push_rechecks_the_tag_it_will_replace() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("a", "base", "base");
    ann.ok(&["tag", "release"]);
    ann.commit("a", "middle", "middle");
    ann.ok(&["tag", "middle"]);
    ann.ok(&["push", "--tags"]);
    let old = hub.read("tags/release");
    let other = hub.read("tags/middle");
    ann.commit("a", "latest", "latest");
    ann.ok(&["tag", "-d", "release"]);
    ann.ok(&["tag", "release"]);
    let child = crate::pause_command(
        &mut ann.command(&["push", "--force", "--tags"]),
        "push-tags",
    );
    // HEAD has moved, but another writer changed the loose tag.
    hub.write("tags/release", &other);
    let out = crate::resume(child);
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(hub.read("tags/release"), other);
    assert!(hub.dir.join("transactions/refs").is_file());
    hub.write("tags/release", &old);
    hub.ok(&["recover"]);
    hub.ok(&["recover"]);
    assert_eq!(hub.read("tags/release"), ann.read(".dvn/tags/release"));
    hub.ok(&["fsck"]);
}

#[test]
fn an_old_fetch_must_leave_a_new_tag_plan_alone() {
    for point in ["fetch-tags", "tag-listed"] {
        let s = Sandbox::new();
        let (_, ann, bob) = shared(&s, false);
        ann.commit("a", "base", "base");
        ann.ok(&["tag", "first"]);
        ann.ok(&["tag", "second"]);
        ann.ok(&["push", "--tags"]);
        let child = crate::pause_command(&mut bob.command(&["fetch"]), point);
        drop(crate::replace_lock(&bob.dir));
        bob.ok(&["tag", "-d", "second"]);
        // The retry only needs the second tag, and has a different baseline.
        bob.crash(&["fetch"], "before-head");
        let journal = bob.dir.join(".dvn/transactions/refs");
        let plan = fs::read(&journal).unwrap();
        crate::put_lock_back(&bob.dir);
        let out = crate::resume(child);
        assert!(!out.status.success(), "{point}: {out:?}");
        assert_eq!(fs::read(&journal).unwrap(), plan);
        bob.ok(&["recover"]);
        let tags = bob.ok(&["tag"]);
        assert!(
            tags.contains("first") && !tags.contains("second"),
            "{point}: {tags}"
        );
        bob.ok(&["fsck"]);
        bob.ok(&["pull"]);
        assert!(bob.ok(&["tag"]).contains("second"));
    }
}

#[test]
fn a_recovered_fetch_cannot_publish_without_its_tag_plan() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, false);
    ann.commit("a", "base", "base");
    ann.ok(&["tag", "release"]);
    ann.ok(&["push", "--tags"]);
    let head = bob.read(".dvn/HEAD");
    let child = crate::pause_command(&mut bob.command(&["fetch"]), "before-head");
    drop(crate::replace_lock(&bob.dir));
    bob.ok(&["recover"]);
    crate::put_lock_back(&bob.dir);
    let out = crate::resume(child);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(bob.read(".dvn/HEAD"), head);
    assert!(!bob.ok(&["tag"]).contains("release"));
    bob.ok(&["fsck"]);
    bob.ok(&["pull"]);
    assert!(bob.ok(&["tag"]).contains("release"));
    assert_eq!(bob.read("a"), "base");
}

#[test]
fn an_old_fetch_cannot_recreate_a_tag_deleted_after_recovery() {
    for point in ["fetch-tags", "tag-listed"] {
        let s = Sandbox::new();
        let (_, ann, bob) = shared(&s, false);
        ann.commit("a", "base", "base");
        ann.ok(&["tag", "first"]);
        ann.ok(&["tag", "second"]);
        ann.ok(&["push", "--tags"]);
        let child = crate::pause_command(&mut bob.command(&["fetch"]), point);
        drop(crate::replace_lock(&bob.dir));
        // Opening finishes the published batch. Deleting the tag does not move HEAD.
        bob.ok(&["tag", "-d", "second"]);
        if point == "tag-listed" {
            crate::put_lock_back(&bob.dir);
        }
        let out = crate::resume(child);
        let tags = bob.ok(&["tag"]);
        assert!(
            tags.contains("first") && !tags.contains("second"),
            "{point}: {tags}"
        );
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        bob.ok(&["fsck"]);
    }
}

#[test]
fn a_remote_cannot_be_renamed_over_a_local_branch() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, false);
    ann.commit("a", "base", "base");
    ann.ok(&["push"]);
    bob.ok(&["pull"]);
    bob.ok(&["switch", "-c", "team/main"]);
    bob.commit("private", "mine", "private");
    bob.ok(&["switch", "main"]);
    ann.commit("public", "theirs", "public");
    ann.ok(&["push"]);
    assert_eq!(
        bob.failed(&["remote", "rename", "origin", "team"]).0,
        "branch-exists"
    );
    bob.ok(&["pull"]);
    assert_eq!(bob.read("public"), "theirs");
    assert!(!bob.dir.join("private").exists());
}

fn paused(s: &Sandbox) -> (Desk, Desk) {
    let (_, ann, _) = shared(s, false);
    ann.commit("a", "base", "base");
    ann.ok(&["switch", "-c", "work"]);
    ann.commit("a", "feature", "feature");
    desk(s, "", BOB).ok(&["clone", "ann", "peer"]);
    let peer = desk(s, "peer", BOB);
    peer.commit("b", "later", "later");
    ann.ok(&["switch", "main"]);
    ann.commit("a", "main", "main");
    ann.ok(&["switch", "work"]);
    assert_eq!(ann.json(&["rebase", "main"]).1, 1);
    (ann, peer)
}

#[test]
fn a_push_cannot_move_the_branch_of_a_paused_rebase() {
    let s = Sandbox::new();
    let (ann, peer) = paused(&s);
    for args in [
        &["push"][..],
        &["push", "--force"],
        &["push", "--delete", "origin", "work"],
    ] {
        assert_eq!(peer.failed(args).0, "branch-in-use");
    }
    ann.ok(&["rebase", "--abort"]);
    ann.ok(&["switch", "main"]);
    peer.ok(&["push"]);
}

#[test]
fn a_paused_rebase_reserves_its_branch_until_it_finishes() {
    let s = Sandbox::new();
    let (ann, _) = paused(&s);
    assert_eq!(
        ann.failed(&["branch", "-m", "work", "moved"]).0,
        "branch-in-use"
    );
    assert_eq!(ann.failed(&["branch", "-D", "work"]).0, "branch-in-use");
    ann.ok(&["rebase", "--skip"]);
    ann.ok(&["branch", "-m", "moved"]);
}

#[test]
fn a_detached_source_with_no_branches_still_clones_its_head() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (_, ann, _) = shared(&s, false);
        ann.commit("a", "base", "base");
        ann.ok(&["switch", "--detach", "HEAD"]);
        ann.ok(&["branch", "-D", "main"]);
        ann.commit("a", "detached", "detached");
        let root = desk(&s, "", ANN);
        let source = at(&s, "ann", far);
        root.ok(&["clone", &source, "copy"]);
        let copy = desk(&s, "copy", BOB);
        assert_eq!(copy.ids(), ann.ids());
        assert_eq!(copy.read("a"), "detached");
        assert!(copy.end(&["status"])["branch"].is_null());
        root.crash(&["clone", &source, "stopped"], "clone-fetched");
        let stopped = desk(&s, "stopped", BOB);
        stopped.ok(&["gc"]);
        stopped.ok(&["reset", "--hard", "HEAD"]);
        assert_eq!(stopped.read("a"), "detached");
        stopped.ok(&["fsck"]);
        root.ok(&["clone", "--bare", &source, "mirror"]);
        let mirror = desk(&s, "mirror", BOB);
        assert_eq!(mirror.ids(), ann.ids());
        mirror.ok(&["fsck"]);
    }
}

#[test]
fn remote_tag_errors_do_not_recommend_deleting_a_local_tag() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, far);
        ann.commit("a", "one", "one");
        ann.ok(&["tag", "release"]);
        ann.ok(&["push", "--tags"]);
        bob.ok(&["pull"]);
        hub.write("tags/release", "");
        let out = bob.run(&["--json", "fetch"]);
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(error["error"], "damaged-data");
        assert!(error["next"].as_array().unwrap().is_empty());
        assert!(error["message"].as_str().unwrap().contains("shared.dvn"));
        assert_eq!(bob.read(".dvn/tags/release"), ann.read(".dvn/tags/release"));
    }
}

#[test]
fn missing_tag_targets_cannot_be_advertised_or_listed() {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, false);
    ann.commit("a", "one", "one");
    ann.ok(&["push"]);
    hub.ok(&["tag", "release"]);
    let before = hub.read("info/tags");
    hub.write("tags/release", &"1".repeat(64));
    assert_eq!(hub.failed(&["update-server-info"]).0, "damaged-data");
    assert_eq!(hub.read("info/tags"), before);
    assert_eq!(bob.failed(&["fetch"]).0, "damaged-data");
    hub.ok(&["tag", "-d", "release"]);
    bob.ok(&["pull"]);
}

#[test]
fn repair_needs_the_source_chunks_even_with_a_broken_tag() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, far);
        ann.commit("a", "one", "base");
        ann.ok(&["push"]);
        bob.ok(&["fetch"]);
        hub.ok(&["tag", "release"]);
        hub.write("tags/release", "");
        let (path, bytes) = damage(&bob.dir.join(".dvn"));
        bob.ok(&["fsck", "--repair", "--from", "origin"]);
        assert_eq!(fs::read(path).unwrap(), bytes);
        assert_eq!(bob.failed(&["fetch"]).0, "damaged-data");
    }
}

#[test]
fn a_stale_tracking_prefix_stops_push_before_publication() {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, false);
    ann.commit("a", "one", "base");
    ann.ok(&["branch", "topic"]);
    ann.ok(&["push", "origin", "topic"]);
    bob.ok(&["push", "--delete", "origin", "topic"]);
    ann.ok(&["branch", "-m", "topic", "topic/v2"]);
    let args = ["push", "-u", "origin", "topic/v2"];
    assert_eq!(ann.failed(&args).0, "name-taken");
    assert!(!hub.ok(&["branch"]).contains("topic/v2"));
    ann.ok(&["fetch", "--prune"]);
    ann.ok(&args);
    assert!(hub.ok(&["branch"]).contains("topic/v2"));
}

#[test]
fn branch_and_tag_collisions_are_case_insensitive_in_both_orders() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("a", "one", "base");
    ann.ok(&["tag", "Release"]);
    assert_eq!(ann.failed(&["branch", "release"]).0, "branch-exists");
    ann.ok(&["push", "--tags"]);
    ann.ok(&["tag", "-d", "Release"]);
    ann.ok(&["branch", "release"]);
    assert_eq!(
        ann.failed(&["push", "origin", "release"]).0,
        "branch-exists"
    );
    assert!(!hub.ok(&["branch"]).contains("release"));
}

fn tag_only(s: &Sandbox) -> Desk {
    let (hub, ann, _) = shared(s, false);
    ann.commit("a", "one", "base");
    ann.ok(&["tag", "saved"]);
    ann.ok(&["branch", "work"]);
    ann.ok(&["push", "--tags", "origin", "work"]);
    ann.ok(&["push", "--delete", "origin", "work"]);
    hub
}

#[test]
fn a_tag_can_restore_a_branch_after_the_last_branch_was_deleted() {
    let s = Sandbox::new();
    let hub = tag_only(&s);
    hub.ok(&["gc"]);
    hub.ok(&["log", "saved"]);
    hub.ok(&["branch", "rescue", "saved"]);
    assert!(hub.ok(&["branch"]).contains("rescue"));
}

#[test]
fn clones_copy_tags_outside_branch_history() {
    let s = Sandbox::new();
    let hub = tag_only(&s);
    let root = desk(&s, "", BOB);
    for (name, bare) in [("copy", false), ("mirror", true)] {
        let mut args = vec!["clone", "shared.dvn", name];
        if bare {
            args.push("--bare");
        }
        root.ok(&args);
        let copy = desk(&s, name, BOB);
        assert_eq!(copy.ok(&["tag"]), hub.ok(&["tag"]));
        copy.ok(&["gc"]);
        copy.ok(&["fsck"]);
        copy.ok(&["log", "saved"]);
    }
}

#[test]
fn push_all_reports_the_branches_published_before_a_refusal() {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, false);
    ann.commit("a", "one", "base");
    ann.ok(&["push"]);
    bob.ok(&["pull"]);
    bob.commit("b", "second", "remote");
    bob.ok(&["push"]);
    ann.commit("a", "two", "local");
    ann.ok(&["branch", "alpha"]);
    let out = ann.run(&["--json", "push", "--all", "origin"]);
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["error"], "not-fast-forward");
    assert!(hub.ok(&["branch"]).contains("alpha"));
    assert!(error["message"].as_str().unwrap().contains("alpha"));
    assert_eq!(hub.ids(), bob.ids());
}

fn publish_matching_data(stash: bool) {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("a", "public", "published");
    let original = ann.ids();
    let log = ann.json(&["log"]).0;
    let data = log[0]["data"].as_str().unwrap();
    if stash {
        ann.write("a", "staged-only");
        ann.ok(&["add", "a"]);
        ann.write("a", "public");
        ann.ok(&["stash", "push"]);
    } else {
        ann.commit("a", "withdrawn", "withdrawn");
        ann.commit("a", "public", "restored");
        ann.ok(&["reset", "--hard", "HEAD~2"]);
    }
    for (branch, key) in [("full", data), ("short", &data[..12])] {
        ann.ok(&["branch", branch, &format!("data:{key}")]);
        ann.ok(&["push", "origin", branch]);
        let copy = desk(&s, branch, BOB);
        desk(&s, "", BOB).ok(&["clone", "-b", branch, "shared.dvn", branch]);
        assert_eq!(copy.read("a"), "public");
        assert_eq!(copy.ids(), original);
    }
    hub.ok(&["fsck"]);
    ann.ok(&["gc"]);
    let held = if stash { "stash^2:a" } else { "HEAD@{1}^:a" };
    assert!(
        ann.ok(&["show", held])
            .contains(if stash { "staged-only" } else { "withdrawn" })
    );
}

#[test]
fn publishing_data_never_selects_an_unrelated_stash() {
    publish_matching_data(true);
}

#[test]
fn publishing_data_never_resurrects_reset_history() {
    publish_matching_data(false);
}

#[test]
fn guessing_a_remote_branch_uses_its_full_reference() {
    let s = Sandbox::new();
    let root = desk(&s, "", ANN);
    root.ok(&["init", "src"]);
    let src = desk(&s, "src", ANN);
    src.commit("a", "public", "base");
    src.ok(&["switch", "-c", "origin/main"]);
    src.commit("a", "private", "local");
    root.ok(&["clone", "src", "copy"]);
    let copy = desk(&s, "copy", BOB);
    copy.ok(&["switch", "main"]);
    assert_eq!(copy.read("a"), "public");
    assert!(copy.ok(&["status", "-sb"]).contains("main...origin/main"));
    copy.ok(&["push"]);
    src.ok(&["switch", "main"]);
    assert_eq!(src.read("a"), "public");
    copy.ok(&["branch", "explicit", "refs/remotes/origin/main"]);
    assert!(
        copy.ok(&["log", "--oneline", "explicit@{u}"])
            .contains("base")
    );
}

#[test]
fn clone_never_silently_skips_a_legacy_tag_colliding_with_a_branch() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "first", "base");
    ann.ok(&["switch", "--detach", "HEAD"]);
    ann.commit("a", "archive", "archive");
    ann.ok(&["tag", "saved"]);
    ann.ok(&["switch", "main"]);
    ann.ok(&["switch", "-c", "release"]);
    // 0.9.0 allowed a branch to differ from a pre-existing tag only by case.
    fs::rename(
        ann.dir.join(".dvn/tags/saved"),
        ann.dir.join(".dvn/tags/Release"),
    )
    .unwrap();
    let root = desk(&s, "", ANN);
    for args in [
        &["clone", "ann", "copy"][..],
        &["clone", "--bare", "ann", "copy"],
    ] {
        assert_eq!(root.failed(args).0, "name-taken");
        assert!(!s.0.join("copy").exists());
    }
    root.ok(&["clone", "-b", "main", "ann", "copy"]);
    let copy = desk(&s, "copy", BOB);
    copy.ok(&["gc"]);
    assert!(copy.ok(&["show", "Release:a"]).contains("archive"));
}

#[test]
fn push_all_checks_the_remote_even_without_branches() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    assert_eq!(
        ann.failed(&["push", "--all", "unknown"]).0,
        "unknown-remote"
    );
    assert_eq!(
        ann.failed(&["push", "--all", "origin"]).0,
        "unknown-revision"
    );
}

#[test]
fn all_branches_and_all_tags_are_distinct_push_modes() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "one", "base");
    ann.ok(&["tag", "saved"]);
    ann.ok(&["switch", "--detach", "HEAD"]);
    ann.ok(&["branch", "-D", "main"]);
    assert_eq!(
        ann.failed(&["push", "--all", "--tags", "origin"]).0,
        "usage"
    );
}

#[test]
fn push_all_reports_the_selected_remote() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "one", "base");
    ann.ok(&["remote", "rename", "origin", "team"]);
    assert_eq!(ann.end(&["push", "--all"])["remote"], "team");
}

#[test]
fn an_unchanged_tag_list_still_checks_targets_before_publication() {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, false);
    ann.commit("a", "first", "base");
    ann.ok(&["tag", "v1"]);
    ann.commit("a", "second", "tip");
    ann.ok(&["push", "--tags"]);
    let before = hub.read("info/tags");
    let path = hub.dir.join("commits").join(hub.read("tags/v1"));
    let saved = s.0.join("saved-commit");
    fs::rename(&path, &saved).unwrap();
    assert_eq!(hub.failed(&["update-server-info"]).0, "damaged-data");
    assert_eq!(bob.failed(&["fetch"]).0, "damaged-data");
    assert_eq!(hub.read("info/tags"), before);
    fs::rename(saved, path).unwrap();
    hub.ok(&["update-server-info"]);
    bob.ok(&["fetch"]);
    assert!(bob.ok(&["show", "v1:a"]).contains("first"));
}

#[test]
fn an_open_merge_cannot_make_the_stash_index_publishable_by_data_id() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "base", "base");
    ann.write("a", "staged only");
    ann.ok(&["add", "a"]);
    ann.write("a", "work");
    ann.ok(&["stash", "push"]);
    ann.commit("a", "current", "current");
    let index = ann.json(&["log", "stash^2"]).0;
    let rev = format!("data:{}", index[0]["data"].as_str().unwrap());
    assert_eq!(ann.json(&["merge", "stash"]).1, 1);
    assert_eq!(
        ann.failed(&["branch", "publish", &rev]).0,
        "unknown-revision"
    );
    ann.ok(&["stash", "drop"]);
    ann.ok(&["gc"]);
    let held = format!("{}:a", index[0]["id"].as_str().unwrap());
    assert!(ann.ok(&["show", &held]).contains("staged only"));
    ann.ok(&["merge", "--abort"]);
}

#[test]
fn a_deleted_previous_branch_is_not_guessed_from_the_remote() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "base", "base");
    ann.ok(&["switch", "-c", "topic"]);
    ann.commit("a", "remote", "remote");
    ann.ok(&["push", "origin", "topic"]);
    ann.commit("a", "local", "local");
    ann.ok(&["switch", "main"]);
    ann.ok(&["branch", "-D", "topic"]);
    for cmd in ["switch", "checkout"] {
        assert_eq!(ann.failed(&[cmd, "-"]).0, "unknown-revision");
        assert_eq!(ann.read("a"), "base");
    }
    ann.ok(&["switch", "topic"]);
    assert_eq!(ann.read("a"), "remote");
}

fn follow_push_advice(repo: &Desk, branch: &str) {
    let out = repo.run(&["--json", "push", "origin", branch]);
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["error"], "not-fast-forward");
    for step in error["next"].as_array().unwrap() {
        let command = step["command"]
            .as_str()
            .unwrap()
            .strip_prefix("dvn ")
            .unwrap();
        repo.ok(&command.split_whitespace().collect::<Vec<_>>());
    }
    repo.ok(&["push", "origin", branch]);
}

#[test]
fn push_advice_merges_the_remote_even_when_a_local_branch_shadows_it() {
    let s = Sandbox::new();
    let root = desk(&s, "", ANN);
    root.ok(&["init", "src"]);
    let src = desk(&s, "src", ANN);
    src.commit("a", "base", "base");
    src.ok(&["switch", "-c", "origin/main"]);
    src.commit("private", "private", "private");
    root.ok(&["clone", "src", "copy"]);
    let copy = desk(&s, "copy", BOB);
    copy.ok(&["switch", "main"]);
    copy.commit("b", "local", "local");
    src.ok(&["switch", "main"]);
    src.commit("a", "remote", "remote");
    src.ok(&["switch", "origin/main"]);
    follow_push_advice(&copy, "main");
    assert_eq!(copy.read("a"), "remote");
    assert!(!copy.dir.join("private").exists());
}

#[test]
fn push_advice_updates_the_pushed_branch_only() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, false);
    ann.commit("a", "base", "base");
    ann.ok(&["push"]);
    bob.ok(&["pull"]);
    for repo in [&ann, &bob] {
        repo.ok(&["switch", "-c", "topic"]);
    }
    bob.commit("a", "remote", "remote");
    bob.ok(&["push", "origin", "topic"]);
    ann.commit("b", "local", "local");
    ann.ok(&["switch", "main"]);
    let main = ann.ids();
    follow_push_advice(&ann, "topic");
    assert_eq!(ann.read("a"), "remote");
    ann.ok(&["switch", "main"]);
    assert_eq!(ann.ids(), main);
}
