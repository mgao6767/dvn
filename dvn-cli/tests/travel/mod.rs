//! Versions on their way from one repository to another: in a bundle, and through a folder
//! that both reach.
//!
//! Whatever happens on the way, these things hold:
//!
//! - What arrives is whole: `dvn verify` passes, and every file comes back byte for byte.
//! - A folder that takes versions can always be read, also while somebody sends to it, and
//!   after a sending that was stopped at any point.
//! - Content that `dvn forget` took out does not come back.
use super::{A1, A2, B2, Folder, World, commands, project};
use serde_json::Value;
use std::{fs, path::Path, thread};

/// Bytes that do not pack, so that they lie in a repository as they are.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 24) as u8
    };
    (0..len).map(|_| next()).collect()
}
/// A file of some chunks that differs from the others of its kind in 64 bytes: its mark.
fn version(n: u64) -> (Vec<u8>, Vec<u8>) {
    let mut file = noise(7, 2_000_000);
    let mark = noise(100 + n, 64);
    file[1_000_000..1_000_064].copy_from_slice(&mark);
    (file, mark)
}
/// Whether any file below this folder holds these bytes.
fn holds(dir: &Path, mark: &[u8]) -> bool {
    fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => holds(&path, mark),
            false => fs::read(&path)
                .unwrap()
                .windows(mark.len())
                .any(|window| window == mark),
        }
    })
}
/// A table of text with these rows, and with one more column if asked.
fn table(rows: std::ops::Range<u64>, wide: bool) -> String {
    let mut text = String::from(if wide { "id,x,y,z\n" } else { "id,x,y\n" });
    for row in rows {
        let x = row.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 20;
        let y = row.wrapping_mul(0xBF58_476D_1CE4_E5B9) >> 40;
        text += &match wide {
            true => format!("{row},{x},{y},{}\n", x % 97),
            false => format!("{row},{x},{y}\n"),
        }
    }
    text
}
fn put(p: &Folder, path: &str, bytes: &[u8]) {
    let path = p.dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap()
}
/// A repository without Git that has these versions of `data/a.bin`, one commit each.
fn with_versions(w: &World, name: &str, versions: &[u64]) -> Folder {
    let p = w.folder(name);
    p.ok(&["init"]);
    for (n, v) in versions.iter().enumerate() {
        put(&p, "data/a.bin", &version(*v).0);
        if n == 0 {
            p.ok(&["add", "data"]);
        }
        p.ok(&["commit", "-m", &format!("version {v}")]);
    }
    p
}
fn empty(w: &World, name: &str) -> Folder {
    let p = w.folder(name);
    p.ok(&["init"]);
    p
}
fn end(p: &Folder, args: &[&str]) -> Value {
    p.json(args).pop().unwrap()
}
/// A file as a commit has it, or the name of the error.
fn out_of(p: &Folder, rev: &str, path: &str) -> Result<Vec<u8>, String> {
    let answer = p.run(&["--json", "checkout", rev, "--output", "out.tmp", "--", path]);
    match answer.code {
        Some(0) => {
            let bytes = fs::read(p.dir.join("out.tmp")).unwrap();
            fs::remove_file(p.dir.join("out.tmp")).unwrap();
            Ok(bytes)
        }
        _ => Err(super::error_of(&answer)["error"]
            .as_str()
            .unwrap()
            .to_string()),
    }
}
/// The versions of `data/a.bin` that the commits of a repository give back.
fn versions_here(p: &Folder) -> Vec<Vec<u8>> {
    let commits = p.commits();
    let revs = (0..commits).map(|n| format!("HEAD~{n}"));
    let mut all: Vec<Vec<u8>> = revs
        .filter_map(|rev| out_of(p, &rev, "data/a.bin").ok())
        .collect();
    all.sort();
    all.dedup();
    all
}
fn sorted(mut all: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    all.sort();
    all
}

