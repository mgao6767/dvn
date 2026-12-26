//! Taking content out of the history for good. What is forgotten must be gone from every
//! file of the repository, also where newer versions were stored as differences from it,
//! and all that stays must come back byte for byte.
use super::{Random, Sandbox};
use std::{fs, path::Path, process::Command};

/// Run dvn, and return the exit code, the output and the errors.
fn run(s: &Sandbox, args: &[&str], stop: Option<&str>) -> (Option<i32>, String, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
    command.args(args).current_dir(&s.0);
    if let Some(point) = stop {
        command.env("DVN_TEST_STOP", point);
    }
    let out = command.output().unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (out.status.code(), text(out.stdout), text(out.stderr))
}
/// Bytes that do not pack, so that they lie in the repository as they are.
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = Random(seed * 2 + 1);
    (0..len).map(|_| x.next(256) as u8).collect()
}
/// A file of some chunks that differs from the others of its kind in 64 bytes: its mark.
fn version(n: u64) -> (Vec<u8>, Vec<u8>) {
    let mut file = noise(7, 2_000_000);
    let mark = noise(100 + n, 64);
    file[1_000_000..1_000_064].copy_from_slice(&mark);
    (file, mark)
}
/// Whether any file of the repository holds these bytes.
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
/// Three versions of one file, each stored as its difference from the one before.
fn three(s: &Sandbox) -> Vec<(Vec<u8>, Vec<u8>)> {
    s.ok(&["init"]);
    fs::create_dir(s.0.join("data")).unwrap();
    let versions: Vec<_> = (1..=3).map(version).collect();
    for (n, (file, _)) in versions.iter().enumerate() {
        fs::write(s.0.join("data/a.bin"), file).unwrap();
        if n == 0 {
            s.ok(&["add", "data"]);
        }
        s.ok(&["commit", "-a", "-m", "next"]);
    }
    // The first lies there as it is. The others are differences from it.
    let lies = holds(&s.0.join(".dvn"), &versions[0].1);
    assert!(lies, "the test would show nothing");
    versions
}
fn out_of(s: &Sandbox, rev: &str) -> Vec<u8> {
    let name = format!("out-{rev}");
    s.ok(&["checkout", rev, "--output", &name, "--", "data/a.bin"]);
    let back = fs::read(s.0.join(&name)).unwrap();
    fs::remove_file(s.0.join(&name)).unwrap();
    back
}

