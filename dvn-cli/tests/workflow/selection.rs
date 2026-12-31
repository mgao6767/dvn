use super::*;

#[test]
fn tag_creation_rejects_revision_ranges_without_hiding_old_tags() {
    let s = two_versions();
    assert!(!s.run(&["tag", "a..b"]).status.success());
    s.ok(&["tag", "saved"]);
    fs::rename(s.0.join(".dvn/tags/saved"), s.0.join(".dvn/tags/a..b")).unwrap();
    assert!(s.ok(&["tag"]).contains("a..b"));
    s.ok(&["fsck"]);
    s.ok(&["tag", "-d", "a..b"]);
}

#[test]
fn a_short_branch_name_cannot_masquerade_as_a_full_reference() {
    let s = two_versions();
    assert!(
        !s.run(&["branch", "refs/heads/main", "HEAD~1"])
            .status
            .success()
    );
    assert!(
        !s.run(&["switch", "-c", "refs/remotes/origin/main"])
            .status
            .success()
    );
    assert_eq!(
        s.ok(&["log", "--oneline", "refs/heads/main"]),
        s.ok(&["log", "--oneline", "main"])
    );
    s.ok(&["branch", "Refs/heads/main"]);
    assert!(
        !s.run(&["branch", "-m", "Refs/heads/main", "refs/heads/main"])
            .status
            .success()
    );
}

#[test]
fn a_negation_cannot_reinclude_a_file_below_an_ignored_directory() {
    for nested in [false, true] {
        let s = two_versions();
        fs::create_dir(s.0.join("private")).unwrap();
        s.write("private/keep.csv", b"private");
        if nested {
            s.write(".dvnignore", b"private/\n");
            s.write("private/.dvnignore", b"!keep.csv\n");
        } else {
            s.write(".dvnignore", b"private/\n!private/keep.csv\n");
        }
        assert!(!s.run(&["add", "private/keep.csv"]).status.success());
        s.ok(&["add", "."]);
        assert!(!s.ok(&["status", "-s"]).contains("keep.csv"));
        s.ok(&["add", "-f", "private/keep.csv"]);
        assert!(s.ok(&["status", "-s"]).contains("keep.csv"));
    }
}

#[test]
fn stash_patterns_match_staged_deletions_even_without_a_working_file() {
    let s = two_versions();
    s.ok(&["rm", "a"]);
    s.write("b", b"other");
    s.ok(&["stash", "push", "--", "a*"]);
    assert_eq!(s.read("a"), b"updated");
    assert_eq!(s.read("b"), b"other");
    s.ok(&["stash", "pop", "--index"]);
    assert!(!s.0.join("a").exists());
    assert!(s.ok(&["status", "-s"]).contains("D  a"));
}

#[test]
fn previous_checkout_handles_the_longest_branch_names() {
    let s = two_versions();
    let name = format!("{}/{}", "a".repeat(100), "b".repeat(99));
    s.ok(&["switch", "-c", &name, "HEAD~1"]);
    s.ok(&["switch", "main"]);
    assert_eq!(
        s.ok(&["log", "--oneline", "@{-1}"]),
        s.ok(&["log", "--oneline", &name])
    );
    s.ok(&["switch", "-"]);
    assert_eq!(s.read("a"), b"a");
    assert!(s.ok(&["status", "-sb"]).contains(&name));
    s.ok(&["fsck"]);
}

#[test]
fn a_truncated_previous_checkout_does_not_select_an_older_branch() {
    let s = two_versions();
    s.ok(&["switch", "-c", "topic", "HEAD~1"]);
    s.ok(&["switch", "main"]);
    let path = s.0.join(".dvn/logs/HEAD");
    let log = fs::read_to_string(&path).unwrap();
    let (earlier, _) = log.rsplit_once("checkout: moving from ").unwrap();
    fs::write(
        path,
        format!("{earlier}checkout: moving from {}\n", "a".repeat(128)),
    )
    .unwrap();
    assert!(!s.run(&["switch", "-"]).status.success());
    assert_eq!(
        s.ok(&["log", "--oneline", "@{-2}"]),
        s.ok(&["log", "--oneline", "main"])
    );
}

