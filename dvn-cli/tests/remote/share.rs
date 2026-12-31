use super::*;

#[test]
fn a_failed_clone_keeps_files_written_during_transfer_or_checkout() {
    for (bare, point) in [
        (false, "clone-named"),
        (true, "clone-named"),
        (false, "clone-fetched"),
    ] {
        let s = Sandbox::new();
        let (hub, ann, _) = shared(&s, false);
        ann.commit("data", "original", "first");
        ann.ok(&["push"]);
        let checkout = point == "clone-fetched";
        if !checkout {
            damage(&hub.dir);
        }
        let root = desk(&s, "", BOB);
        let mut clone = root.command(&["clone", "shared.dvn", "copy"]);
        if bare {
            clone.arg("--bare");
        } else {
            fs::create_dir(s.0.join("copy")).unwrap();
        }
        let child = crate::pause_command(&mut clone, point);
        let copy = desk(&s, "copy", BOB);
        copy.write("data", "independent");
        let out = crate::resume(child);
        assert_eq!(
            out.status.code(),
            Some(if checkout { 3 } else { 4 }),
            "{out:?}"
        );
        assert_eq!(copy.read("data"), "independent");
        if checkout {
            fs::rename(copy.dir.join("data"), copy.dir.join("saved")).unwrap();
            copy.ok(&["pull"]);
            assert_eq!(copy.read("data"), "original");
            assert_eq!(copy.read("saved"), "independent");
            copy.ok(&["fsck"]);
        }
    }
}

#[test]
fn a_failed_transfer_never_sweeps_a_changed_clone_database() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("data", "original", "first");
    ann.ok(&["push"]);
    let (pack, bytes) = damage(&hub.dir);
    let root = desk(&s, "", BOB);
    let cases = [
        ("private", "clone-named", "tmp/keep"),
        ("late", "clone-discard", "tmp/keep"),
        ("backup", "clone-named", "transactions/txn-1-2-3/old-0"),
        ("edited", "clone-named", ".gitignore"),
        ("late-edit", "clone-discard", ".gitignore"),
        ("extra-state", "clone-discard", "states/extra"),
        ("extra-file", "clone-discard", "notes"),
    ];
    for (folder, point, entry) in cases {
        let mut clone = root.command(&["clone", "shared.dvn", folder]);
        let child = crate::pause_command(&mut clone, point);
        let db = s.0.join(folder).join(".dvn");
        let file = db.join(entry);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "independent").unwrap();
        let head = fs::read(db.join("HEAD")).unwrap();
        let out = crate::resume(child);
        assert_eq!(out.status.code(), Some(4), "{out:?}");
        assert!(file.is_file(), "lost {entry}");
        assert_eq!(fs::read(&file).unwrap(), b"independent");
        assert_eq!(fs::read(db.join("HEAD")).unwrap(), head);
        desk(&s, folder, BOB).ok(&["fsck"]);
    }
    // The ordinary failed clone still leaves the name available to retry.
    assert_eq!(root.failed(&["clone", "shared.dvn", "retry"]).1, 4);
    assert!(!s.0.join("retry").exists());
    fs::write(pack, bytes).unwrap();
    root.ok(&["clone", "shared.dvn", "retry"]);
    for name in std::iter::once("retry").chain(cases.map(|(name, _, _)| name)) {
        let copy = desk(&s, name, BOB);
        copy.ok(&["pull"]);
        assert_eq!(copy.read("data"), "original");
        copy.ok(&["fsck"]);
    }
}

#[test]
fn a_clone_that_loses_its_lock_cannot_publish_or_check_out() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    let root = desk(&s, "", BOB);
    let check = |point: &str, folder: &str| {
        let mut clone = root.command(&["clone", "shared.dvn", folder]);
        let child = crate::pause_command(&mut clone, point);
        let copy = desk(&s, folder, BOB);
        let head = copy.read(".dvn/HEAD");
        let newer = crate::replace_lock(&copy.dir);
        let out = crate::resume(child);
        assert_eq!(out.status.code(), Some(3), "{point}: {out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("repository-busy"));
        assert_eq!(copy.read(".dvn/HEAD"), head);
        assert!(!copy.dir.join("data").exists());
        drop(newer);
        copy.ok(&["fsck"]);
    };
    check("clone-named", "unborn");
    ann.commit("data", "original", "first");
    ann.ok(&["push"]);
    for point in [
        "clone-created",
        "clone-named",
        "receive-records",
        "clone-fetched",
    ] {
        check(point, point);
    }
}