#[test]
fn two_clones_exchange_versions_by_bundle_and_then_by_folder() {
    let w = World::new();
    let p = project(&w);
    let sent = end(&p, &["bundle", "--output", "../all.dvnb"]);
    assert_eq!(sent["versions"], 1, "{sent}");

    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    c.ok(&["git", "on"]);
    // The lock names data that is not here, and the error says how it comes.
    let error = c.refused(&["checkout", "--lock"], "not-held");
    assert_eq!(commands(&error)[0], "dvn import FILE", "{error}");
    let taken = end(&c, &["import", "../all.dvnb"]);
    assert_eq!(
        (&taken["versions"], &taken["files"]),
        (&1.into(), &2.into()),
        "{taken}"
    );
    c.ok(&["checkout", "--lock"]);
    c.settled();
    assert_eq!(c.data(), p.data());
    // Again, nothing comes.
    assert_eq!(end(&c, &["import", "../all.dvnb"])["versions"], 0);

    // The next version, without what the clone has.
    p.write("data/a.csv", A2);
    p.save("second");
    p.ok(&["bundle", "--since", "HEAD~1", "--output", "../new.dvnb"]);
    c.git(&["pull", "-q"]);
    assert_eq!(c.read("data/a.csv"), A1, "nothing brought the data yet");
    assert_eq!(end(&c, &["import", "../new.dvnb"])["versions"], 1);
    c.ok(&["checkout", "--lock"]);
    c.settled();
    assert_eq!(c.data(), p.data());

    // From here on through a folder. With it, the data follows `git pull` by itself.
    p.ok(&["remote", "add", "shared", "../remote"]);
    c.ok(&["remote", "add", "shared", "../remote"]);
    c.write("data/b.csv", B2);
    c.save("third");
    let sent = end(&c, &["push"]);
    assert_eq!(sent["versions"], 3, "{sent}");
    p.git(&["pull", "-q", "--ff-only", "../clone", "main"]);
    p.settled();
    assert_eq!(p.read("data/b.csv"), B2);
    assert_eq!(p.data(), c.data());
    // Each has all that the other has, and the folder as well.
    assert_eq!(end(&p, &["push"])["versions"], 0);
    assert_eq!(end(&c, &["fetch"])["versions"], 0);
    assert_eq!(end(&p, &["fetch"])["versions"], 0);
    for one in [&p, &c] {
        one.ok(&["verify"]);
        one.settled();
    }
    // The log says where a version comes from.
    let log = p.json(&["log"]);
    let third = log.iter().find(|line| line["message"] == "third").unwrap();
    assert!(
        third["from"].is_string() && third["made"].is_string(),
        "{third}"
    );
}

#[test]
fn the_data_follows_a_pull_through_a_remote() {
    let w = World::new();
    let p = project(&w);
    p.ok(&["remote", "add", "shared", "../remote"]);
    p.ok(&["push"]);
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    c.ok(&["git", "on"]);
    c.ok(&["remote", "add", "shared", "../remote"]);
    // With a remote, the error names it.
    let error = c.refused(&["checkout", "--lock"], "not-held");
    assert_eq!(commands(&error)[0], "dvn fetch", "{error}");
    // The fetch says that the files of the lock can be put in place now.
    let fetched = c.ok(&["fetch"]);
    assert!(
        fetched.out.contains("dvn checkout --lock"),
        "{}",
        fetched.all
    );
    c.ok(&["checkout", "--lock"]);
    c.settled();
    assert_eq!(end(&c, &["fetch"])["behind_lock"], 0);
    for (n, text) in [A2, A1, B2].into_iter().enumerate() {
        p.write("data/a.csv", text);
        p.save(&format!("change {n}"));
        p.ok(&["push"]);
        // No other step than the pull.
        c.git(&["pull", "-q"]);
        c.settled();
        assert_eq!(c.data(), p.data());
    }
    // A version that was not pushed cannot follow, and nothing is lost.
    p.write("data/a.csv", "loan,rate\n9,9\n");
    p.save("not pushed");
    c.git(&["pull", "-q"]);
    assert_eq!(c.read("data/a.csv"), B2);
    assert_eq!(c.states()["data/a.csv"], "other");
    p.ok(&["push"]);
    c.ok(&["fetch"]);
    c.ok(&["checkout", "--lock"]);
    c.settled();
    c.ok(&["verify"]);
}