#[test]
fn forgotten_content_is_gone_and_the_rest_stays() {
    let s = Sandbox::new();
    let versions = three(&s);
    let db = s.0.join(".dvn");
    let log = s.ok(&["log", "--json"]);
    // Without --force this is a question.
    let packs = s.packs();
    let asked = s.ok(&["forget", "--", "data/a.bin"]);
    let expected = "would forget: 2 versions of data/a.bin, 4,000,000 bytes\n\
        nothing is forgotten yet. The version that HEAD or a branch has stays, the others cannot come back.\n\
        \x20 forget them for good: dvn forget --force -- data/a.bin\n";
    assert_eq!(asked, expected);
    assert_eq!(s.packs(), packs);
    assert!(holds(&db, &versions[0].1));
    // The same from a folder above the file, as lines for a program.
    let asked = s.ok(&["forget", "--json", "--", "data"]);
    let expected = "{\"type\":\"file\",\"path\":\"data/a.bin\",\"versions\":2,\"bytes\":4000000}\n\
        {\"type\":\"end\",\"schema\":2,\"forgotten\":false,\"versions\":2,\"bytes\":4000000,\"also\":[],\"freed\":0}\n";
    assert_eq!(asked, expected);

    let done = s.ok(&["forget", "--force", "--", "data/a.bin"]);
    assert!(
        done.starts_with("forgotten: 2 versions of data/a.bin, 4,000,000 bytes\nfreed: "),
        "{done}"
    );
    assert!(
        !holds(&db, &versions[0].1),
        "the first version is still there"
    );
    assert!(
        !holds(&db, &versions[1].1),
        "the second version is still there"
    );
    assert!(holds(&db, &versions[2].1));
    assert!(s.packs() < packs);
    // The history is whole, with the same commits, and says what is not there.
    let verified = s.ok(&["verify"]);
    assert!(
        verified.contains("3 commits, 1 version of a file"),
        "{verified}"
    );
    assert!(
        verified.ends_with("; 2 forgotten on purpose\n"),
        "{verified}"
    );
    assert_eq!(s.ok(&["log", "--json"]), log);
    assert_eq!(out_of(&s, "HEAD"), versions[2].0);
    assert_eq!(s.ok(&["status"]), "on main\nclean: 1 file\n");
    let compared = s.ok(&["diff", "HEAD~2", "HEAD"]);
    assert!(compared.contains("data/a.bin  not held here"), "{compared}");
    // What is gone is refused by its name, and nothing changes.
    for args in [
        &["checkout", "HEAD~1", "--output", "old", "--", "data/a.bin"][..],
        &["checkout", "--force", "HEAD~2", "--", "."],
        &["show", "HEAD~1:data/a.bin"],
        &["revert", "HEAD"],
    ] {
        let (code, _, error) = run(&s, args, None);
        assert_eq!(code, Some(2), "{args:?}: {error}");
        assert!(
            error.starts_with("error[forgotten]: data/a.bin in "),
            "{error}"
        );
    }
    assert_eq!(fs::read(s.0.join("data/a.bin")).unwrap(), versions[2].0);
    assert!(!s.0.join("old").exists());
    // Nothing more to do, and nothing more is removed.
    let again = s.ok(&["forget", "--force", "--", "data/a.bin"]);
    assert!(again.starts_with("nothing to forget"), "{again}");
    assert_eq!(s.ok(&["gc"]), "nothing to remove\n");

    // A commit of the same content holds it again, for every commit that names it.
    fs::write(s.0.join("data/a.bin"), &versions[0].0).unwrap();
    s.ok(&["commit", "-a", "-m", "the first again"]);
    assert_eq!(out_of(&s, "HEAD~3"), versions[0].0);
    assert_eq!(out_of(&s, "HEAD~1"), versions[2].0);
    let verified = s.ok(&["verify"]);
    assert!(
        verified.ends_with("; 1 forgotten on purpose\n"),
        "{verified}"
    );
    let (code, _, error) = run(&s, &["show", "HEAD~2:data/a.bin"], None);
    assert_eq!(code, Some(2));
    assert!(error.starts_with("error[forgotten]"), "{error}");
}

#[test]
fn fixed_files_keep_their_citations_when_the_bytes_go() {
    let s = Sandbox::new();
    s.ok(&["init", "--profile", "fixed"]);
    let (file, mark) = version(1);
    fs::write(s.0.join("a.bin"), &file).unwrap();
    s.ok(&["add", "a.bin"]);
    s.ok(&["commit", "-m", "first"]);
    fs::write(s.0.join("a.bin"), b"second").unwrap();
    s.ok(&["commit", "-a", "-m", "second"]);
    let log = s.ok(&["log", "--json"]);
    let first: serde_json::Value = serde_json::from_str(log.lines().nth(1).unwrap()).unwrap();
    let rev = format!("data:{}", first["data"].as_str().unwrap());
    let old = || {
        let diff = s.ok(&["diff", "--json", &rev, "HEAD"]);
        let file: serde_json::Value = serde_json::from_str(diff.lines().next().unwrap()).unwrap();
        file["old_id"].as_str().unwrap().to_string()
    };
    let id = old();
    let args = ["forget", "--force", "--", "a.bin"];
    let db = s.0.join(".dvn");
    assert!(holds(&db, &mark));
    for stop in ["forget-ids", "forget-listed"] {
        let (code, _, error) = run(&s, &args, Some(stop));
        assert_eq!(code, Some(86), "{error}");
        assert_eq!(s.ok(&["log", "--json"]), log);
        assert_eq!(old(), id);
        let out = run(
            &s,
            &["checkout", &rev, "--output", "out", "--", "a.bin"],
            None,
        );
        if stop == "forget-ids" {
            assert_eq!(out.0, Some(0), "{}", out.2);
            assert_eq!(fs::read(s.0.join("out")).unwrap(), file);
            fs::remove_file(s.0.join("out")).unwrap();
        } else {
            assert!(out.2.contains("forgotten"), "{}", out.2);
        }
    }
    s.ok(&["gc"]);
    assert!(!holds(&db, &mark));
    assert_eq!(s.ok(&["log", "--json"]), log);
    assert_eq!(old(), id);
    s.ok(&["fsck"]);
}