#[test]
fn a_failed_clone_leaves_an_empty_replacement_directory_alone() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("data", "original", "first");
    ann.ok(&["push"]);
    damage(&hub.dir);
    let root = desk(&s, "", BOB);
    let mut command = root.command(&["clone", "shared.dvn", "copy"]);
    // The failed transfer has released the lock and removed its metadata.
    let child = crate::pause_command(&mut command, "clone-remove");
    let copy = s.0.join("copy");
    assert!(fs::read_dir(&copy).unwrap().next().is_none());
    fs::rename(&copy, s.0.join("original")).unwrap();
    fs::create_dir(&copy).unwrap();
    let out = crate::resume(child);
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    assert!(fs::read_dir(&copy).unwrap().next().is_none());
    assert!(s.0.join("original").is_dir());
}

#[cfg(unix)]
#[test]
fn bare_initialization_leaves_a_link_to_an_empty_directory_alone() {
    let s = Sandbox::new();
    let root = desk(&s, "", BOB);
    let dir = s.0.join("empty");
    fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink(&dir, s.0.join("copy")).unwrap();
    assert_eq!(
        root.failed(&["init", "--bare", "copy"]).0,
        "destination-exists"
    );
    assert!(fs::read_dir(dir).unwrap().next().is_none());
}