#[test]
fn a_bundle_that_leaves_out_what_is_there_is_small_and_needs_it() {
    let w = World::new();
    let a = empty(&w, "a");
    a.write("t.csv", &table(0..60_000, false));
    a.ok(&["add", "t.csv"]);
    a.ok(&["commit", "-m", "first"]);
    // Rows go and come, and then every row gets a column: what researchers do.
    let second = table(0..61_000, false).replace("\n500,", "\n500000,");
    a.write("t.csv", &second);
    a.ok(&["commit", "-m", "rows"]);
    let third = table(0..61_000, true);
    a.write("t.csv", &third);
    a.ok(&["commit", "-m", "column"]);
    let size = |name: &str| fs::metadata(w.0.join(name)).unwrap().len();
    a.ok(&["bundle", "--output", "../all.dvnb"]);
    a.ok(&["bundle", "HEAD~2", "HEAD~1", "--output", "../two.dvnb"]);
    a.ok(&["bundle", "--since", "HEAD~1", "--output", "../thin.dvnb"]);
    assert!(
        size("thin.dvnb") * 2 < size("all.dvnb"),
        "{} of {}",
        size("thin.dvnb"),
        size("all.dvnb")
    );
    // A file that is there is not replaced.
    a.refused(&["bundle", "--output", "../all.dvnb"], "destination-exists");

    // Without what it leaves out, nothing is taken, and the error says what to ask for.
    let b = empty(&w, "b");
    let error = b.refused(&["import", "../thin.dvnb"], "incomplete-bundle");
    assert_eq!(commands(&error), ["dvn bundle --output FILE"], "{error}");
    assert_eq!(b.commits(), 0);
    b.ok(&["verify"]);
    assert_eq!(end(&b, &["import", "../two.dvnb"])["versions"], 2);
    assert_eq!(end(&b, &["import", "../thin.dvnb"])["versions"], 1);
    b.ok(&["verify"]);
    assert_eq!(out_of(&b, "HEAD~1", "t.csv").unwrap(), third.as_bytes());
    assert_eq!(out_of(&b, "HEAD~3", "t.csv").unwrap(), second.as_bytes());
    // The whole history at once gives the same.
    let c = empty(&w, "c");
    assert_eq!(end(&c, &["import", "../all.dvnb"])["versions"], 3);
    c.ok(&["verify"]);
    assert_eq!(out_of(&c, "HEAD~1", "t.csv").unwrap(), third.as_bytes());
    // What came can go on: the versions are known by the commits that they were first.
    c.ok(&["bundle", "--output", "../again.dvnb"]);
    assert_eq!(end(&a, &["import", "../again.dvnb"])["versions"], 0);
    assert_eq!(end(&b, &["import", "../again.dvnb"])["versions"], 0);
    // After `gc`, all is still there.
    b.ok(&["gc"]);
    b.ok(&["verify"]);
    assert_eq!(out_of(&b, "HEAD~1", "t.csv").unwrap(), third.as_bytes());
}

#[test]
fn what_is_no_bundle_is_refused_and_changes_nothing() {
    let w = World::new();
    let a = with_versions(&w, "a", &[1, 2]);
    a.ok(&["bundle", "--output", "../all.dvnb"]);
    let b = empty(&w, "b");
    fs::write(w.0.join("text.dvnb"), "not one").unwrap();
    b.refused(&["import", "../text.dvnb"], "not-a-bundle");
    b.refused(&["import", "../none.dvnb"], "no-such-file");
    // Cut short at several places, and with a byte changed.
    let whole = fs::read(w.0.join("all.dvnb")).unwrap();
    for cut in [600, 5_000, whole.len() / 2, whole.len() - 2_000] {
        fs::write(w.0.join("cut.dvnb"), &whole[..cut]).unwrap();
        b.run(&["import", "../cut.dvnb"]).failed();
        assert_eq!(b.commits(), 0, "cut at {cut}");
    }
    for at in [whole.len() / 3, whole.len() / 2, whole.len() * 2 / 3] {
        let mut wrong = whole.clone();
        wrong[at] ^= 1;
        fs::write(w.0.join("wrong.dvnb"), &wrong).unwrap();
        b.run(&["import", "../wrong.dvnb"]).failed();
        assert_eq!(b.commits(), 0, "changed at {at}");
    }
    b.ok(&["verify"]);
    // A repository that cuts its files in another way takes none of it.
    let f = w.folder("f");
    f.ok(&["init", "--profile", "fixed"]);
    f.refused(&["import", "../all.dvnb"], "other-format");
    // An import that is stopped leaves the repository as it was, and the next one works.
    for point in ["take-packs", "take-commits", "before-head"] {
        let stopped = b
            .with("DVN_TEST_STOP", point)
            .run(&["import", "../all.dvnb"]);
        assert_eq!(stopped.code, Some(86), "{}", stopped.all);
        assert_eq!(b.commits(), 0, "{point}");
        b.ok(&["verify"]);
    }
    b.ok(&["gc"]);
    assert_eq!(end(&b, &["import", "../all.dvnb"])["versions"], 2);
    b.ok(&["verify"]);
    let both = sorted(vec![version(1).0, version(2).0]);
    assert_eq!(versions_here(&b), both);
}