#[test]
fn data_revision_selects_the_newest_matching_commit_across_branches() {
    let s = two_versions();
    let log = s.ok(&["--json", "log"]);
    let row: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    let id = row["data"].as_str().unwrap();
    s.ok(&["switch", "-c", "later"]);
    s.write("a", b"middle");
    s.ok(&["commit", "-a", "-m", "middle"]);
    s.write("a", b"updated");
    s.ok(&["commit", "-a", "-m", "restored"]);
    s.ok(&["switch", "main"]);
    for key in [id, &id[..12]] {
        let rev = format!("data:{key}");
        assert_eq!(
            s.ok(&["log", "--oneline", &rev]),
            s.ok(&["log", "--oneline", "later"])
        );
    }
}

#[test]
fn qualified_tags_remain_available_when_special_revisions_exist() {
    let s = two_versions();
    for name in ["stash", "ORIG_HEAD"] {
        s.ok(&["tag", name, "HEAD~1"]);
    }
    s.write("a", b"draft");
    s.ok(&["stash", "push"]);
    s.ok(&["reset", "--hard", "HEAD~1"]);
    for name in ["stash", "ORIG_HEAD"] {
        assert_eq!(
            s.ok(&["log", "--oneline", &format!("refs/tags/{name}")]),
            s.ok(&["log", "--oneline", "HEAD"])
        );
    }
    assert!(s.ok(&["log", "--oneline", "stash"]).contains("WIP"));
    assert!(s.ok(&["log", "--oneline", "ORIG_HEAD"]).contains("second"));
}

#[test]
fn a_legacy_range_tag_has_the_same_meaning_in_log_show_and_diff() {
    let s = two_versions();
    s.ok(&["branch", "begin", "HEAD~1"]);
    s.ok(&["branch", "end"]);
    s.ok(&["tag", "saved", "begin"]);
    fs::rename(
        s.0.join(".dvn/tags/saved"),
        s.0.join(".dvn/tags/begin..end"),
    )
    .unwrap();
    for rev in ["begin..end", "refs/tags/begin..end"] {
        for args in [&["log", "--oneline"][..], &["diff"]] {
            assert_eq!(
                s.ok(&[args, &[rev]].concat()),
                s.ok(&[args, &["begin"]].concat())
            );
        }
        assert!(!s.ok(&["show", &format!("{rev}:a")]).contains("updated"));
    }
    assert!(
        s.ok(&["log", "--oneline", "refs/heads/begin..refs/heads/end"])
            .contains("second")
    );
}

#[test]
fn a_previous_branch_is_not_resolved_again_as_a_stash() {
    for args in [
        &["switch", "-c", "publish", "-"][..],
        &["switch", "--detach", "-"],
    ] {
        let s = two_versions();
        s.ok(&["switch", "-c", "stash", "HEAD~1"]);
        s.ok(&["switch", "main"]);
        s.write("a", b"private");
        s.ok(&["stash", "push"]);
        s.ok(args);
        assert_eq!(s.read("a"), b"a");
        assert!(!s.ok(&["log", "--oneline"]).contains("WIP"));
    }
}

#[test]
fn checkout_can_start_a_branch_at_the_previous_checkout() {
    let s = two_versions();
    s.ok(&["switch", "--detach", "HEAD~1"]);
    s.ok(&["switch", "main"]);
    s.ok(&["checkout", "-b", "copy", "-"]);
    assert_eq!(s.read("a"), b"a");
    assert!(s.ok(&["status", "-sb"]).contains("copy"));
}

#[test]
fn a_failed_reachability_check_cannot_move_head() {
    for args in [&["reset", "--hard", "HEAD~1"][..], &["switch", "main"]] {
        let s = two_versions();
        s.ok(&["switch", "-c", "side"]);
        s.write("a", b"missing");
        s.ok(&["commit", "-a", "-m", "missing"]);
        let log = s.ok(&["--json", "log"]);
        let row: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        let path = s.0.join(".dvn/commits").join(row["id"].as_str().unwrap());
        s.write("a", b"tip");
        s.ok(&["commit", "-a", "-m", "side"]);
        s.ok(&["switch", "main"]);
        if args[0] == "switch" {
            s.ok(&["switch", "--detach", "HEAD~1"]);
        }
        s.write("a", b"current");
        s.ok(&["commit", "-a", "-m", "current"]);
        let head = s.read(".dvn/HEAD");
        let log = s.read(".dvn/logs/HEAD");
        fs::rename(path, s.0.join("held")).unwrap();
        assert_eq!(s.run(args).status.code(), Some(4));
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(s.read(".dvn/logs/HEAD"), log);
        assert_eq!(s.read("a"), b"current");
    }
}