/// The acceptance test of the fourth step of the design.
fn two_people_share_a_repository_by(far: bool) {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, far);
    ann.commit("loans.csv", "id,amount\n1,100\n2,200\n", "first");
    let pushed = ann.end(&["push"]);
    assert_eq!(
        (pushed["change"].as_str(), pushed["commits"].as_u64()),
        (Some("new"), Some(1))
    );
    assert_eq!(bob.end(&["pull"])["merge"], "forward");
    assert_eq!(bob.read("loans.csv"), ann.read("loans.csv"));
    // Both change the same row.
    ann.commit(
        "loans.csv",
        "id,amount\n1,100\n2,300\n",
        "Ann changes row 2",
    );
    bob.commit(
        "loans.csv",
        "id,amount\n1,100\n2,250\n",
        "Bob changes row 2",
    );
    assert_eq!(ann.end(&["push"])["change"], "forward");
    // Bob's push is refused, and nothing moved.
    let before = hub.ids();
    assert_eq!(bob.failed(&["push"]), ("not-fast-forward".into(), 3));
    assert_eq!(hub.ids(), before);
    let status = bob.end(&["status"]);
    assert_eq!(
        (status["upstream"].as_str(), status["ahead"].as_u64()),
        (Some("origin/main"), Some(1))
    );
    // Pull fetches both tips but leaves the decision to Bob.
    assert_eq!(bob.failed(&["pull"]).0, "not-fast-forward");
    assert_eq!(bob.read("loans.csv"), "id,amount\n1,100\n2,250\n");
    let (lines, code) = bob.json(&["merge", "origin/main"]);
    assert_eq!(code, 1);
    let unmerged: Vec<&Value> = lines
        .iter()
        .filter(|line| line["type"] == "unmerged")
        .collect();
    assert_eq!(unmerged.len(), 1);
    assert_eq!(unmerged[0]["path"], "loans.csv");
    assert_eq!(lines.last().unwrap()["merge"], "conflicts");
    assert_eq!(bob.read("loans.csv"), "id,amount\n1,100\n2,250\n");
    let status = bob.end(&["status"]);
    assert_eq!(
        (status["ahead"].as_u64(), status["behind"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(bob.failed(&["push"]), ("not-fast-forward".into(), 3));
    // He settles it, adds it and ends the merge.
    bob.write("loans.csv", "id,amount\n1,100\n2,275\n");
    bob.ok(&["add", "loans.csv"]);
    bob.ok(&["merge", "--continue"]);
    assert_eq!(bob.end(&["push"])["change"], "forward");
    assert_eq!(ann.end(&["pull"])["merge"], "forward");
    // Both hold the same file and see the same log with the same commit IDs.
    assert_eq!(ann.read("loans.csv"), "id,amount\n1,100\n2,275\n");
    assert_eq!(ann.read("loans.csv"), bob.read("loans.csv"));
    assert_eq!(ann.ok(&["log"]), bob.ok(&["log"]));
    assert_eq!(ann.ids().len(), 4);
    assert_eq!(ann.ids(), bob.ids());
    assert_eq!(ann.ids(), hub.ids());
    for person in [&ann, &bob] {
        let status = person.end(&["status"]);
        assert_eq!(status["clean"], true);
        assert_eq!(
            (status["ahead"].as_u64(), status["behind"].as_u64()),
            (Some(0), Some(0))
        );
        person.ok(&["fsck"]);
    }
    hub.ok(&["fsck"]);
    // Nothing is left to bring or to send.
    assert_eq!(ann.end(&["fetch"])["commits"], 0);
    assert_eq!(bob.end(&["push"])["change"], "same");
}

/// A fetch, a push and a clone that stop at any point leave both repositories whole, and
/// the same command again completes them.
fn a_copy_that_is_interrupted_harms_nothing_by(far: bool) {
    let fetch = [
        "receive-chunks",
        "receive-records",
        "before-head",
        "after-head",
        "fetch-tags",
    ];
    for point in fetch {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, far);
        ann.commit("big.csv", &big(1), "first");
        ann.ok(&["push"]);
        bob.ok(&["pull"]);
        ann.commit("big.csv", &big(2), "second");
        ann.ok(&["tag", "v2"]);
        ann.ok(&["push", "--tags"]);
        let before = bob.ids();
        bob.crash(&["fetch"], point);
        assert_eq!(bob.ids(), before, "{point}");
        assert_eq!(bob.read("big.csv"), big(1), "{point}");
        bob.ok(&["fsck"]);
        bob.ok(&["gc"]);
        hub.ok(&["fsck"]);
        bob.ok(&["fetch"]);
        assert!(bob.ok(&["tag"]).contains("v2"), "{point}");
        assert_eq!(bob.end(&["status"])["behind"], 1, "{point}");
        bob.ok(&["pull"]);
        assert_eq!(bob.read("big.csv"), big(2), "{point}");
        assert_eq!(bob.ids(), ann.ids(), "{point}");
        bob.ok(&["fsck"]);
    }
    let push = [
        "receive-chunks",
        "receive-records",
        "before-head",
        "after-head",
        "push-tags",
        "push-noted",
    ];
    for point in push {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, far);
        ann.commit("big.csv", &big(1), "first");
        ann.ok(&["push"]);
        ann.commit("big.csv", &big(2), "second");
        ann.ok(&["tag", "v2"]);
        let before = hub.ids();
        // On another machine it is the program there that receives, and ends.
        let there = far && point != "push-noted";
        ann.stopped(&["push", "--tags"], point, if there { 5 } else { 86 });
        let moved = !matches!(point, "receive-chunks" | "receive-records" | "before-head");
        assert_eq!(hub.ids() != before, moved, "{point}");
        hub.ok(&["fsck"]);
        ann.ok(&["fsck"]);
        // Whoever comes meanwhile gets a whole history, the old one or the new one.
        bob.ok(&["pull"]);
        assert_eq!(
            bob.read("big.csv"),
            big(if moved { 2 } else { 1 }),
            "{point}"
        );
        bob.ok(&["fsck"]);
        hub.ok(&["gc"]);
        ann.ok(&["push", "--tags"]);
        assert_eq!(hub.ids(), ann.ids(), "{point}");
        assert!(hub.ok(&["tag"]).contains("v2"), "{point}");
        assert_eq!(ann.end(&["status"])["ahead"], 0, "{point}");
        hub.ok(&["fsck"]);
        bob.ok(&["pull"]);
        assert_eq!(bob.read("big.csv"), big(2), "{point}");
    }
    for point in [
        "clone-named",
        "receive-chunks",
        "receive-records",
        "clone-fetched",
    ] {
        let s = Sandbox::new();
        let (hub, ann, _) = shared(&s, far);
        ann.commit("big.csv", &big(1), "first");
        ann.ok(&["push"]);
        let root = desk(&s, "", BOB);
        root.crash(&["clone", &at(&s, "shared.dvn", far), "late"], point);
        hub.ok(&["fsck"]);
        // What is there is a repository that knows where it comes from.
        let late = desk(&s, "late", BOB);
        late.ok(&["fsck"]);
        late.ok(&["pull"]);
        assert_eq!(late.read("big.csv"), big(1), "{point}");
        assert_eq!(late.ids(), ann.ids(), "{point}");
        assert_eq!(late.end(&["status"])["upstream"], "origin/main", "{point}");
        late.ok(&["fsck"]);
    }
}