#[test]
fn a_push_that_is_stopped_leaves_a_remote_that_reads() {
    let w = World::new();
    let a = with_versions(&w, "a", &[1]);
    a.ok(&["remote", "add", "shared", "../remote"]);
    assert_eq!(end(&a, &["push"])["versions"], 1);
    put(&a, "data/a.bin", &version(2).0);
    a.ok(&["commit", "-m", "version 2"]);
    let one = vec![version(1).0];
    let two = sorted(vec![version(1).0, version(2).0]);
    let reader = |name: &str| {
        let r = empty(&w, name);
        r.ok(&["remote", "add", "shared", "../remote"]);
        r.ok(&["fetch"]);
        r.ok(&["verify"]);
        versions_here(&r)
    };
    // Before the record that names them, what was written is as if it were not there.
    for (n, point) in ["travel-packs", "travel-lists"].into_iter().enumerate() {
        let stopped = a.with("DVN_TEST_STOP", point).run(&["push"]);
        assert_eq!(stopped.code, Some(86), "{}", stopped.all);
        assert_eq!(reader(&format!("early {n}")), one, "{point}");
    }
    let failed = a.with("DVN_TEST_IO", "pack-write").run(&["push"]).failed();
    assert!(failed.err.contains("injected"), "{}", failed.all);
    assert_eq!(reader("failed"), one);
    // With the record, all of it is there.
    let stopped = a.with("DVN_TEST_STOP", "travel-record").run(&["push"]);
    assert_eq!(stopped.code, Some(86), "{}", stopped.all);
    assert_eq!(reader("late"), two);
    assert_eq!(end(&a, &["push"])["versions"], 0);
    assert_eq!(reader("after"), two);
    // A file of a service that keeps the folder the same elsewhere is in nobody's way.
    let pushes = w.0.join("remote/pushes");
    let record = fs::read_dir(&pushes).unwrap().next().unwrap().unwrap();
    let name = record.file_name().into_string().unwrap();
    fs::copy(
        record.path(),
        pushes.join(format!("{name} (conflicted copy)")),
    )
    .unwrap();
    fs::write(pushes.join(".dropbox"), "").unwrap();
    assert_eq!(reader("beside"), two);
    // A record that is only half there counts as not there yet.
    put(&a, "data/a.bin", &version(3).0);
    a.ok(&["commit", "-m", "version 3"]);
    let before: Vec<_> = fs::read_dir(&pushes)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    a.ok(&["push"]);
    let new = fs::read_dir(&pushes).unwrap().map(|e| e.unwrap().path());
    let new: Vec<_> = new.filter(|path| !before.contains(path)).collect();
    assert_eq!(new.len(), 1);
    let whole = fs::read(&new[0]).unwrap();
    fs::write(&new[0], &whole[..whole.len() / 2]).unwrap();
    let r = empty(&w, "half");
    r.ok(&["remote", "add", "shared", "../remote"]);
    let taken = end(&r, &["fetch"]);
    assert_eq!(
        (&taken["versions"], &taken["waiting"]),
        (&2.into(), &1.into()),
        "{taken}"
    );
    r.ok(&["verify"]);
    fs::write(&new[0], &whole).unwrap();
    assert_eq!(end(&r, &["fetch"])["versions"], 1);
    r.ok(&["verify"]);
    assert_eq!(versions_here(&r).len(), 3);
}

#[test]
fn two_push_at_the_same_time() {
    let w = World::new();
    let a = with_versions(&w, "a", &[1, 2]);
    a.ok(&["bundle", "--output", "../all.dvnb"]);
    let b = empty(&w, "b");
    b.ok(&["import", "../all.dvnb"]);
    b.ok(&["checkout", "HEAD~1"]);
    // Each goes on in its own way.
    put(&a, "data/a.bin", &version(3).0);
    a.ok(&["commit", "-m", "version 3"]);
    put(&b, "data/a.bin", &version(4).0);
    b.ok(&["commit", "-m", "version 4"]);
    for p in [&a, &b] {
        p.ok(&["remote", "add", "shared", "../remote"]);
    }
    // Both send the two versions that they share, and one of their own.
    thread::scope(|scope| {
        let first = scope.spawn(|| a.run(&["push"]));
        let second = scope.spawn(|| b.run(&["push"]));
        first.join().unwrap().done();
        second.join().unwrap().done();
    });
    let all = sorted((1..=4).map(|n| version(n).0).collect());
    let c = empty(&w, "c");
    c.ok(&["remote", "add", "shared", "../remote"]);
    let taken = end(&c, &["fetch"]);
    assert_eq!(taken["versions"], 4, "each version once: {taken}");
    c.ok(&["verify"]);
    assert_eq!(versions_here(&c), all);
    // Each of the two gets what the other made, while the other sends again.
    put(&a, "data/a.bin", &version(5).0);
    a.ok(&["commit", "-m", "version 5"]);
    thread::scope(|scope| {
        let sending = scope.spawn(|| a.run(&["push"]));
        let taking = scope.spawn(|| b.run(&["fetch"]));
        sending.join().unwrap().done();
        taking.join().unwrap().done();
    });
    b.ok(&["fetch"]);
    assert_eq!(end(&a, &["fetch"])["versions"], 1);
    let all = sorted((1..=5).map(|n| version(n).0).collect());
    for p in [&a, &b] {
        p.ok(&["verify"]);
        assert_eq!(versions_here(p), all);
        assert_eq!(end(p, &["push"])["versions"], 0);
    }
}