#[test]
fn a_forgetting_that_was_stopped_is_finished_later() {
    for finish in [&["gc"][..], &["forget", "--force", "--", "data/a.bin"]] {
        let s = Sandbox::new();
        let versions = three(&s);
        let db = s.0.join(".dvn");
        let args = ["forget", "--force", "--", "data/a.bin"];
        let (code, _, error) = run(&s, &args, Some("forget-listed"));
        assert_eq!(code, Some(86), "{error}");
        // It is forgotten from here on, although the bytes are still there.
        assert!(holds(&db, &versions[0].1));
        let (code, _, error) = run(&s, &["show", "HEAD~2:data/a.bin"], None);
        assert_eq!(code, Some(2));
        assert!(error.starts_with("error[forgotten]"), "{error}");
        assert!(s.ok(&["verify"]).ends_with("; 2 forgotten on purpose\n"));
        s.ok(finish);
        assert!(!holds(&db, &versions[0].1));
        assert!(!holds(&db, &versions[1].1));
        assert_eq!(out_of(&s, "HEAD"), versions[2].0);
        s.ok(&["verify"]);
    }
}

#[test]
fn the_same_content_under_other_names_is_told() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("data")).unwrap();
    let write = |name: &str, n: u64| fs::write(s.0.join(name), noise(n, 5000)).unwrap();
    write("data/a.bin", 1);
    write("data/twin.bin", 1);
    s.ok(&["add", "data"]);
    s.ok(&["commit", "-a", "-m", "one"]);
    write("data/a.bin", 2);
    write("data/twin.bin", 3);
    write("data/copy.bin", 2);
    s.ok(&["add", "data"]);
    s.ok(&["commit", "-a", "-m", "two"]);
    write("data/a.bin", 4);
    s.ok(&["commit", "-a", "-m", "three"]);
    // The first version goes for both names. The second is still a file of the last commit.
    let asked = s.ok(&["forget", "--", "data/a.bin"]);
    let expected = "would forget: 1 version of data/a.bin, 5,000 bytes\n\
        \x20 data/twin.bin held the same content, which goes there too\n\
        \x20 an older version of data/a.bin stays: it is the content of data/copy.bin now\n\
        nothing is forgotten yet. The version that HEAD or a branch has stays, the others cannot come back.\n\
        \x20 forget them for good: dvn forget --force -- data/a.bin\n";
    assert_eq!(asked, expected);
    let lines = s.ok(&["forget", "--json", "--", "data/a.bin"]);
    assert!(
        lines.contains(
            "{\"type\":\"stays\",\"path\":\"data/a.bin\",\"content_of\":\"data/copy.bin\"}"
        ),
        "{lines}"
    );
    assert!(lines.contains("\"also\":[\"data/twin.bin\"]"), "{lines}");
    s.ok(&["forget", "--force", "--", "data/a.bin"]);
    let (code, _, error) = run(&s, &["show", "HEAD~2:data/twin.bin"], None);
    assert_eq!(code, Some(2));
    assert!(
        error.starts_with("error[forgotten]: data/twin.bin in "),
        "{error}"
    );
    s.ok(&[
        "checkout",
        "HEAD~1",
        "--output",
        "second",
        "--",
        "data/a.bin",
    ]);
    assert_eq!(fs::read(s.0.join("second")).unwrap(), noise(2, 5000));
    // A file that left the last commit has no version that stays.
    s.ok(&["rm", "--cached", "--", "data/copy.bin"]);
    s.ok(&["commit", "-a", "-m", "without the copy"]);
    let done = s.ok(&["forget", "--force", "--", "data"]);
    assert!(
        done.contains("forgotten: 1 version of data/a.bin, 5,000 bytes\n"),
        "{done}"
    );
    assert!(
        done.contains("forgotten: 1 version of data/copy.bin, 5,000 bytes\n"),
        "{done}"
    );
    assert!(s.ok(&["verify"]).ends_with("; 2 forgotten on purpose\n"));
    assert!(s.0.join("data/copy.bin").is_file(), "working files stay");
    // Names that no commit knows.
    let (code, _, error) = run(&s, &["forget", "--json", "--", "data/none.bin"], None);
    assert_eq!(code, Some(2));
    assert!(error.contains("\"error\":\"unknown-path\""), "{error}");
    let asked = s.ok(&["forget", "--", "data/twin.bin"]);
    assert!(asked.starts_with("nothing to forget"), "{asked}");
}