/// What a push is refused for, and what moves a branch all the same.
fn a_push_moves_a_branch_only_forward_by(far: bool) {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, far);
    ann.commit("a.csv", "k\n1\n", "first");
    ann.ok(&["push"]);
    bob.ok(&["pull"]);
    // A branch that working files are on does not move under them.
    let root = desk(&s, "", BOB);
    root.ok(&["clone", &at(&s, "ann", far), "carol"]);
    let carol = desk(&s, "carol", BOB);
    carol.commit("a.csv", "k\n2\n", "carol");
    assert_eq!(carol.failed(&["push"]), ("branch-in-use".into(), 3));
    assert_eq!(ann.read("a.csv"), "k\n1\n");
    assert_eq!(ann.ids().len(), 1);
    // Another branch of the same repository does.
    carol.ok(&["switch", "-c", "side"]);
    assert_eq!(carol.failed(&["push"]), ("no-upstream".into(), 2));
    let pushed = carol.end(&["push", "-u", "origin", "side"]);
    assert_eq!(
        (pushed["change"].as_str(), pushed["follows"].as_bool()),
        (Some("new"), Some(true))
    );
    assert!(ann.ok(&["branch"]).contains("side"));
    assert_eq!(ann.end(&["status"])["clean"], true);
    assert_eq!(carol.end(&["status"])["upstream"], "origin/side");
    carol.commit("a.csv", "k\n3\n", "carol again");
    assert_eq!(carol.end(&["push"])["change"], "forward");
    assert_eq!(
        carol.failed(&["push", "--delete", "origin", "main"]),
        ("branch-in-use".into(), 3)
    );
    assert_eq!(
        carol.end(&["push", "--delete", "origin", "side"])["change"],
        "deleted"
    );
    assert!(!ann.ok(&["branch"]).contains("side"));
    assert!(!carol.ok(&["branch", "-a"]).contains("origin/side"));
    assert_eq!(carol.end(&["status"]).get("upstream"), None);
    assert_eq!(
        carol.failed(&["push", "--delete", "origin", "side"]),
        ("unknown-revision".into(), 2)
    );
    // Commits that are not here are dropped only by force.
    ann.commit("a.csv", "k\nann\n", "ann");
    ann.ok(&["push"]);
    bob.commit("a.csv", "k\nbob\n", "bob");
    assert_eq!(bob.failed(&["push"]), ("not-fast-forward".into(), 3));
    assert_eq!(bob.failed(&["pull", "--ff-only"]).1, 3);
    assert_eq!(bob.read("a.csv"), "k\nbob\n");
    assert_eq!(bob.end(&["push", "--force"])["change"], "forced");
    assert_eq!(hub.ids(), bob.ids());
    let fetched = ann.json(&["fetch"]).0;
    assert_eq!(fetched[0]["change"], "forced");
    hub.ok(&["fsck"]);
    // A tag that is there with another commit stays, unless by force.
    ann.ok(&["tag", "v1"]);
    bob.ok(&["tag", "v1"]);
    bob.ok(&["tag", "only-bob"]);
    assert_eq!(bob.end(&["push", "--tags"])["tags"], 2);
    assert_eq!(
        ann.failed(&["push", "--tags", "origin", "main"]),
        ("not-fast-forward".into(), 3)
    );
    // A fetch brings the tags of the commits that are there, and replaces none.
    let tags = ann.json(&["fetch"]).0;
    assert_eq!(tags.iter().filter(|line| line["type"] == "tag").count(), 1);
    assert!(ann.ok(&["tag"]).contains("only-bob"));
    ann.ok(&["switch", "-c", "mine"]);
    assert_eq!(
        ann.failed(&["push", "--tags", "-u", "origin", "mine"]),
        ("tag-exists".into(), 3)
    );
    assert!(!hub.ok(&["branch"]).contains("mine"));
    let forced = ann.end(&["push", "--tags", "--force", "-u", "origin", "mine"]);
    assert_eq!(forced["tags"], 1);
    let tags = bob.json(&["fetch"]).0;
    assert!(tags.iter().all(|line| line["type"] != "tag"));
    // The repository itself is no remote of itself.
    bob.ok(&["remote", "add", "me", "."]);
    assert_eq!(bob.failed(&["fetch", "me"]).1, 2);
}