#[test]
fn what_was_forgotten_does_not_come_back() {
    let w = World::new();
    let a = with_versions(&w, "a", &[1, 2, 3]);
    let marks: Vec<Vec<u8>> = (1..=3).map(|n| version(n).1).collect();
    a.ok(&["remote", "add", "shared", "../remote"]);
    a.ok(&["push"]);
    let remote = w.0.join("remote");
    assert!(holds(&remote, &marks[0]), "the test would show nothing");

    // Somebody takes all of it, and then has to destroy the first two versions.
    let b = empty(&w, "b");
    b.ok(&["remote", "add", "shared", "../remote"]);
    assert_eq!(end(&b, &["fetch"])["versions"], 3);
    b.ok(&["checkout", "HEAD~1"]);
    b.ok(&["commit", "-m", "what stays"]);
    b.ok(&["forget", "--force", "data/a.bin"]);
    let db = b.dir.join(".dvn");
    assert!(!holds(&db, &marks[0]) && !holds(&db, &marks[1]));
    // Neither the remote nor a bundle brings them back, whoever made the version.
    assert_eq!(end(&b, &["fetch"])["versions"], 0);
    let c = with_versions(&w, "c", &[1]);
    c.ok(&["remote", "add", "shared", "../remote"]);
    c.ok(&["push"]);
    c.ok(&["bundle", "--output", "../c.dvnb"]);
    let taken = end(&b, &["fetch"]);
    assert_eq!(
        (&taken["versions"], &taken["refused"]),
        (&1.into(), &1.into()),
        "{taken}"
    );
    assert_eq!(end(&b, &["import", "../c.dvnb"])["versions"], 0);
    let d = with_versions(&w, "d", &[2]);
    d.ok(&["bundle", "--output", "../d.dvnb"]);
    let taken = end(&b, &["import", "../d.dvnb"]);
    assert_eq!(
        (&taken["versions"], &taken["refused"]),
        (&1.into(), &1.into()),
        "{taken}"
    );
    assert!(!holds(&db, &marks[0]) && !holds(&db, &marks[1]));
    b.ok(&["verify"]);
    assert_eq!(versions_here(&b), [version(3).0]);
    assert_eq!(out_of(&b, "HEAD~1", "data/a.bin"), Err("forgotten".into()));

    // The remote still has them, until it is told. Then the third version, which was
    // stored there as its difference from the first, stands alone.
    assert!(holds(&remote, &marks[0]));
    let told = b.json(&["forget", "--force", "--remote", "shared", "data/a.bin"]);
    let there = told.iter().find(|line| line["type"] == "remote").unwrap();
    assert_eq!(there["held"], 2, "{there}");
    assert!(!holds(&remote, &marks[0]) && !holds(&remote, &marks[1]));
    assert!(holds(&remote, &marks[2]));
    // Whoever takes from it now gets what is left, whole.
    let e = empty(&w, "e");
    e.ok(&["remote", "add", "shared", "../remote"]);
    e.ok(&["fetch"]);
    e.ok(&["verify"]);
    assert_eq!(versions_here(&e), [version(3).0]);
    assert!(!holds(&e.dir.join(".dvn"), &marks[0]));
    // And nobody puts it back: neither who had sent it, nor who has it from elsewhere.
    put(&c, "data/a.bin", &version(4).0);
    c.ok(&["commit", "-m", "version 4"]);
    c.ok(&["push"]);
    let sent = end(&d, &["remote", "add", "shared", "../remote"]);
    assert_eq!(sent["name"], "shared");
    let sent = end(&d, &["push"]);
    assert_eq!(
        (&sent["versions"], &sent["kept_back"]),
        (&1.into(), &1.into()),
        "{sent}"
    );
    assert_eq!(end(&a, &["push"])["versions"], 0);
    assert!(!holds(&remote, &marks[0]) && !holds(&remote, &marks[1]));
    // All that the remote has is still whole.
    let f = empty(&w, "f");
    f.ok(&["remote", "add", "shared", "../remote"]);
    f.ok(&["fetch"]);
    f.ok(&["verify"]);
    assert_eq!(versions_here(&f), sorted(vec![version(3).0, version(4).0]));
    // Forgetting there again finds nothing to do.
    b.ok(&["forget", "--force", "--remote", "shared", "data/a.bin"]);
    // What came meanwhile: the fourth version, and a commit without the file it had.
    assert_eq!(end(&e, &["fetch"])["versions"], 2);
    e.ok(&["verify"]);
    assert!(!holds(&e.dir.join(".dvn"), &marks[1]));
}