/// Repositories that cut or store files differently hold other records for the same
/// file, so they exchange nothing. A clone is made like its source.
fn only_repositories_of_one_kind_exchange_commits_by(far: bool) {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, far);
    ann.commit("a.csv", "k\n1\n", "first");
    ann.ok(&["push"]);
    let root = desk(&s, "", BOB);
    for (name, options) in [
        ("fixed", &["--profile", "fixed"][..]),
        ("raw", &["--storage", "raw"]),
    ] {
        root.ok(&[&["init"], options, &[name]].concat());
        let other = desk(&s, name, BOB);
        let hub = match far {
            true => at(&s, "shared.dvn", far),
            false => "../shared.dvn".to_string(),
        };
        other.ok(&["remote", "add", "origin", &hub]);
        assert_eq!(other.failed(&["fetch"]), ("other-format".into(), 2));
        assert_eq!(
            other.failed(&["pull", "origin", "main"]),
            ("other-format".into(), 2)
        );
        other.commit("b.csv", "k\n2\n", "theirs");
        assert_eq!(
            other.failed(&["push", "-u", "origin", "main"]),
            ("other-format".into(), 2)
        );
        other.ok(&["fsck"]);
        // A clone of it is of its kind.
        let copy = format!("{name}-copy");
        root.ok(&["clone", &at(&s, name, far), &copy]);
        let lines = |dir: &str| -> Vec<String> {
            let header = fs::read_to_string(s.0.join(dir).join(".dvn/FORMAT")).unwrap();
            let kind = |line: &str| line.replace(",notes-v1", "").replace(",refs-v1", "");
            header.lines().map(kind).collect()
        };
        assert_eq!(lines(&copy), lines(name));
        assert_eq!(desk(&s, &copy, BOB).read("b.csv"), "k\n2\n");
    }
}

/// A clone gets only the file record of a forgotten version. Up to the first
/// possible Gear cut that record still gives the public ID.
fn citations_of_short_forgotten_files_by(far: bool) {
    let s = Sandbox::new();
    let root = desk(&s, "", ANN);
    root.ok(&["init", "--profile", "fixed", "ann"]);
    let ann = desk(&s, "ann", ANN);
    for size in [0, 1, 65535, 65536, 65537] {
        ann.commit("data", &"a".repeat(size), &size.to_string());
    }
    ann.commit("data", "kept", "last");
    let (before, _) = ann.json(&["log"]);
    ann.ok(&["forget", "--force", "data"]);
    ann.ok(&["gc"]);
    root.ok(&["clone", &at(&s, "ann", far), "bob"]);
    let bob = desk(&s, "bob", BOB);
    bob.ok(&["gc"]);
    bob.ok(&["fsck"]);
    assert_eq!(bob.read("data"), "kept");
    let (after, _) = bob.json(&["log"]);
    // A larger file might have been cut in two. There is no way to tell here.
    assert_ne!(before[1]["data"], after[1]["data"]);
    assert_eq!(after[1]["data_profile"], "fixed");
    assert!(
        bob.ok(&["log"])
            .contains("(fixed profile, content forgotten)")
    );
    assert_eq!(ann.json(&["log"]).0[1]["data"], before[1]["data"]);
    let fixed = format!("data:{}", after[1]["data"].as_str().unwrap());
    for option in [None, Some("--stat"), Some("--bytes")] {
        for (a, b, fallback, known) in [
            (fixed.as_str(), "HEAD", "old_id_profile", "new_id_profile"),
            ("HEAD", fixed.as_str(), "new_id_profile", "old_id_profile"),
        ] {
            let mut args = vec!["diff", a, b];
            args.extend(option);
            let (lines, code) = bob.json(&args);
            assert_eq!(code, 0, "{args:?}");
            assert_eq!(lines[0][fallback], "fixed", "{args:?}");
            assert!(lines[0].get(known).is_none());
        }
    }
    for n in 2..=5 {
        assert!(after[n].get("data_profile").is_none());
        assert_eq!(
            after[n]["data"], before[n]["data"],
            "{}",
            before[n]["message"]
        );
        let rev = format!("data:{}", before[n]["data"].as_str().unwrap());
        let diff = |who: &Desk| who.json(&["diff", &rev, "HEAD"]).0;
        assert_eq!(diff(&bob), diff(&ann));
        assert_eq!(bob.failed(&["checkout", &rev, "--", "data"]).0, "forgotten");
    }
}

/// Content that `dvn forget` took out does not come back, and what one repository has
/// forgotten, a clone of it never gets.
fn forgotten_content_stays_forgotten_by(far: bool) {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, far);
    ann.commit("big.csv", &big(1), "first");
    ann.commit("big.csv", &big(2), "second");
    ann.ok(&["push"]);
    bob.ok(&["pull"]);
    let first = ann.ids()[1].clone();
    // Bob destroys the first version. A fetch of the same commits brings nothing.
    bob.ok(&["forget", "--force", "big.csv"]);
    assert_eq!(
        bob.failed(&["checkout", &first, "--", "big.csv"]).0,
        "forgotten"
    );
    assert_eq!(bob.end(&["fetch"])["chunks"], 0);
    // Ann commits that content again. Its commit comes, and its content does not.
    ann.commit("big.csv", &big(1), "the first again");
    ann.ok(&["push"]);
    let fetched = bob.end(&["fetch"]);
    assert_eq!(
        (fetched["commits"].as_u64(), fetched["kept_out"].as_u64()),
        (Some(1), Some(1))
    );
    assert_eq!(fetched["chunks"], 0);
    assert_eq!(bob.failed(&["pull"]).0, "forgotten");
    // No branch here names it either: what a branch names counts as held.
    assert_eq!(
        bob.failed(&["branch", "theirs", "origin/main"]).0,
        "forgotten"
    );
    assert_eq!(bob.failed(&["branch", "old", &first]).0, "forgotten");
    assert_eq!(
        bob.failed(&["reset", "--soft", "origin/main"]).0,
        "forgotten"
    );
    assert_eq!(bob.failed(&["reset", "origin/main"]).0, "forgotten");
    assert_eq!(
        bob.failed(&["switch", "--detach", "origin/main"]).0,
        "forgotten"
    );
    assert_eq!(bob.read("big.csv"), big(2));
    assert_eq!(bob.end(&["status"])["clean"], true);
    bob.ok(&["fsck"]);
    // A clone of a repository that has forgotten gets the commits without that content.
    ann.commit("big.csv", &big(3), "third");
    ann.ok(&["forget", "--force", "big.csv"]);
    let root = desk(&s, "", BOB);
    let cloned = root.end(&["clone", &at(&s, "ann", far), "dan"]);
    assert!(cloned["forgotten"].as_u64() >= Some(1));
    let dan = desk(&s, "dan", BOB);
    assert_eq!(dan.read("big.csv"), big(3));
    assert_eq!(dan.ids(), ann.ids());
    assert_eq!(
        dan.failed(&["checkout", &first, "--", "big.csv"]).0,
        "forgotten"
    );
    dan.ok(&["fsck"]);
    // The shared repository forgets, and a branch that holds the content again brings
    // it back whole: what a branch names is never forgotten.
    ann.ok(&["push"]);
    hub.ok(&["forget", "--force", "big.csv"]);
    hub.ok(&["gc"]);
    ann.commit("big.csv", &big(2), "the second again");
    ann.ok(&["push"]);
    hub.ok(&["fsck"]);
    root.ok(&["clone", &at(&s, "shared.dvn", far), "eve"]);
    let eve = desk(&s, "eve", BOB);
    assert_eq!(eve.read("big.csv"), big(2));
    assert_eq!(
        eve.failed(&["checkout", &first, "--", "big.csv"]).0,
        "forgotten"
    );
    eve.ok(&["fsck"]);
}