#[test]
fn a_remote_that_lost_a_file_is_made_whole_by_a_push() {
    let w = World::new();
    let a = with_versions(&w, "a", &[1, 2]);
    a.ok(&["remote", "add", "shared", "../remote"]);
    assert_eq!(end(&a, &["push"])["versions"], 2);
    let remote = w.0.join("remote");
    let both = sorted(vec![version(1).0, version(2).0]);
    // A pack, an index, and each of the lists in turn.
    let mut all = Vec::new();
    for part in ["packs", "manifests"] {
        let part = remote.join(part);
        all.extend(files_below(&part).into_iter().map(|file| part.join(file)))
    }
    assert!(all.len() > 4, "the test would show little");
    for (n, lost) in all.iter().enumerate() {
        fs::remove_file(lost).unwrap();
        let b = empty(&w, &format!("b{n}"));
        b.ok(&["remote", "add", "shared", "../remote"]);
        assert_ne!(end(&b, &["fetch"])["versions"], 2, "{}", lost.display());
        // Whoever has the versions sends them again, and only then.
        assert_eq!(end(&a, &["push"])["versions"], 2, "{}", lost.display());
        assert!(lost.is_file(), "{}", lost.display());
        b.ok(&["fetch"]);
        b.ok(&["verify"]);
        assert_eq!(versions_here(&b), both, "{}", lost.display());
        assert_eq!(end(&a, &["push"])["versions"], 0);
    }
}

#[test]
fn a_damaged_bundle_does_not_stand_in_the_way_of_a_whole_one() {
    let w = World::new();
    let a = with_versions(&w, "a", &[1, 2]);
    a.ok(&["bundle", "--output", "../all.dvnb"]);
    let whole = fs::read(w.0.join("all.dvnb")).unwrap();
    let both = sorted(vec![version(1).0, version(2).0]);
    for (n, at) in [whole.len() / 3, whole.len() / 2, whole.len() * 2 / 3]
        .into_iter()
        .enumerate()
    {
        let mut wrong = whole.clone();
        wrong[at] ^= 1;
        fs::write(w.0.join("wrong.dvnb"), &wrong).unwrap();
        let b = empty(&w, &format!("b{n}"));
        b.run(&["import", "../wrong.dvnb"]).failed();
        // Nothing is cleared away in between.
        assert_eq!(end(&b, &["import", "../all.dvnb"])["versions"], 2, "{at}");
        b.ok(&["verify"]);
        assert_eq!(versions_here(&b), both);
    }
}

#[test]
fn nothing_is_sent_while_a_list_of_what_is_gone_cannot_be_read() {
    let w = World::new();
    let a = with_versions(&w, "a", &[1]);
    a.ok(&["remote", "add", "shared", "../remote"]);
    a.ok(&["push"]);
    // As a service leaves it that has brought only part of the file so far.
    let lists = w.0.join("remote").join("forgotten");
    fs::create_dir_all(&lists).unwrap();
    let list = lists.join("ab".repeat(32));
    fs::write(&list, b"half").unwrap();
    put(&a, "data/a.bin", &version(2).0);
    a.ok(&["commit", "-m", "version 2"]);
    a.refused(&["push"], "incomplete-remote");
    fs::remove_file(list).unwrap();
    assert_eq!(end(&a, &["push"])["versions"], 1);
}

#[test]
fn a_remote_has_a_name_and_a_folder_outside() {
    let w = World::new();
    let a = with_versions(&w, "a", &[1]);
    a.refused(&["push"], "no-remote");
    a.refused(&["fetch"], "no-remote");
    a.refused(&["remote", "add", "in", "data/remote"], "unsupported-path");
    a.refused(&["remote", "add", "two words", "../remote"], "bad-name");
    let added = a.ok(&["remote", "add", "shared", "../remote"]);
    assert!(added.out.contains("not encrypted"), "{}", added.all);
    a.refused(&["remote", "add", "shared", "../other"], "name-taken");
    a.refused(&["push", "other"], "unknown-remote");
    a.ok(&["remote", "add", "second", "../other"]);
    a.refused(&["push"], "which-remote");
    let listed = a.json(&["remote"]);
    let names: Vec<&str> = listed
        .iter()
        .filter_map(|line| line["name"].as_str())
        .collect();
    assert_eq!(names, ["second", "shared"]);
    assert_eq!(end(&a, &["push", "second"])["versions"], 1);
    a.ok(&["remote", "rm", "second"]);
    a.refused(&["remote", "rm", "second"], "unknown-remote");
    assert!(w.0.join("other/pushes").is_dir(), "the folder stays");
    // A folder that is gone is named.
    a.ok(&["push"]);
    fs::rename(w.0.join("remote"), w.0.join("moved")).unwrap();
    a.refused(&["fetch"], "remote-unreachable");
    a.ok(&["verify"]);
}

/// `git push` takes the data to the remotes of dvn before Git sends the lock, so a pull
/// elsewhere finds what the lock names. A remote that cannot be reached does not stop Git.
#[test]
fn a_push_of_git_sends_the_data() {
    let w = World::new();
    let p = project(&w);
    w.folder(".")
        .git(&["init", "-q", "--bare", "-b", "main", "hub.git"]);
    p.git(&["remote", "add", "origin", "../hub.git"]);
    p.ok(&["remote", "add", "shared", "../remote"]);
    let pushed = p.run_git(&["push", "-q", "-u", "origin", "main"]).done();
    assert!(pushed.err.contains("sent to shared"), "{}", pushed.all);
    w.folder(".").git(&["clone", "-q", "hub.git", "clone"]);
    let c = w.folder("clone");
    c.ok(&["git", "on"]);
    c.ok(&["remote", "add", "shared", "../remote"]);
    c.ok(&["fetch"]);
    c.ok(&["checkout", "--lock"]);
    c.settled();
    assert_eq!(c.data(), p.data());
    // From here on, each side uses Git alone.
    for (n, text) in [A2, A1, B2].into_iter().enumerate() {
        let (from, to) = if n % 2 == 0 { (&p, &c) } else { (&c, &p) };
        from.write("data/a.csv", text);
        from.save(&format!("change {n}"));
        from.git(&["push", "-q"]);
        to.git(&["pull", "-q"]);
        to.settled();
        assert_eq!(to.data(), from.data());
    }
    // With nothing new, the hook says nothing.
    p.write("code.py", "print(2)\n");
    p.git(&["commit", "-q", "-am", "code alone"]);
    let quiet = p.run_git(&["push", "-q"]).done();
    assert!(!quiet.err.contains("dvn"), "{}", quiet.all);
    // A second remote whose folder is no folder: Git pushes, and one line says what to do.
    fs::write(w.0.join("gone"), "").unwrap();
    fs::write(p.dir.join(".dvn/remotes"), {
        let mut list = fs::read_to_string(p.dir.join(".dvn/remotes")).unwrap();
        list += &format!("gone\t{}\n", w.0.join("gone").display());
        list
    })
    .unwrap();
    p.write("data/a.csv", A1);
    p.save("with a remote that is gone");
    let half = p.run_git(&["push", "-q"]).done();
    assert!(half.err.contains("did not go to gone"), "{}", half.all);
    assert!(half.err.contains("dvn push gone"), "{}", half.all);
    c.git(&["pull", "-q"]);
    c.settled();
    assert_eq!(c.data(), p.data());
}

/// A web server on this computer that has these files. Of a file it sends as many bytes as
/// the last number says, though it announces all of them.
fn serve(files: Vec<(&'static str, Vec<u8>, usize)>) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut asked = Vec::new();
            let mut byte = [0];
            while !asked.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                asked.push(byte[0])
            }
            let asked = String::from_utf8_lossy(&asked).into_owned();
            let path = asked.split(' ').nth(1).unwrap_or("");
            let path = path.split('?').next().unwrap_or("");
            let _ = match files.iter().find(|(name, ..)| *name == path) {
                Some((_, bytes, sent)) => {
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    );
                    stream
                        .write_all(head.as_bytes())
                        .and_then(|()| stream.write_all(&bytes[..*sent]))
                }
                None => stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                ),
            };
        }
    });
    address
}