/// A version that is stored as a difference from the one before arrives whole, whether
/// the receiver has what it builds on, gets it in the same copy, or never gets it.
fn a_small_change_to_a_large_file_travels_by(far: bool) {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, far);
    let first = big(1);
    let second = first.replace("\n30000,", "\n30000,0");
    let third = second.replace("\n100,", "\n100,0");
    assert!(first != second && second != third);
    ann.commit("big.csv", &first, "first");
    ann.ok(&["push"]);
    bob.ok(&["pull"]);
    ann.commit("big.csv", &second, "second");
    ann.commit("big.csv", &third, "third");
    ann.ok(&["push"]);
    // Bob has the first version, and gets the others on top of it.
    let pulled = bob.end(&["pull"]);
    assert!(pulled["bytes"].as_u64().unwrap() < first.len() as u64 / 2);
    assert_eq!(bob.read("big.csv"), third);
    bob.ok(&["fsck"]);
    // A clone gets all three in one copy.
    let root = desk(&s, "", BOB);
    root.ok(&["clone", &at(&s, "shared.dvn", far), "carol"]);
    let carol = desk(&s, "carol", BOB);
    assert_eq!(carol.read("big.csv"), third);
    carol.ok(&["checkout", "HEAD~2", "--", "big.csv"]);
    assert_eq!(carol.read("big.csv"), first);
    carol.ok(&["fsck"]);
    // Ann forgets the two older ones, and a clone of hers has the third alone.
    ann.ok(&["forget", "--force", "big.csv"]);
    root.ok(&["clone", &at(&s, "ann", far), "dan"]);
    let dan = desk(&s, "dan", BOB);
    assert_eq!(dan.read("big.csv"), third);
    assert_eq!(
        dan.failed(&["checkout", "HEAD~1", "--", "big.csv"]).0,
        "forgotten"
    );
    dan.ok(&["fsck"]);
    hub.ok(&["fsck"]);
}

/// Each of these holds between two folders and between two machines alike.
macro_rules! near_and_far {
    ($($near:ident, $far:ident, $by:ident;)*) => {$(
        #[test]
        fn $near() {
            $by(false)
        }
        #[test]
        fn $far() {
            $by(true)
        }
    )*};
}
near_and_far! {
    two_people_share_a_repository, two_people_share_a_repository_on_another_machine,
        two_people_share_a_repository_by;
    a_copy_that_is_interrupted_harms_nothing, a_copy_from_another_machine_that_is_interrupted_harms_nothing,
        a_copy_that_is_interrupted_harms_nothing_by;
    a_push_moves_a_branch_only_forward, a_push_to_another_machine_moves_a_branch_only_forward,
        a_push_moves_a_branch_only_forward_by;
    only_repositories_of_one_kind_exchange_commits, only_repositories_of_one_kind_exchange_commits_between_machines,
        only_repositories_of_one_kind_exchange_commits_by;
    forgotten_content_stays_forgotten, forgotten_content_stays_forgotten_on_another_machine,
        forgotten_content_stays_forgotten_by;
    citations_of_short_forgotten_files, citations_of_short_forgotten_files_on_another_machine,
        citations_of_short_forgotten_files_by;
    a_small_change_to_a_large_file_travels, a_small_change_to_a_large_file_travels_between_machines,
        a_small_change_to_a_large_file_travels_by;
}