/// A bundle on the web, as a replication archive would have it: whoever cloned the code
/// gets the data of the lock with one command. What does not arrive whole changes nothing.
#[test]
fn a_bundle_comes_from_a_web_address() {
    let w = World::new();
    let p = project(&w);
    p.write("data/a.csv", A2);
    p.save("second");
    p.ok(&["bundle", "--output", "../data.dvnb"]);
    let bundle = fs::read(w.0.join("data.dvnb")).unwrap();
    let web = serve(vec![
        ("/files/data.dvnb", bundle.clone(), bundle.len()),
        ("/files/half.dvnb", bundle.clone(), bundle.len() / 2),
        ("/files/other.dvnb", b"<html>Not here</html>".to_vec(), 21),
    ]);
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    c.ok(&["git", "on"]);
    let commits = c.commits();
    // What is no bundle, is cut off or is not there leaves everything as it was.
    for (file, name) in [
        ("other.dvnb", "not-a-bundle"),
        ("half.dvnb", ""),
        ("none.dvnb", "download-failed"),
    ] {
        let from = format!("{web}/files/{file}?key=secret");
        let answer = c.run(&["--json", "checkout", "--lock", "--from", &from]);
        assert_ne!(answer.code, Some(0), "{file}: {}", answer.all);
        let error = super::error_of(&answer);
        if !name.is_empty() {
            assert_eq!(error["error"], name, "{file}: {error}");
        }
        let said = format!("{}{}", answer.out, answer.err);
        assert!(!said.contains("secret"), "{said}");
        assert_eq!(c.commits(), commits, "{file}");
        assert_eq!(c.states()["data/a.csv"], "missing", "{file}");
        assert_eq!(fs::read_dir(c.dir.join(".dvn/tmp")).unwrap().count(), 0);
    }
    let gone = c.refused(
        &["import", "http://127.0.0.1:9/data.dvnb"],
        "download-failed",
    );
    assert_eq!(gone["path"], "http://127.0.0.1:9/data.dvnb", "{gone}");
    // One command brings the versions and puts the files of the lock in place.
    let from = format!("{web}/files/data.dvnb");
    let done = c.ok(&["checkout", "--lock", "--from", &from]);
    assert!(done.out.contains("from data.dvnb"), "{}", done.all);
    c.settled();
    assert_eq!(c.data(), p.data());
    c.ok(&["verify"]);
    // Once more it finds everything there, and a program gets one answer.
    let again = c.json(&["checkout", "--lock", "--from", &from]);
    assert_eq!(again.iter().filter(|line| line["type"] == "end").count(), 1);
    assert_eq!(end(&c, &["import", &from])["versions"], 0);
    // --from belongs to --lock.
    c.refused(&["checkout", "HEAD", "--from", &from], "usage");
}

/// Every file below a folder, as its path from there.
fn files_below(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(next) = open.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path)
            } else {
                found.push(path.strip_prefix(dir).unwrap().to_path_buf())
            }
        }
    }
    found.sort();
    found
}

/// A service such as Dropbox brings the files of a remote to another computer one by one,
/// in an order of its own, and a large one is there in part before it is there in full.
/// Whenever somebody fetches in between, the fetch works, takes only what is whole, and
/// leaves a repository that verifies. In the end everything has arrived.
#[test]
fn a_remote_that_arrives_file_by_file_reads_at_every_step() {
    let w = World::new();
    let a = with_versions(&w, "a", &[1]);
    a.ok(&["remote", "add", "shared", "../remote"]);
    a.ok(&["push"]);
    for v in [2, 3] {
        put(&a, "data/a.bin", &version(v).0);
        // A table as well, whose later versions are stored as what differs.
        put(&a, "data/t.csv", table(0..3000 + v * 40, v == 3).as_bytes());
        a.ok(&["add", "data"]);
        a.ok(&["commit", "-m", &format!("version {v}")]);
        a.ok(&["push"]);
    }
    let all = sorted(vec![version(1).0, version(2).0, version(3).0]);
    let from = w.0.join("remote");
    let files = files_below(&from);
    assert!(files.len() > 9, "{files:?}");
    let orders: [Box<dyn Fn(usize) -> usize>; 3] = [
        Box::new(|n| n),
        Box::new(|n| files.len() - 1 - n),
        // A step that shares no factor with the count reaches every file once.
        Box::new(|n| {
            let step = (1..).find(|s| s * 2 > files.len() && gcd(*s, files.len()) == 1);
            n * step.unwrap() % files.len()
        }),
    ];
    for (turn, order) in orders.iter().enumerate() {
        let mirror = format!("mirror {turn}");
        let to = w.0.join(&mirror);
        let r = empty(&w, &format!("reader {turn}"));
        r.ok(&["remote", "add", "shared", &format!("../{mirror}")]);
        let mut versions = 0;
        for n in 0..files.len() {
            let file = &files[order(n)];
            let whole = fs::read(from.join(file)).unwrap();
            fs::create_dir_all(to.join(file).parent().unwrap()).unwrap();
            for part in [&whole[..whole.len() / 2], &whole[..]] {
                fs::write(to.join(file), part).unwrap();
                let taken = end(&r, &["fetch"]);
                versions += taken["versions"].as_u64().unwrap();
                if turn == 2 || n % 5 == 0 {
                    r.ok(&["verify"]);
                }
            }
        }
        assert_eq!(versions, 3, "order {turn}");
        r.ok(&["verify"]);
        assert_eq!(versions_here(&r), all, "order {turn}");
        let last = end(&r, &["fetch"]);
        assert_eq!(
            (&last["versions"], &last["waiting"]),
            (&0.into(), &0.into())
        );
        // The mirror is the remote now, and takes a push like it.
        assert_eq!(files_below(&to), files);
    }
}
fn gcd(a: usize, b: usize) -> usize {
    if b == 0 { a } else { gcd(b, a % b) }
}
