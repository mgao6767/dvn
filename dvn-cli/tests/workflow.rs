use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};
static SEQ: AtomicUsize = AtomicUsize::new(0);

mod branches;
mod index;
mod later;
mod merge;
mod remote;

struct Sandbox(PathBuf);
#[test]
fn failed_writes_preserve_working_data_and_report_publication() {
    let s = two_versions();
    let head = s.read(".dvn/HEAD");
    let fail = |point: &str, args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(args)
            .env("DVN_TEST_IO", point)
            .current_dir(&s.0)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(5));
        String::from_utf8(out.stderr).unwrap()
    };
    fail("restore-write", &["checkout", "HEAD~1", "--", "."]);
    assert_eq!(s.read("a"), b"updated");
    assert_eq!(s.read("b"), b"updated");
    assert!(!s.0.join(".dvn/transactions/active").exists());
    damage_pack(&s, 1, 7);
    fail("repair-install", &["fsck", "--repair"]);
    assert_eq!(s.run(&["fsck"]).status.code(), Some(4));
    assert_eq!(fs::read_dir(s.0.join(".dvn/tmp")).unwrap().count(), 0);
    s.ok(&["fsck", "--repair"]);
    assert_eq!(s.read(".dvn/HEAD"), head);
    s.write("a", b"another revision");
    fail("pack-write", &["commit", "-a", "-m", "failed"]);
    assert_eq!(s.read(".dvn/HEAD"), head);
    s.ok(&["verify"]);
    let message = fail("head-sync", &["commit", "-a", "-m", "published"]);
    assert!(message.contains("was published"));
    assert_ne!(s.read(".dvn/HEAD"), head);
    assert!(s.ok(&["log"]).contains("published"));
    s.ok(&["verify"]);
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires permission to create a private mount namespace and mount tmpfs"]
fn restores_on_another_filesystem_and_preflights_free_space() {
    let s = Sandbox::new();
    let script = r#"
set -eu
mkdir volume
mount -t tmpfs -o size=4m tmpfs volume
"$DVN" init
printf original > volume/data
"$DVN" add -- volume/data
"$DVN" commit -m first
printf updated > volume/data
"$DVN" commit -m second
DVN_TEST_STOP=install-0 "$DVN" checkout HEAD~1 && exit 90
test "$?" = 86
"$DVN" recover
test "$(cat volume/data)" = updated
"$DVN" checkout HEAD~1
test "$(cat volume/data)" = original
"$DVN" checkout --force HEAD
head -c 3145728 /dev/zero > volume/big
"$DVN" add -- volume/big
"$DVN" commit -m large
rm volume/big
head -c 2097152 /dev/zero > volume/unrelated
"$DVN" checkout --force HEAD -- volume/big && exit 91
test "$?" = 5
test ! -e volume/big && test ! -e .dvn/transactions/active
rm volume/unrelated
"$DVN" checkout --force HEAD -- volume/big
test "$(wc -c < volume/big)" = 3145728
rm volume/big
"$DVN" rm --cached -- volume/big
mkdir volume/sub
printf one > volume/sub/f
"$DVN" add -- volume/sub/f
"$DVN" commit -m three
printf two > volume/sub/f
"$DVN" commit -m four
for point in backup-0 after-head; do
    DVN_TEST_STOP=$point "$DVN" checkout HEAD~1 -- volume/sub/f && exit 92
    test "$?" = 86
    rm -r volume/sub
    "$DVN" recover
    "$DVN" checkout --force HEAD
    test "$(cat volume/sub/f)" = two
done
"$DVN" verify
"#;
    let out = Command::new("unshare")
        .args([
            "--mount",
            "--propagation",
            "private",
            "--",
            "sh",
            "-c",
            script,
        ])
        .env("DVN", env!("CARGO_BIN_EXE_dvn"))
        .current_dir(&s.0)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

fn repository_fixture(records: &str) -> Sandbox {
    let s = Sandbox::new();
    let db = s.0.join(".dvn");
    for name in [
        "states",
        "commits",
        "manifests",
        "packs",
        "tmp",
        "transactions",
    ] {
        fs::create_dir_all(db.join(name)).unwrap();
    }
    for line in records.lines() {
        let (name, hex) = line.split_once(' ').unwrap();
        let raw: Vec<_> = hex
            .as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
            .collect();
        fs::write(db.join(name), raw).unwrap();
    }
    s
}
#[test]
fn opens_portable_compacted_repository_fixture() {
    check_compacted_fixture(repository_fixture(include_str!("fixtures/format-1.hex")));
}
#[test]
fn a_repository_from_before_the_notes_says_when_it_has_them() {
    let s = repository_fixture(include_str!("fixtures/format-1.hex"));
    let format = || s.read(".dvn/FORMAT");
    let old = format();
    let with = |author: &str, args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
        command.args(args).current_dir(&s.0);
        let out = command.env("DVN_AUTHOR", author).output().unwrap();
        assert!(out.status.success(), "{args:?} {out:?}");
        String::from_utf8(out.stderr).unwrap() + &String::from_utf8(out.stdout).unwrap()
    };
    // Commits that name nobody leave it readable for every dvn.
    s.write("sample", b"once more");
    with("", &["commit", "-a", "-m", "nobody"]);
    assert_eq!(format(), old);
    assert!(!with("", &["log"]).contains("author:"));
    // The first one that names somebody says so in the header, once.
    s.write("sample", b"and again");
    let said = with(
        "Ada Lovelace <ada@example.org>",
        &["commit", "-a", "-m", "somebody"],
    );
    assert!(said.contains("does not open it any more"), "{said}");
    let new = String::from_utf8(format()).unwrap();
    assert!(
        new.contains(",notes-v1\n") && new.len() == old.len() + 9,
        "{new}"
    );
    s.write("sample", b"a third time");
    let said = with(
        "Ada Lovelace <ada@example.org>",
        &["commit", "-a", "-m", "again"],
    );
    assert!(!said.contains("does not open it any more"), "{said}");
    assert_eq!(String::from_utf8(format()).unwrap(), new);
    let log = with("", &["log"]);
    assert_eq!(
        log.matches("author: Ada Lovelace <ada@example.org>")
            .count(),
        2,
        "{log}"
    );
    assert!(s.ok(&["verify"]).contains("5 commits"));
    // A new repository has them from the start.
    let fresh = Sandbox::new();
    fresh.ok(&["init"]);
    assert!(
        String::from_utf8(fresh.read(".dvn/FORMAT"))
            .unwrap()
            .contains(",notes-v1\n")
    );
}
fn check_compacted_fixture(s: Sandbox) {
    assert!(s.ok(&["verify"]).contains("2 commits"));
    let mut expected: Vec<u8> = (0..1024).map(|i| ((i * i + 17 * i) % 251) as u8).collect();
    for (rev, dest) in [("HEAD~1", "first"), ("HEAD", "second")] {
        s.ok(&["checkout", rev, "--output", dest, "--", "sample"]);
        if rev == "HEAD" {
            expected[17..25].copy_from_slice(b"replaced")
        }
        assert_eq!(s.read(dest), expected)
    }
}

#[test]
#[ignore = "capacity fixture writes two exports over 4 GiB; run explicitly on a volume with 12 GiB free"]
fn restores_every_byte_beyond_4gib() {
    use std::io::{Read, Seek, SeekFrom, Write};
    const BOUNDARY: u64 = 1u64 << 32;
    let s = Sandbox::new();
    s.ok(&["init"]);
    let path = s.0.join("large");
    let mut f = fs::File::create_new(&path).unwrap();
    f.set_len(BOUNDARY + 113).unwrap();
    f.seek(SeekFrom::Start(BOUNDARY - 2)).unwrap();
    f.write_all(b"ABCD").unwrap();
    drop(f);
    s.ok(&["add", "--", "large"]);
    s.ok(&["commit", "-a", "-m", "A", "--threads", "4"]);
    let mut f = fs::OpenOptions::new().write(true).open(&path).unwrap();
    f.seek(SeekFrom::Start(BOUNDARY - 2)).unwrap();
    f.write_all(b"WXYZ").unwrap();
    drop(f);
    s.ok(&["commit", "-a", "-m", "B"]);
    s.remove("large");
    for (rev, marker) in [("HEAD~1", b"ABCD"), ("HEAD", b"WXYZ")] {
        s.ok(&["checkout", rev, "--output", "out", "--", "large"]);
        let mut f = fs::File::open(s.0.join("out")).unwrap();
        assert_eq!(f.metadata().unwrap().len(), BOUNDARY + 113);
        let mut buf = vec![0; 1 << 20];
        let mut offset = 0u64;
        loop {
            let n = f.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            for (i, &expected) in marker.iter().enumerate() {
                let at = BOUNDARY - 2 + i as u64;
                if (offset..offset + n as u64).contains(&at) {
                    let k = (at - offset) as usize;
                    assert_eq!(buf[k], expected);
                    buf[k] = 0
                }
            }
            assert!(buf[..n].iter().all(|&b| b == 0));
            offset += n as u64;
        }
        assert_eq!(offset, BOUNDARY + 113);
        drop(f);
        s.remove("out");
    }
    s.ok(&["verify"]);
}

#[test]
fn cdc_insertion_reuses_content_and_recovers_after_gc() {
    let s = Sandbox::new();
    s.ok(&["init", "--profile", "cdc"]);
    let mut x = 42u64;
    let mut bytes = vec![0u8; 4 << 20];
    for word in bytes.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        word.copy_from_slice(&x.to_le_bytes());
    }
    s.write("data", &bytes);
    s.ok(&["add", "--", "data"]);
    s.ok(&["commit", "-a", "-m", "before"]);
    let mut inserted = vec![123];
    inserted.extend_from_slice(&bytes);
    let count = bytes.iter().zip(&inserted).filter(|(a, b)| a != b).count() + 1;
    s.write("data", &inserted);
    let diff = s.ok(&["diff", "--regions", "--bytes", "--json", "--limit", "1"]);
    assert!(diff.contains(&format!("\"positional_bytes_changed\":{count}")));
    let covered: u64 = diff
        .split("\"aligned_reused_bytes\":")
        .nth(1)
        .unwrap()
        .split(',')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(covered >= 2 << 20, "{diff}");
    s.ok(&["commit", "-a", "-m", "insert"]);
    assert_eq!(
        diff.replace("\"repository_misses\":1", "\"repository_misses\":0"),
        s.ok(&[
            "diff",
            "HEAD~1",
            "HEAD",
            "--regions",
            "--bytes",
            "--json",
            "--limit",
            "1"
        ])
    );
    s.remove("data");
    s.ok(&["gc"]);
    s.ok(&["checkout", "--force", "HEAD~1", "--", "."]);
    assert_eq!(s.read("data"), bytes);
    s.ok(&["checkout", "HEAD", "--output", "out", "--", "data"]);
    assert_eq!(s.read("out"), inserted);
}
#[test]
fn simultaneous_writers_publish_one_changed_snapshot() {
    use std::process::Stdio;
    let s = two_versions();
    s.write("a", &vec![99; 2 * 1024 * 1024]);
    let mut children = Vec::new();
    for message in ["one", "two"] {
        children.push(
            Command::new(env!("CARGO_BIN_EXE_dvn"))
                .args(["commit", "-a", "-m", message])
                .current_dir(&s.0)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }
    let mut unchanged = 0;
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        unchanged += usize::from(out.stdout.starts_with(b"unchanged "));
    }
    assert_eq!(unchanged, 1);
    assert!(s.ok(&["verify"]).contains("3 commits"));
}
#[test]
fn interrupted_file_addition_and_removal() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("added by checkout", b"A");
    s.ok(&["add", "--", "added by checkout"]);
    s.ok(&["commit", "-a", "-m", "first"]);
    s.ok(&["rm", "--cached", "--", "added by checkout"]);
    s.remove("added by checkout");
    s.write("removed by checkout", b"B");
    s.ok(&["add", "--", "removed by checkout"]);
    s.ok(&["commit", "-a", "-m", "second"]);
    crash(&s, &["checkout", "HEAD~1", "--", "."], "backup-1");
    s.ok(&["recover"]);
    assert!(!s.0.join("added by checkout").exists());
    assert_eq!(s.read("removed by checkout"), b"B");
    crash(&s, &["checkout", "HEAD~1", "--", "."], "after-head");
    s.ok(&["recover"]);
    assert!(!s.0.join("removed by checkout").exists());
    assert_eq!(s.read("added by checkout"), b"A");
}
#[cfg(unix)]
#[test]
fn linked_parent_rejected_during_forced_checkout() {
    let s = Sandbox::new();
    let outside = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("dir")).unwrap();
    s.write("dir/data", b"inside");
    s.ok(&["add", "--", "dir/data"]);
    s.ok(&["commit", "-a", "-m", "inside"]);
    fs::rename(s.0.join("dir"), s.0.join("original")).unwrap();
    outside.write("data", b"outside");
    std::os::unix::fs::symlink(&outside.0, s.0.join("dir")).unwrap();
    assert_eq!(
        s.run(&["checkout", "--force", "HEAD", "--", "."])
            .status
            .code(),
        Some(3)
    );
    assert_eq!(outside.read("data"), b"outside");
}
#[cfg(unix)]
#[test]
fn fsck_never_takes_repair_bytes_through_a_link() {
    let s = Sandbox::new();
    let outside = Sandbox::new();
    s.ok(&["init"]);
    s.write("a", b"original");
    s.ok(&["add", "a"]);
    damage_pack(&s, 1, 8);
    outside.write("a", b"original");
    fs::remove_file(s.0.join("a")).unwrap();
    std::os::unix::fs::symlink(outside.0.join("a"), s.0.join("a")).unwrap();
    assert_eq!(s.run(&["fsck", "--repair"]).status.code(), Some(3));
    assert_eq!(s.run(&["fsck"]).status.code(), Some(4));
    assert_eq!(outside.read("a"), b"original");
}
#[cfg(unix)]
#[test]
fn a_file_is_saved_in_a_linked_folder_but_never_through_a_link() {
    use std::os::unix::fs::symlink;
    let (s, outside) = (two_versions(), Sandbox::new());
    let save = |to: &str| s.run(&["checkout", "HEAD", "--output", to, "--", "a"]);
    symlink(&outside.0, s.0.join("folder")).unwrap();
    assert!(save("folder/out").status.success());
    assert_eq!(outside.read("out"), s.read("a"));
    // Neither a file nor a link is replaced, and nothing is written where the link leads.
    assert_eq!(save("folder/out").status.code(), Some(3));
    symlink(outside.0.join("nowhere"), s.0.join("link")).unwrap();
    assert_eq!(save("link").status.code(), Some(3));
    assert!(!outside.0.join("nowhere").exists());
    // A link is no way into the history, of this repository or another one.
    symlink(s.0.join(".dvn"), s.0.join("own")).unwrap();
    fs::create_dir(outside.0.join(".dvn")).unwrap();
    symlink(outside.0.join(".dvn"), s.0.join("other")).unwrap();
    for to in ["own/out", "other/out"] {
        assert_eq!(save(to).status.code(), Some(2), "{to}");
    }
    assert!(!s.0.join(".dvn/out").exists() && !outside.0.join(".dvn/out").exists());
}
#[cfg(windows)]
#[test]
fn windows_aliases_and_open_writer() {
    use std::os::windows::fs::OpenOptionsExt;
    let s = two_versions();
    assert_eq!(s.run(&["add", "--", "A"]).status.code(), Some(3));
    // A case alias is caught in a parent directory and in a name too long for MAX_PATH.
    let long = ["segment".repeat(30), "segment".repeat(30)].join("/");
    fs::create_dir_all(s.0.join(&long)).unwrap();
    s.write(&format!("{long}/data"), b"deep");
    s.ok(&["add", "--", &format!("{long}/data")]);
    s.ok(&["commit", "-a", "-m", "deep"]);
    for alias in [
        format!("{long}/DATA"),
        format!("{}/data", long.to_uppercase()),
    ] {
        assert_eq!(s.run(&["add", "--", &alias]).status.code(), Some(3));
    }
    let head = s.read(".dvn/HEAD");
    let open = fs::File::options()
        .write(true)
        .share_mode(0)
        .open(s.0.join("a"))
        .unwrap();
    assert!(!s.run(&["commit", "-a", "-m", "locked"]).status.success());
    drop(open);
    assert_eq!(s.read(".dvn/HEAD"), head);
    s.ok(&["verify"]);
}
#[test]
fn compact_sparse_history_survives_every_gc_publication_phase() {
    for point in ["gc-sealed", "before-head", "after-head", "gc-sweep"] {
        let s = Sandbox::new();
        s.ok(&["init"]);
        let mut x = 913u64;
        let mut first = vec![0; 262144];
        for w in first.chunks_mut(8) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            w.copy_from_slice(&x.to_le_bytes())
        }
        let mut versions = vec![first];
        s.write("rows", &versions[0]);
        s.ok(&["add", "--", "rows"]);
        s.ok(&["commit", "-a", "-m", "v0"]);
        for n in 1..=3 {
            let mut data = versions[n - 1].clone();
            data[n * 1023] ^= 255;
            s.write("rows", &data);
            let result = s.ok(&["commit", "--json", "-a", "-m", &format!("v{n}")]);
            if n <= 2 {
                let size: usize = result
                    .split("\"stored_bytes\":")
                    .nth(1)
                    .unwrap()
                    .split(',')
                    .next()
                    .unwrap()
                    .parse()
                    .unwrap();
                assert!(size < 64, "{result}");
            }
            versions.push(data);
        }
        let history = s.ok(&["log"]);
        let head = s.read(".dvn/HEAD");
        s.remove("rows");
        assert!(s.ok(&["gc", "--dry-run"]).contains("3 fewer packs"));
        crash(&s, &["gc"], point);
        let was_published = matches!(point, "after-head" | "gc-sweep");
        assert_eq!(s.read(".dvn/HEAD") != head, was_published);
        s.ok(&["verify"]);
        s.ok(&["gc"]);
        s.ok(&["verify"]);
        assert_eq!(s.ok(&["log"]), history);
        assert_eq!(fs::read_dir(s.0.join(".dvn/packs")).unwrap().count(), 2);
        for (n, data) in versions.iter().rev().enumerate() {
            let dest = format!("export-{n}");
            s.ok(&[
                "checkout",
                &format!("HEAD~{n}"),
                "--output",
                &dest,
                "--",
                "rows",
            ]);
            assert_eq!(s.read(&dest), *data);
        }
    }
}
#[test]
fn data_and_file_ids_outlive_the_choice_of_chunks() {
    // The same file and tree as dvn 0.6.1 wrote with each profile.
    let file = "e325a1d4bc6d496599d7ffddb2d1b3126e240f4eb01af93d9d6ea45442e5a0fc";
    let data = "0f20058adaa20bdfab43995e874ab2b336228840c6e76fca36d931bf876885db";
    let fixed = "a9ac47c3612437a47f40393e5a0c50ffc040c6ab72d65ade7450120f09cd16e1";
    for profile in ["fixed", "cdc"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        s.write("a.csv", b"id,x\n1,2\n");
        s.ok(&["add", "a.csv"]);
        s.ok(&["commit", "-m", "first"]);
        assert_eq!(index::json(&s, &["log"])[0]["data"], data);
        s.write("a.csv", b"id,x\n1,3\n");
        let edited = index::json(&s, &["diff"]);
        assert_eq!(edited[0]["old_id"], file);
        assert_eq!(
            edited[0]["new_id"],
            "768f49ff2acb03eb9b5ee72b646f0275b7ce5fac2854fd8ee01af5b026f84c00"
        );
        s.ok(&["add", "a.csv"]);
        assert_eq!(index::json(&s, &["diff", "--staged"]), edited);
        s.ok(&["commit", "-m", "second"]);
        s.ok(&["gc"]);
        let log = index::json(&s, &["log"]);
        assert_ne!(log[0]["data"], data);
        assert_eq!(log[1]["data"], data);
        let legacy = (profile == "fixed").then_some(fixed);
        for id in std::iter::once(data).chain(legacy) {
            let rev = format!("data:{id}");
            assert_eq!(
                s.ok(&["checkout", &rev, "--output", "-", "--", "a.csv"]),
                "id,x\n1,2\n"
            );
            assert_eq!(index::json(&s, &["diff", &rev[..13], "HEAD"]), edited);
        }
        if profile == "fixed" {
            s.ok(&["forget", "--force", "--", "a.csv"]);
            let stored = "a544830eb3b8bfd80ce9eb6577661ca78f5c96dd4c9fb132d300f5f29ac51166";
            let path = format!(".dvn/forgotten-{stored}");
            let mut record = s.read(&path);
            let bytes: String = record.iter().map(|b| format!("{b:02x}")).collect();
            let check = "4c7c01a6af91f1de3f1f9247decda4c8e568afe158370c3ce31c4abffe82cec4";
            assert_eq!(
                bytes,
                format!("52445600014400004000000000000000{stored}{file}{check}")
            );
            record[48] ^= 1;
            s.write(&path, &record);
            for command in ["log", "fsck"] {
                assert_eq!(s.run(&[command]).status.code(), Some(4));
            }
            // An older dvn forgot the file without keeping the second ID. The
            // same page is the root of both profiles for so short a file.
            s.remove(&path);
            assert_eq!(index::json(&s, &["log"])[1]["data"], data);
            let diff = index::json(&s, &["diff", &format!("data:{fixed}"), "HEAD"]);
            assert_eq!(diff[0]["old_id"], file);
            assert_eq!(
                index::json(&s, &["diff", &format!("data:{data}"), "HEAD"]),
                diff
            );
        }
        s.ok(&["fsck"]);
    }
}

#[test]
fn hash_workers_and_storage_codecs_preserve_file_ids() {
    let bytes: Vec<u8> = (0..2_000_011u32).map(|n| (n % 241) as u8).collect();
    let mut data = None;
    for profile in ["fixed", "cdc"] {
        let mut expected = None;
        for (storage, threads) in [
            ("raw", "1"),
            ("compact", "1"),
            ("compact", "4"),
            ("raw", "7"),
            ("compact", "64"),
        ] {
            let s = Sandbox::new();
            s.ok(&["init", "--profile", profile, "--storage", storage]);
            s.write("x", &bytes);
            s.ok(&["add", "--", "x"]);
            s.ok(&[
                "commit",
                "--threads",
                threads,
                "--memory",
                "128MiB",
                "-m",
                "identical",
            ]);
            let shown = index::json(&s, &["log", "--memory", "32MiB"]);
            let id = shown[0]["data"].as_str().unwrap();
            assert_eq!(data.get_or_insert_with(|| id.to_string()), id);
            let mut names: Vec<_> = fs::read_dir(s.0.join(".dvn/manifests"))
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            names.sort();
            if let Some(ref previous) = expected {
                assert_eq!(previous, &names)
            } else {
                expected = Some(names)
            }
            s.remove("x");
            s.ok(&["checkout", "--force", "HEAD", "--", "."]);
            assert_eq!(s.read("x"), bytes);
            s.ok(&["verify"]);
        }
    }
}

fn two_versions() -> Sandbox {
    let s = Sandbox::new();
    s.ok(&["init"]);
    for p in ["a", "b"] {
        s.write(p, p.as_bytes());
    }
    s.ok(&["add", "--", "a", "b"]);
    s.ok(&["commit", "-a", "-m", "first"]);
    for p in ["a", "b"] {
        s.write(p, b"updated");
    }
    s.ok(&["commit", "-a", "-m", "second"]);
    s
}
fn crash(s: &Sandbox, args: &[&str], point: &str) {
    let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(args)
        .current_dir(&s.0)
        .env("DVN_TEST_STOP", point)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(86),
        "{point}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
#[test]
fn interrupted_multifile_restore_converges_on_published_generation() {
    for point in [
        "plan",
        "staged-0",
        "staged-1",
        "backup-0",
        "install-0",
        "backup-1",
        "install-1",
        "before-head",
        "after-head",
    ] {
        let s = two_versions();
        let head = s.read(".dvn/HEAD");
        s.write("untouched", b"mine");
        crash(&s, &["revert", "HEAD"], point);
        for _ in 0..2 {
            s.ok(&["recover"]);
        }
        let published = point == "after-head";
        assert_eq!(s.read(".dvn/HEAD") == head, !published);
        for p in ["a", "b"] {
            assert_eq!(
                s.read(p),
                if published { p.as_bytes() } else { b"updated" },
                "{point} {p}"
            );
        }
        assert_eq!(s.read("untouched"), b"mine");
        s.ok(&["verify"]);
    }
}
#[test]
fn an_interrupted_rm_keeps_the_files_and_index_together() {
    for point in ["plan", "backup-0", "backup-1", "before-head", "after-head"] {
        let s = two_versions();
        s.write("c", b"staged");
        s.ok(&["add", "c"]);
        let head = s.read(".dvn/HEAD");
        crash(&s, &["rm", "a", "b"], point);
        s.ok(&["recover"]);
        s.ok(&["recover"]);
        let published = point == "after-head";
        assert_eq!(s.read(".dvn/HEAD") != head, published, "{point}");
        for p in ["a", "b"] {
            if published {
                assert!(!s.0.join(p).exists(), "{point} {p}");
            } else {
                assert_eq!(s.read(p), b"updated", "{point} {p}");
            }
        }
        s.ok(&["commit", "-m", "what stayed staged"]);
        assert_eq!(
            s.ok(&["checkout", "HEAD", "--output", "-", "--", "c"]),
            "staged"
        );
        let out = s.run(&["checkout", "HEAD", "--output", "-", "--", "a"]);
        assert_eq!(out.status.success(), !published, "{point}");
        s.ok(&["verify"]);
    }
}
#[test]
fn unexpected_external_edit_during_recovery_preserves_backups() {
    let s = two_versions();
    crash(&s, &["checkout", "HEAD~1", "--", "."], "install-0");
    s.write("a", b"external");
    assert_eq!(s.run(&["recover"]).status.code(), Some(3));
    assert_eq!(s.read("a"), b"external");
    let journal_dir = fs::read_dir(s.0.join(".dvn/transactions"))
        .unwrap()
        .map(Result::unwrap)
        .find(|e| e.file_type().unwrap().is_dir())
        .unwrap()
        .path();
    assert_eq!(fs::read(journal_dir.join("old-0")).unwrap(), b"updated");
    s.remove("a");
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"updated");
}
#[test]
fn published_checkout_recovers_after_later_edits() {
    for edit in ["edit", "delete"] {
        for writer in [true, false] {
            let s = two_versions();
            crash(&s, &["checkout", "HEAD~1", "--", "."], "after-head");
            match edit {
                "edit" => s.write("a", b"later edit"),
                _ => s.remove("a"),
            }
            if writer {
                s.ok(&["recover"]);
            }
            assert!(s.ok(&["log"]).contains("second"));
            assert!(!s.0.join(".dvn/transactions/active").exists());
            assert_eq!(
                fs::read_dir(s.0.join(".dvn/transactions")).unwrap().count(),
                0
            );
            match edit {
                "edit" => assert_eq!(s.read("a"), b"later edit"),
                _ => assert!(!s.0.join("a").exists()),
            }
            assert_eq!(s.read("b"), b"b");
            s.ok(&["checkout", "HEAD", "--output", "out", "--", "a"]);
            assert_eq!(s.read("out"), b"updated");
            s.ok(&["verify"]);
        }
    }
}
#[test]
fn edits_before_any_rename_do_not_block_recovery() {
    for point in ["plan", "staged-0", "staged-1"] {
        let s = two_versions();
        let head = s.read(".dvn/HEAD");
        crash(&s, &["checkout", "HEAD~1", "--", "."], point);
        s.write("a", b"later edit");
        s.remove("b");
        s.ok(&["recover"]);
        assert_eq!(s.read("a"), b"later edit");
        assert!(!s.0.join("b").exists());
        assert_eq!(s.read(".dvn/HEAD"), head);
        s.ok(&["checkout", "--force", "HEAD", "--", "."]);
        assert_eq!(s.read("a"), b"updated");
        assert_eq!(s.read("b"), b"updated");
    }
    // Deleting a whole directory leaves nothing in the way of putting files back.
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("dir")).unwrap();
    s.write("dir/x", b"one");
    s.ok(&["add", "--", "dir/x"]);
    s.ok(&["commit", "-a", "-m", "one"]);
    s.write("dir/x", b"two");
    s.ok(&["commit", "-a", "-m", "two"]);
    crash(&s, &["checkout", "HEAD~1", "--", "."], "install-0");
    fs::remove_dir_all(s.0.join("dir")).unwrap();
    s.ok(&["recover"]);
    assert_eq!(s.read("dir/x"), b"two");
    // A file created at a path that the interrupted checkout meant to add stays put.
    let s = two_versions();
    s.ok(&["rm", "--cached", "--", "a"]);
    s.ok(&["commit", "-a", "-m", "untrack"]);
    s.remove("a");
    crash(&s, &["checkout", "HEAD~1", "--", "."], "staged-0");
    s.write("a", b"mine");
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"mine");
}
#[test]
fn history_stays_readable_during_recovery_conflict() {
    let s = two_versions();
    crash(&s, &["checkout", "HEAD~1", "--", "."], "install-0");
    s.write("a", b"external");
    for args in [
        &["log"][..],
        &["verify"],
        &["diff", "HEAD~1", "HEAD"],
        &["checkout", "HEAD", "--output", "out", "--", "a"],
    ] {
        let out = s.run(args);
        assert!(out.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("warning[recovery-blocked]"),
            "{args:?}"
        );
    }
    assert_eq!(s.read("out"), b"updated");
    for args in [
        &["commit", "-a", "-m", "no"][..],
        &["gc"],
        &["add", "--", "b"],
    ] {
        assert_eq!(s.run(args).status.code(), Some(3), "{args:?}");
    }
    assert_eq!(s.read("a"), b"external");
}
#[test]
fn read_only_files_can_be_replaced() {
    let lock = |s: &Sandbox, on: bool| {
        for p in ["a", "b"] {
            let path = s.0.join(p);
            let mut mode = fs::metadata(&path).unwrap().permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            mode.set_readonly(on);
            fs::set_permissions(path, mode).unwrap();
        }
    };
    let s = two_versions();
    lock(&s, true);
    s.ok(&["checkout", "HEAD~1", "--", "."]);
    assert_eq!(s.read("a"), b"a");
    s.ok(&["checkout", "--force", "HEAD", "--", "."]);
    lock(&s, true);
    crash(&s, &["checkout", "HEAD~1", "--", "."], "install-0");
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"updated");
    crash(&s, &["checkout", "HEAD~1", "--", "."], "after-head");
    s.ok(&["recover"]);
    assert_eq!(s.read("b"), b"b");
    assert_eq!(
        fs::read_dir(s.0.join(".dvn/transactions")).unwrap().count(),
        0
    );
    s.ok(&["verify"]);
}
#[test]
fn commit_killed_between_metadata_renames_can_be_retried() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let names: Vec<_> = (0..300).map(|n| format!("part {n}")).collect();
    let mut add = vec!["add", "--"];
    for (n, name) in names.iter().enumerate() {
        s.write(name, format!("contents {n}").as_bytes());
        add.push(name);
    }
    // The records are written when the files are staged.
    crash(&s, &add, "record-renamed");
    assert_eq!(s.ok(&["log"]), "no commits yet\n");
    s.ok(&add);
    s.ok(&["commit", "-m", "retried"]);
    s.ok(&["verify"]);
    s.ok(&["gc"]);
    assert!(
        fs::read_dir(s.0.join(".dvn/manifests")).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("tmp-"))
    );
    s.ok(&["checkout", "HEAD", "--output", "out", "--", "part 299"]);
    assert_eq!(s.read("out"), b"contents 299");
}
#[test]
fn unchanged_commit_refreshes_status_after_checkout() {
    let s = two_versions();
    s.ok(&["checkout", "HEAD~1", "--", "."]);
    s.ok(&["commit", "-a", "-m", "back"]);
    s.ok(&["checkout", "--force", "HEAD", "--", "."]);
    s.ok(&["revert", "HEAD"]);
    assert!(
        s.ok(&["commit", "-a", "-m", "none"])
            .starts_with("unchanged ")
    );
    assert_eq!(s.ok(&["status"]), "on main\nclean: 2 files\n");
}
fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut x = seed;
    let mut bytes = vec![0; len];
    for word in bytes.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        word.copy_from_slice(&x.to_le_bytes()[..word.len()]);
    }
    bytes
}
/// The one file that a comparison in JSON tells about.
fn file_line(text: &str) -> serde_json::Value {
    let line = text.lines().next().unwrap();
    assert!(line.starts_with("{\"type\":\"file\","), "{text}");
    serde_json::from_str(line).unwrap()
}
// Rebuild the new bytes from the old ones and the reported edits alone.
fn replay(file: &serde_json::Value, old: &[u8], new: &[u8]) -> Vec<u8> {
    let bound = |v: &serde_json::Value, i: usize| v[i].as_u64().unwrap() as usize;
    let mut out = Vec::new();
    let (mut at, mut removed, mut inserted) = (0, 0, 0);
    for edit in file["byte_edits"].as_array().unwrap() {
        let (x, y) = (&edit["old"], &edit["new"]);
        out.extend_from_slice(&old[at..bound(x, 0)]);
        assert_eq!(out.len(), bound(y, 0));
        out.extend_from_slice(&new[bound(y, 0)..bound(y, 1)]);
        at = bound(x, 1);
        removed += at - bound(x, 0);
        inserted += bound(y, 1) - bound(y, 0);
    }
    out.extend_from_slice(&old[at..]);
    assert_eq!(file["edited_old_bytes"], removed);
    assert_eq!(file["edited_new_bytes"], inserted);
    assert_eq!(file["byte_edits_truncated"], false);
    out
}
#[test]
fn byte_edits_replay_to_the_new_file() {
    let old = noise(77, (3 << 20) + 129);
    let mut substitutions = old.clone();
    for at in [0, 262143, 262144, 1 << 20, old.len() - 1] {
        substitutions[at] ^= 255;
    }
    let mut inserted = vec![9];
    inserted.extend_from_slice(&old);
    let mut deleted = old.clone();
    deleted.drain(1_500_000..1_500_064);
    let mut mixed = old.clone();
    mixed.splice(400_000..400_000, *b"inserted text");
    mixed.drain(2_000_000..2_001_000);
    mixed[3_000_000] ^= 1;
    let mut appended = old.clone();
    appended.extend_from_slice(b"tail");
    // (new contents, most bytes the edit list may cover for Gear chunks)
    let cases = [
        (substitutions, 5),
        (inserted, 1),
        (deleted, 64),
        (mixed, 2 << 20),
        (appended, 4),
        (old[..1_000_001].to_vec(), old.len()),
        (vec![], old.len()),
        (noise(78, old.len()), old.len()),
    ];
    for profile in ["cdc", "fixed"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        s.write("x", &old);
        s.ok(&["add", "--", "x"]);
        s.ok(&["commit", "-a", "-m", "old"]);
        let first = s.ok(&["log"])[7..19].to_owned();
        for (new, most) in &cases {
            s.write("x", new);
            let flags = ["--bytes", "--json", "--limit", "9999999"];
            let mut working = vec!["diff"];
            working.extend(flags);
            working.push(&first);
            working.push("HEAD");
            s.ok(&["commit", "-a", "-m", "new"]);
            let stored = file_line(&s.ok(&working));
            let file = &stored;
            assert!(replay(file, &old, new) == *new, "{profile}");
            if profile == "cdc" {
                let edited = file["edited_old_bytes"]
                    .as_u64()
                    .unwrap()
                    .max(file["edited_new_bytes"].as_u64().unwrap());
                assert!(edited <= *most as u64, "{edited} > {most}");
            }
            // The same comparison against working bytes gives the same edits.
            s.ok(&["checkout", "--force", &first, "--", "."]);
            s.ok(&["commit", "-a", "-m", "old again"]);
            s.write("x", new);
            let mut live = vec!["diff"];
            live.extend(flags);
            let live = file_line(&s.ok(&live));
            assert_eq!(live, stored);
        }
    }
}
#[test]
fn long_sparse_history_stays_small() {
    let s = Sandbox::new();
    s.ok(&["init", "--profile", "fixed"]);
    let mut data = noise(5, 262144);
    s.write("x", &data);
    s.ok(&["add", "--", "x"]);
    s.ok(&["commit", "-a", "-m", "0"]);
    let mut versions = vec![data.clone()];
    for n in 1..=30 {
        data[(n * 7919) % 262144] ^= 255;
        s.write("x", &data);
        s.ok(&["commit", "-a", "-m", "next"]);
        versions.push(data.clone());
    }
    let stored = || -> u64 {
        fs::read_dir(s.0.join(".dvn/packs"))
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len())
            .sum()
    };
    assert!(stored() < 300_000, "{}", stored());
    s.ok(&["gc"]);
    s.ok(&["verify"]);
    for n in [0, 1, 2, 3, 17, 30] {
        let rev = format!("HEAD~{}", 30 - n);
        s.ok(&["checkout", &rev, "--output", "out", "--", "x"]);
        assert!(s.read("out") == versions[n], "generation {n}");
        s.remove("out");
    }
}
#[test]
fn superseded_states_are_pruned() {
    let s = two_versions();
    for n in 0..12 {
        s.write("a", format!("version {n}").as_bytes());
        s.ok(&["commit", "-a", "-m", "next"]);
    }
    s.ok(&["checkout", "HEAD~3", "--", "."]);
    s.ok(&["checkout", "--force", "HEAD", "--", "."]);
    assert!(fs::read_dir(s.0.join(".dvn/states")).unwrap().count() <= 2);
    s.ok(&["verify"]);
}
#[test]
fn dirty_missing_and_untracked_collisions() {
    let s = two_versions();
    s.write("a", b"dirty");
    assert_eq!(
        s.run(&["checkout", "HEAD~1", "--", "."]).status.code(),
        Some(3)
    );
    assert_eq!(s.read("a"), b"dirty");
    assert_eq!(s.run(&["revert", "HEAD"]).status.code(), Some(3));
    s.remove("a");
    assert_eq!(s.run(&["commit", "-m", "oops"]).status.code(), Some(3));
    assert_eq!(
        s.run(&["checkout", "HEAD", "--", "a"]).status.code(),
        Some(3)
    );
    s.ok(&["checkout", "--force", "HEAD", "--", "a"]);
    assert_eq!(s.read("a"), b"updated");
    s.ok(&["rm", "--cached", "--", "a"]);
    s.ok(&["commit", "-a", "-m", "untrack"]);
    assert_eq!(s.read("a"), b"updated");
    assert_eq!(
        s.run(&["checkout", "--force", "HEAD~1", "--", "."])
            .status
            .code(),
        Some(3)
    );
    assert_eq!(
        s.run(&["checkout", "HEAD~1", "--output", "b", "--", "a"])
            .status
            .code(),
        Some(3)
    );
    s.remove("a");
    s.ok(&["checkout", "HEAD~1", "--", "a"]);
    s.ok(&["commit", "-a", "-m", "track again"]);
    s.ok(&["checkout", "HEAD~1", "--", "."]);
    assert!(!s.0.join("a").exists());
    assert_eq!(s.read("b"), b"updated");
}
#[test]
fn any_two_files_are_compared() {
    let s = Sandbox::new();
    let rows: Vec<String> = (0..50_000)
        .map(|i| format!("{i},n{},{}", i * 7 % 1000, i * 37 % 1000))
        .collect();
    let text = |rows: &[String]| format!("id,name,amount\n{}\n", rows.join("\n"));
    let mut edit = rows.clone();
    edit[40_000] = "40000,changed,1".into();
    edit.remove(10);
    s.write("old.csv", text(&rows).as_bytes());
    fs::create_dir(s.0.join("sub")).unwrap();
    s.write("sub/new.csv", text(&edit).as_bytes());
    s.write("same.csv", text(&rows).as_bytes());
    s.write("empty.csv", b"");
    let rows = "rows: 0 added, 1 removed, 1 changed (";
    let fail = |args: &[&str], code: i32, part: &str| {
        let out = s.run(args);
        let message = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {message}");
        assert!(message.contains(part), "{args:?}: {message}");
        assert!(out.stdout.is_empty());
    };
    // There is no repository here.
    let two = ["diff", "--files", "old.csv", "sub/new.csv"];
    let found = s.ok(&two);
    let (title, below) = found.split_once('\n').unwrap();
    let start = format!("modified  old.csv -> sub/new.csv  {rows}");
    assert!(title.starts_with(&start), "{title}");
    assert!(below.contains("---     10  n70 ") && below.contains("n0->changed  0->1"));
    for limits in [["--threads", "1"], ["--memory", "32MiB"]] {
        assert_eq!(s.ok(&[&two[..], &limits].concat()), found);
    }
    let full = s.0.join("old.csv");
    let full = s.ok(&["diff", "--files", full.to_str().unwrap(), "sub/new.csv"]);
    assert_eq!(full.split_once('\n').unwrap().1, below);
    assert_eq!(
        s.run(&[&two[..], &["--exit-code"]].concat()).status.code(),
        Some(1)
    );
    let same = ["diff", "--exit-code", "--files", "old.csv", "same.csv"];
    assert_eq!(s.ok(&same), "identical: old.csv and same.csv\n");
    assert_eq!(
        s.ok(&[&same[..], &["--json"]].concat()),
        "{\"type\":\"end\",\"schema\":2,\"files\":0,\"compared\":1,\"different\":false,\"complete\":true}\n"
    );
    let stat = s.ok(&[&two[..], &["--stat"]].concat());
    assert!(
        stat.starts_with("modified  old.csv -> sub/new.csv  "),
        "{stat}"
    );
    assert!(stat.ends_with(" chunks not in the old version\n"), "{stat}");
    let json = s.ok(&[&two[..], &["--json", "--bytes"]].concat());
    assert!(json.contains("\"path\":\"sub/new.csv\"") && json.contains("\"old_path\":\"old.csv\""));
    assert!(json.contains("\"byte_edits\":[{") && !json.contains("repository_misses"));
    assert!(
        s.ok(&["diff", "--files", "empty.csv", "old.csv"])
            .starts_with("modified  empty.csv")
    );
    s.write("p.parquet", b"PAR1\0\0\0\0PAR1");
    for pair in [["old.csv", "p.parquet"], ["p.parquet", "old.csv"]] {
        let found = s.ok(&[&["diff", "--files"][..], &pair].concat());
        assert!(
            found.contains("\n  rows are not compared: the versions are in different formats\n"),
            "{found}"
        );
    }
    fail(&["diff", "--files", "old.csv", "gone.csv"], 5, "gone.csv: ");
    fail(
        &["diff", "--files", "old.csv", "sub"],
        2,
        "sub: this is no file",
    );
    fail(&["diff", "--files", "old.csv"], 2, "");
    fail(
        &["diff", "--files", "old.csv", "same.csv", "--", "a"],
        2,
        "",
    );
    fail(
        &["diff", "old.csv", "same.csv"],
        2,
        "dvn diff --no-index old.csv same.csv",
    );
    assert!(!s.0.join(".dvn").exists());

    s.ok(&["init"]);
    s.ok(&["add", "--", "old.csv", "sub/new.csv"]);
    s.ok(&["commit", "-a", "-m", "both"]);
    s.write("old.csv", b"id\n1\n");
    s.ok(&["commit", "-a", "-m", "other"]);
    let stored = s.ok(&["diff", "HEAD~1:old.csv", "HEAD:sub/new.csv"]);
    let start = format!("modified  HEAD~1:old.csv -> HEAD:sub/new.csv  {rows}");
    assert!(stored.starts_with(&start), "{stored}");
    assert_eq!(stored.split_once('\n').unwrap().1, below);
    assert!(
        s.ok(&["diff", "HEAD~1:sub/new.csv", "HEAD:sub/new.csv"])
            .starts_with("identical: ")
    );
    fail(&["diff", "HEAD:old.csv", "HEAD"], 2, "expected REV:PATH");
    fail(
        &["diff", "HEAD:old.csv", "HEAD:gone.csv"],
        2,
        "HEAD has no file gone.csv",
    );
    fail(
        &["diff", "HEAD:old.csv", "HEAD:old.csv", "--", "old.csv"],
        2,
        "already names",
    );
    fail(
        &["diff", "old.csv", "same.csv"],
        2,
        "dvn diff --no-index old.csv same.csv",
    );
}
#[test]
fn diff_lists_the_rows_that_differ() {
    for profile in ["cdc", "fixed"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        let rows: Vec<String> = (0..60_000)
            .map(|i| format!("{i},n{},{}.{:02}", i * 7 % 1000, i * 37 % 1000, i % 100))
            .collect();
        let text = |head: &str, rows: &[String]| format!("{head}\n{}\n", rows.join("\n"));
        let old = text("id,name,amount", &rows);
        s.write("t.csv", old.as_bytes());
        s.write("b.bin", &[0, 1, 2, 3]);
        s.ok(&["add", "--", "t.csv", "b.bin"]);
        s.ok(&["commit", "-a", "-m", "old"]);
        let mut edit = rows.clone();
        edit[45_000] = "45000,changed,1.00".into();
        edit.insert(30_000, "X,added,2.00".into());
        edit.remove(10);
        let new = text("id,name,amount", &edit);
        s.write("t.csv", new.as_bytes());
        s.write("b.bin", &[0, 1, 9, 3]);
        s.write("new.csv", b"a,b\n1,2\n");
        s.ok(&["add", "--", "new.csv"]);
        // The first line is row 1. A removed row has its number in the old version.
        let group = |n: usize| match n {
            0..1000 => n.to_string(),
            1000..1_000_000 => format!("{},{:03}", n / 1000, n % 1000),
            _ => format!("{},{:03},{:03}", n / 1_000_000, n / 1000 % 1000, n % 1000),
        };
        let expected = format!(
            "modified  b.bin  bytes: 4 replaced by 4 (4 -> 4 bytes)\n  \
             rows are not compared: the file is not lines of text\n  \
             to list the edits: --bytes\n\
             added  new.csv  8 bytes\n\
             modified  t.csv  rows: 1 added, 1 removed, 1 changed ({} -> {} bytes)\n  \
             changed in: name (1), amount (1)\n\
             \x20 #    line  @@   id     name         amount\n\
             \x20 1      12  ---  10     n70          370.10\n\
             \x20 2  30,001  +++  X      added        2.00\n\
             \x20 3  45,002  ->   45000  n0->changed  0.00->1.00\n",
            group(old.len()),
            group(new.len()),
        );
        // With HEAD, as the file that was added is staged and so no change to the index.
        assert_eq!(s.ok(&["diff", "HEAD"]), expected, "{profile}");
        assert_eq!(s.run(&["diff", "--exit-code"]).status.code(), Some(1));
        s.ok(&["commit", "-a", "-m", "new"]);
        assert_eq!(s.ok(&["diff"]), "identical: 3 files\n");
        // The same from the repository alone, whatever the workers and the memory.
        for limits in [
            &[][..],
            &["--threads", "1"],
            &["--threads", "3", "--memory", "32"],
        ] {
            let args = [limits, &["diff", "HEAD~1", "HEAD"]].concat();
            assert_eq!(s.ok(&args), expected, "{profile} {limits:?}");
        }
        let few = s.ok(&["diff", "--limit", "1", "HEAD~1", "HEAD", "--", "t.csv"]);
        assert!(
            few.ends_with(
                "\n  changed in: name (1), amount (1)\n\
                 \x20 #  line  @@   id  name  amount\n\
                 \x20 1    12  ---  10  n70   370.10\n\
                 \x20 change 1 of 3. Next: --changes 2\n"
            ),
            "{few}"
        );
        let stat = s.ok(&["diff", "--stat", "HEAD~1", "HEAD", "--", "t.csv"]);
        assert!(
            stat.contains(" unchanged, ") && stat.lines().count() == 1,
            "{stat}"
        );

        // Many edits in every chunk: the changed part is long and is compared in parts.
        let row = |i: usize| format!("{i},n{},{},steady-filler", i % 977, i * 31 % 100_000);
        let rows: Vec<String> = (0..600_000).map(row).collect();
        s.write("t.csv", text("id,name,amount,note", &rows).as_bytes());
        s.ok(&["commit", "-a", "-m", "long"]);
        let mut edit = Vec::with_capacity(rows.len());
        let (mut added, mut removed, mut changed) = (0, 0, 0);
        for (i, row) in rows.iter().enumerate() {
            match i % 900 {
                150 => {
                    changed += 1;
                    edit.push(format!("{i},other,1,steady-filler"))
                }
                450 => {
                    added += 1;
                    edit.extend([format!("N{i},new,2,steady-filler"), row.clone()])
                }
                750 => removed += 1,
                _ => edit.push(row.clone()),
            }
        }
        s.write("t.csv", text("id,name,amount,note", &edit).as_bytes());
        let found = s.ok(&["diff", "--limit", "3"]);
        let expected = format!(
            "rows: {added} added, {removed} removed, {changed} changed ({} -> {} bytes)\n\
             \x20 changed in: name ({changed}), amount ({changed})\n\
             \x20 #  line  @@   id    name         amount   note\n\
             \x20 1   152  ->   150   n150->other  4650->1  steady-filler\n\
             \x20 2   452  +++  N450  new          2        steady-filler\n\
             \x20 3   752  ---  750   n750         23250    steady-filler\n\
             \x20 changes 1 to 3 of {}. Next: --changes 4:6\n",
            group(text("id,name,amount,note", &rows).len()),
            group(text("id,name,amount,note", &edit).len()),
            group(added + removed + changed),
        );
        assert_eq!(found, format!("modified  t.csv  {expected}"), "{profile}");
        assert_eq!(
            s.ok(&["--threads", "1", "--memory", "32", "diff", "--limit", "3"]),
            found
        );
        // Rows are counted only on request once that reads much. Here it reads little.
        assert_eq!(s.ok(&["diff", "--numbers", "--limit", "3"]), found);
    }
}
#[test]
fn diff_tells_rows_from_other_content() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let files: [(&str, &[u8], &[u8], &str); 8] = [
        // No line break at the end, and one that is added.
        (
            "end",
            b"a,1\nb,2",
            b"a,1\nb,2\nc,3\n",
            "rows: 1 added, 0 removed, 1 changed (7 -> 12 bytes)\n  changed in: the line break only (1)\n  the last line of the old version has no line break\n  #  line  @@   1  2\n  2     3  +++  c  3\n  1 change is of the line break only and not listed: --full\n",
        ),
        (
            "crlf",
            b"a,1\r\nb,2\r\n",
            b"a,1\r\nb,3\r\n",
            "rows: 0 added, 0 removed, 1 changed (10 -> 10 bytes)\n  changed in: column 2 (1)\n  #  line  @@   1  2\n  1     2  ->   b  2->3\n",
        ),
        // Rows that only went from one kind of line break to the other are counted.
        (
            "breaks",
            b"a,1\r\nb,2\r\nc,3\r\n",
            b"a,1\nb,9\nc,3\n",
            "rows: 0 added, 0 removed, 3 changed (15 -> 12 bytes)\n  changed in: column 2 (1), the line break only (2)\n  #  line  @@   1  2\n  2     2  ->   b  2->9\n  2 changes are of the line break only and not listed: --full\n",
        ),
        // A separator between quotes belongs to its field, and a tab can separate too.
        (
            "quoted",
            b"k\tv\n1\t\"a\tb\"\n",
            b"k\tv\n1\t\"a\tc\"\n",
            "rows: 0 added, 0 removed, 1 changed (12 -> 12 bytes)\n  changed in: v (1)\n  #  line  @@   k  v\n  1     2  ->   1  \"a\\tb\"->\"a\\tc\"\n",
        ),
        // Lines without fields are compared as lines.
        (
            "words",
            b"one\ntwo\nthree\n",
            b"one\n2\nthree\n",
            "rows: 1 added, 1 removed, 0 changed (14 -> 12 bytes)\n  #  line  @@\n  1     2  ---  two\n  2     2  +++  2\n",
        ),
        // What would move the cursor of a terminal is written out.
        (
            "escape",
            b"a,1\n",
            b"a,\x1b[2J\n",
            "rows: 0 added, 0 removed, 1 changed (4 -> 7 bytes)\n  changed in: column 2 (1)\n  #  line  @@   1  2\n  1     1  ->   a  1->\\u{1b}[2J\n",
        ),
        (
            "empty",
            b"a,1\n",
            b"",
            "rows: 0 added, 1 removed, 0 changed (4 -> 0 bytes)\n  #  line  @@   1  2\n  1     1  ---  a  1\n",
        ),
        // A column that every row gained is named once.
        (
            "wider",
            b"id,v\n1,2\n",
            b"id,v,w\n1,2,3\n",
            "rows: 0 added, 0 removed, 0 changed; columns: w added (9 -> 13 bytes)\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  all other values are unchanged\n           !           +++\n  #  line  @@   id  v  w\n",
        ),
    ];
    for (name, old, _, _) in files {
        s.write(name, old);
        s.ok(&["add", "--", name]);
    }
    s.ok(&["commit", "-a", "-m", "old"]);
    for (name, _, new, expected) in files {
        s.write(name, new);
        assert_eq!(
            s.ok(&["diff", "--", name]),
            format!("modified  {name}  {expected}"),
            "{name}"
        );
    }
    s.ok(&["commit", "-a", "-m", "new"]);
    for (name, _, _, expected) in files {
        let found = s.ok(&["diff", "HEAD~1", "HEAD", "--", name]);
        assert_eq!(found, format!("modified  {name}  {expected}"), "{name}");
    }
}
#[test]
fn diff_compares_lines_longer_than_chunks() {
    for profile in ["cdc", "fixed"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        let mut x = 11u32;
        let mut bytes = |n: usize, letters: bool| -> Vec<u8> {
            (0..n)
                .map(|_| {
                    x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                    let byte = (x >> 24) as u8;
                    if letters { b'a' + byte % 26 } else { byte }
                })
                .collect()
        };
        // One line of 3 MiB between short ones. It changes in two places, with chunks
        // that stay as they were between them.
        let mut long = b"first\nsecond\n".to_vec();
        long.extend(bytes(3 << 20, true));
        long.extend(b"\nfourth\nfifth\n");
        let other = bytes(2 << 20, false);
        s.write("long", &long);
        s.write("other", &other);
        s.ok(&["add", "--", "long", "other"]);
        s.ok(&["commit", "-a", "-m", "old"]);
        let (mut long, mut other) = (long, other);
        for at in [50 << 10, 2900 << 10] {
            long[13 + at] = b'A';
            other[at / 2] ^= 0x55;
        }
        s.write("long", &long);
        s.write("other", &other);
        let found = s.ok(&["diff"]);
        let lines: Vec<&str> = found.lines().collect();
        assert_eq!(long.len(), 3_145_755);
        let rows =
            "modified  long  rows: 1 added, 1 removed, 0 changed (3,145,755 -> 3,145,755 bytes)";
        assert_eq!(lines[0], rows, "{profile}");
        assert_eq!(lines[1], "  #  line  @@");
        for (line, start) in lines[2..4]
            .iter()
            .zip(["  1     3  ---  ", "  2     3  +++  "])
        {
            assert!(line.starts_with(start) && line.ends_with('…'), "{line}");
            assert_eq!(line.chars().count(), 120);
        }
        assert_eq!(lines[4], "  2 values shortened: --full");
        assert!(lines[5].starts_with("modified  other  bytes: "));
        assert!(lines[5].ends_with(" (2,097,152 -> 2,097,152 bytes)"));
        let why = "  rows are not compared: the file is not lines of text";
        assert_eq!(lines[6..], [why, "  to list the edits: --bytes"], "{found}");
        s.ok(&["commit", "-a", "-m", "new"]);
        for threads in ["1", "4"] {
            let stored = s.ok(&["--threads", threads, "diff", "HEAD~1", "HEAD"]);
            assert_eq!(stored, found, "{profile} {threads}");
        }
        // A zero byte in a changed row far from the first change, before or after a long
        // line that changed in two places: not lines of text, whichever worker is first.
        let rows: Vec<u8> = (0..20_000)
            .flat_map(|n| format!("{n},row,{}\n", n * 7).into_bytes())
            .collect();
        let zero = rows.len() - 9;
        let before = [rows.as_slice(), &long[13..]].concat();
        let after = [&long[..long.len() - 13], rows.as_slice()].concat();
        s.write("before", &before);
        s.write("after", &after);
        s.ok(&["add", "--", "before", "after"]);
        s.ok(&["commit", "-a", "-m", "mixed"]);
        let (mut before, mut after) = (before, after);
        before[4] = b'x';
        before[zero] = 0;
        let end = after.len() - rows.len();
        after[end + zero] = 0;
        for at in [50 << 10, 2900 << 10] {
            before[rows.len() + at] = b'B';
            after[13 + at] = b'B';
        }
        s.write("before", &before);
        s.write("after", &after);
        for threads in ["1", "4"] {
            let found = s.ok(&["--threads", threads, "diff"]);
            let lines: Vec<&str> = found.lines().collect();
            assert_eq!(lines.len(), 6, "{profile} {threads} {found}");
            for (part, name) in lines.chunks(3).zip(["after", "before"]) {
                assert!(
                    part[0].starts_with(&format!("modified  {name}  bytes: ")),
                    "{found}"
                );
                assert_eq!(part[1..], [why, "  to list the edits: --bytes"], "{found}");
            }
        }
    }
}
/// Damage the first chunk of the pack with this many bytes of payload.
fn damage_pack(s: &Sandbox, chunks: u64, bytes: u64) {
    use std::io::{Read, Seek, SeekFrom, Write};
    let pack = fs::read_dir(s.0.join(".dvn/packs"))
        .unwrap()
        .map(Result::unwrap)
        .find(|e| {
            e.path().extension().is_some_and(|v| v == "pack")
                && e.metadata().unwrap().len() == 8 + 36 * chunks + bytes + 48
        })
        .unwrap();
    let mut f = fs::File::options()
        .read(true)
        .write(true)
        .open(pack.path())
        .unwrap();
    f.seek(SeekFrom::Start(44)).unwrap();
    let mut byte = [0];
    f.read_exact(&mut byte).unwrap();
    f.seek(SeekFrom::Start(44)).unwrap();
    f.write_all(&[byte[0] ^ 1]).unwrap();
}
#[test]
fn fsck_names_a_damaged_file_before_the_first_commit() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("a", b"only staged");
    s.ok(&["add", "a"]);
    damage_pack(&s, 1, 11);
    let out = s.run(&["fsck"]);
    assert_eq!(out.status.code(), Some(4));
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(said.contains("1 version of a file"), "{said}");
    assert!(said.contains(":index  a"), "{said}");
}
#[test]
fn fsck_reports_distinct_staged_and_committed_versions() {
    let s = two_versions();
    s.write("a", b"only staged");
    s.ok(&["add", "a"]);
    damage_pack(&s, 1, 11);
    damage_pack(&s, 1, 7);
    let out = s.run(&["verify", "--json"]);
    assert_eq!(out.status.code(), Some(4));
    let said = String::from_utf8(out.stdout).unwrap();
    assert!(said.contains(r#""damaged":3"#), "{said}");
    assert!(said.contains(r#""path":"a","commit":":index""#), "{said}");
    assert_eq!(said.matches(r#""path":"a""#).count(), 2, "{said}");
    assert_eq!(said.matches(r#""path":"b""#).count(), 1, "{said}");
}
#[test]
fn fsck_repairs_only_from_matching_bytes() {
    for profile in ["fixed", "cdc"] {
        for storage in ["raw", "compact"] {
            let s = Sandbox::new();
            s.ok(&["init", "--profile", profile, "--storage", storage]);
            s.write("a", b"original");
            s.ok(&["add", "a"]);
            s.ok(&["commit", "-m", "first"]);
            let head = s.read(".dvn/HEAD");
            damage_pack(&s, 1, 8);
            s.write("a", b"modified");
            assert_eq!(s.run(&["fsck", "--repair"]).status.code(), Some(4));
            assert_eq!(s.read("a"), b"modified");
            assert_eq!(s.run(&["fsck"]).status.code(), Some(4));
            s.write("a", b"original");
            assert_eq!(s.run(&["fsck"]).status.code(), Some(4));
            s.ok(&["fsck", "--repair"]);
            s.ok(&["fsck"]);
            s.ok(&["fsck", "--repair"]);
            assert_eq!(s.read(".dvn/HEAD"), head);
            assert_eq!(s.read("a"), b"original");
            assert_eq!(
                s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
                "original"
            );
        }
    }
}
#[test]
fn fsck_repairs_a_compressed_staged_file() {
    let s = Sandbox::new();
    s.ok(&["init", "--storage", "compact"]);
    let bytes = vec![0; 65536];
    s.write("a", &bytes);
    s.ok(&["add", "a"]);
    let head = s.read(".dvn/HEAD");
    damage_pack(&s, 1, 1);
    s.ok(&["verify", "--repair", "--json"]);
    assert_eq!(s.read(".dvn/HEAD"), head);
    s.ok(&["commit", "-m", "first"]);
    s.ok(&["fsck"]);
    assert_eq!(s.read("a"), bytes);
}
#[test]
fn fsck_restores_a_table_stored_by_columns() {
    let s = Sandbox::new();
    s.ok(&["init", "--storage", "compact", "--profile", "fixed"]);
    let csv = format!("column,measure\n{}", "0102,1119289\n".repeat(14000));
    s.write("a.csv", csv.as_bytes());
    s.ok(&["add", "a.csv"]);
    let (name, size) = pack_list(&s)
        .into_iter()
        .find(|(p, _)| p.to_string_lossy().ends_with(".pack"))
        .unwrap();
    assert!(size < 1024);
    let pack = s.0.join(".dvn/packs").join(name);
    let original = fs::read(&pack).unwrap();
    damage_pack(&s, 1, size - 8 - 36 - 48);
    s.ok(&["fsck", "--repair"]);
    assert_eq!(fs::read(&pack).unwrap(), original);
    s.ok(&["fsck"]);
}
#[test]
fn fsck_can_repair_a_chunk_beside_uncommitted_edits() {
    let s = Sandbox::new();
    s.ok(&["init", "--storage", "raw", "--profile", "fixed"]);
    let original = noise(57, 300_000);
    s.write("a", &original);
    s.ok(&["add", "a"]);
    s.ok(&["commit", "-m", "first"]);
    damage_pack(&s, 2, original.len() as u64);
    let mut edited = original.clone();
    edited[290_000] ^= 1;
    s.write("a", &edited);
    s.ok(&["fsck", "--repair"]);
    assert_eq!(s.read("a"), edited);
    let out = s.run(&["checkout", "HEAD", "--output", "-", "--", "a"]);
    assert!(out.status.success());
    assert!(out.stdout == original);
}
#[test]
fn fsck_can_rebuild_a_patch_from_its_base() {
    let s = Sandbox::new();
    s.ok(&["init", "--storage", "compact", "--profile", "fixed"]);
    let mut bytes = noise(53, 100_000);
    s.write("a", &bytes);
    s.ok(&["add", "a"]);
    s.ok(&["commit", "-m", "first"]);
    bytes[300] ^= 1;
    s.write("a", &bytes);
    s.ok(&["commit", "-am", "second"]);
    let pack = fs::read_dir(s.0.join(".dvn/packs"))
        .unwrap()
        .map(Result::unwrap)
        .find(|e| {
            e.path().extension().is_some_and(|v| v == "pack") && e.metadata().unwrap().len() < 200
        })
        .unwrap()
        .path();
    let original = fs::read(&pack).unwrap();
    let mut damaged = original.clone();
    damaged[original.len() - 49] ^= 1;
    fs::write(&pack, damaged).unwrap();
    assert_eq!(s.run(&["fsck"]).status.code(), Some(4));
    s.ok(&["fsck", "--repair"]);
    assert_eq!(fs::read(&pack).unwrap(), original);
    s.ok(&["fsck"]);
}
#[test]
fn an_interrupted_repair_can_be_repeated() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    for (path, bytes) in [("a", "first"), ("b", "second")] {
        s.write(path, bytes.as_bytes());
        s.ok(&["add", path]);
        s.ok(&["commit", "-m", path]);
        damage_pack(&s, 1, bytes.len() as u64);
    }
    let head = s.read(".dvn/HEAD");
    crash(&s, &["fsck", "--repair"], "repair-renamed");
    let out = s.run(&["fsck", "--json"]);
    assert_eq!(out.status.code(), Some(4));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .contains(r#""damaged":1"#)
    );
    s.ok(&["fsck", "--repair"]);
    s.ok(&["fsck"]);
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(s.read("a"), b"first");
    assert_eq!(s.read("b"), b"second");
}
#[test]
fn fsck_checks_the_whole_repair_before_installing_any_pack() {
    let s = two_versions();
    damage_pack(&s, 1, 7);
    damage_pack(&s, 2, 2);
    // The working files only hold the latest version.
    let head = s.read(".dvn/HEAD");
    assert_eq!(s.run(&["fsck", "--repair"]).status.code(), Some(4));
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(
        s.run(&["checkout", "HEAD", "--output", "-", "--", "a"])
            .status
            .code(),
        Some(4)
    );
    assert_eq!(fs::read_dir(s.0.join(".dvn/tmp")).unwrap().count(), 0);
    damage_pack(&s, 2, 2);
    s.ok(&["fsck", "--repair"]);
    s.ok(&["fsck"]);
    assert_eq!(s.read(".dvn/HEAD"), head);
}
#[test]
fn corrupt_payload_is_reported_and_never_installed() {
    let s = two_versions();
    damage_pack(&s, 2, 2);
    // The summary needs no content. Rows are read from it, so they find the damage.
    assert!(
        s.ok(&["diff", "--stat", "HEAD~1", "HEAD"])
            .contains("modified")
    );
    assert_eq!(s.run(&["diff", "HEAD~1", "HEAD"]).status.code(), Some(4));
    assert_eq!(s.run(&["verify"]).status.code(), Some(4));
    assert_eq!(
        s.run(&["checkout", "HEAD~1", "--", "."]).status.code(),
        Some(4)
    );
    assert_eq!(s.read("a"), b"updated");
    assert_eq!(
        s.run(&["checkout", "HEAD~1", "--output", "export", "--", "a"])
            .status
            .code(),
        Some(4)
    );
    assert!(!s.0.join("export").exists());
}
#[test]
fn add_and_commit_refuse_to_reuse_a_damaged_chunk() {
    for profile in ["fixed", "cdc"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        s.write("a", b"first");
        s.ok(&["add", "a"]);
        s.ok(&["commit", "-m", "first"]);
        s.write("a", b"second");
        s.ok(&["commit", "-am", "second"]);
        s.write("a", b"first");
        damage_pack(&s, 1, 5);
        let head = s.read(".dvn/HEAD");
        for args in [
            &["add", "a"][..],
            &["commit", "-am", "third"],
            &["commit", "-m", "third", "--", "a"],
        ] {
            let out = s.run(args);
            assert_eq!(out.status.code(), Some(4), "{profile} {args:?}: {out:?}");
            assert_eq!(s.read(".dvn/HEAD"), head);
            assert_eq!(s.read("a"), b"first");
        }
        // A path outside the selection does not stand in the way.
        s.write("b", b"another file");
        s.ok(&["add", "b"]);
        s.ok(&["commit", "-m", "just b"]);
        assert_eq!(
            s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
            "second"
        );
        damage_pack(&s, 1, 5);
        s.ok(&["commit", "-am", "third"]);
        s.ok(&["verify"]);
    }
}
#[test]
fn an_unchanged_file_is_checked_if_the_command_takes_it() {
    let s = two_versions();
    damage_pack(&s, 1, 7);
    let head = s.read(".dvn/HEAD");
    for args in [&["add", "a", "b"][..], &["commit", "-am", "again"]] {
        let out = s.run(args);
        assert_eq!(out.status.code(), Some(4), "{out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
    }
    // A commit of just the index does not read a or b.
    s.write("c", b"another file");
    s.ok(&["add", "c"]);
    s.ok(&["commit", "-m", "just c"]);
    damage_pack(&s, 1, 7);
    s.ok(&["verify"]);
}
#[test]
fn a_staged_commit_checks_the_saved_bytes_again() {
    let s = two_versions();
    s.write("a", b"only staged");
    s.ok(&["add", "a"]);
    let head = s.read(".dvn/HEAD");
    damage_pack(&s, 1, 11);
    assert_eq!(s.run(&["add", "a"]).status.code(), Some(4));
    s.write("a", b"later edit");
    let out = s.run(&["commit", "-m", "third"]);
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    assert_eq!(s.read(".dvn/HEAD"), head);
    damage_pack(&s, 1, 11);
    s.ok(&["commit", "-m", "third"]);
    assert_eq!(
        s.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
        "only staged"
    );
    assert_eq!(s.read("a"), b"later edit");
}
#[test]
fn a_stash_must_be_readable_before_the_working_files_go() {
    for profile in ["fixed", "cdc"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        s.write("a", b"first");
        s.ok(&["add", "a"]);
        s.ok(&["commit", "-m", "first"]);
        s.write("a", b"second");
        s.ok(&["commit", "-am", "second"]);
        // The stash reuses an old chunk, and writes a new one as well.
        s.write("a", b"first");
        s.write("b", b"staged");
        s.ok(&["add", "b"]);
        s.write("b", b"edited");
        s.write("c", b"untracked");
        damage_pack(&s, 1, 5);
        let head = s.read(".dvn/HEAD");
        let out = s.run(&["stash", "push", "-u"]);
        assert_eq!(out.status.code(), Some(4), "{out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(s.read("a"), b"first");
        assert_eq!(s.read("b"), b"edited");
        assert_eq!(s.read("c"), b"untracked");
        assert!(s.ok(&["stash", "list"]).trim().is_empty());
        // What is sound can still be stashed on its own.
        s.ok(&["stash", "push", "-u", "b", "c"]);
        s.ok(&["stash", "pop", "--index"]);
        assert_eq!(s.read("b"), b"edited");
        assert_eq!(s.read("c"), b"untracked");
        s.ok(&["restore", "b"]);
        assert_eq!(s.read("b"), b"staged");
    }
}
#[test]
fn an_unreadable_index_cannot_be_put_aside_in_a_stash() {
    let s = two_versions();
    s.write("a", b"only staged");
    s.ok(&["add", "a"]);
    s.write("a", b"updated");
    damage_pack(&s, 1, 11);
    let head = s.read(".dvn/HEAD");
    let out = s.run(&["stash", "push", "a"]);
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(s.read("a"), b"updated");
    assert!(s.ok(&["stash", "list"]).trim().is_empty());
}
#[test]
fn an_unreadable_commit_cannot_replace_the_working_copy() {
    for args in [
        &["checkout", "HEAD~1", "--", "."][..],
        &["switch", "first"],
        &["revert", "HEAD"],
        &["rm", "a", "b"],
    ] {
        let s = two_versions();
        s.ok(&["branch", "first", "HEAD~1"]);
        damage_pack(&s, 1, 7);
        let head = s.read(".dvn/HEAD");
        let out = s.run(args);
        assert_eq!(out.status.code(), Some(4), "{args:?}: {out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert!(!s.0.join(".dvn/transactions/active").exists());
        for p in ["a", "b"] {
            assert_eq!(s.read(p), b"updated");
        }
        s.ok(&["rm", "--cached", "a"]);
        assert_eq!(s.read("a"), b"updated");
    }
}
#[test]
fn subdirectory_paths_revision_prefixes_and_format_rejection() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("資料")).unwrap();
    s.write("資料/test file", b"");
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(args)
            .current_dir(s.0.join("資料"))
            .output()
            .unwrap()
    };
    assert_eq!(call(&["init"]).status.code(), Some(3));
    assert!(call(&["add", "--", "test file"]).status.success());
    let done = s.ok(&["commit", "-a", "-m", "empty file"]);
    let tip = done.strip_prefix("committed ").unwrap();
    assert!(
        s.ok(&["status", "--exact", "--json"])
            .contains("\"path\":\"資料/test file\",\"state\":\"unchanged\"")
    );
    let out = call(&["checkout", &tip[..8], "--output", "new", "--", "test file"]);
    assert!(out.status.success(), "{:?}", out.stderr);
    assert_eq!(s.read("資料/new"), b"");
    for path in ["../escape", ".dvn/HEAD", "NUL", "bad:name"] {
        assert_eq!(s.run(&["add", "--", path]).status.code(), Some(2));
    }
    s.write(
        ".dvn/FORMAT",
        b"DVN 2\nrequired=raw,pages\nprofile=gear-262144-v1\n",
    );
    assert_eq!(s.run(&["verify"]).status.code(), Some(4));
}
#[test]
fn diff_and_orphan_gc_contracts() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("x", b"12345");
    s.ok(&["add", "--", "x"]);
    assert!(
        s.ok(&["diff", "--staged", "--json"])
            .contains("\"change\":\"added\"")
    );
    s.ok(&["commit", "-a", "-m", "first"]);
    assert_eq!(s.run(&["diff", "--exit-code"]).status.code(), Some(0));
    s.write("x", b"1x3yy6");
    let out = s.run(&[
        "diff",
        "--bytes",
        "--regions",
        "--json",
        "--limit",
        "1",
        "--exit-code",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let json = String::from_utf8(out.stdout).unwrap();
    for field in [
        "\"positional_bytes_changed\":4",
        "\"positional_ranges\":[[1,2]]",
        "\"positional_ranges_truncated\":true",
        "\"old\":[0,5]",
        "\"byte_edits\":[{\"old\":[1,5],\"new\":[1,6]}]",
        "\"new\":[0,6]",
    ] {
        assert!(json.contains(field), "{json}")
    }
    crash(&s, &["commit", "-a", "-m", "unpublished"], "before-head");
    let before = s.read(".dvn/HEAD");
    let dry = s.ok(&["gc", "--dry-run"]);
    let done = s.ok(&["gc"]);
    assert_eq!(dry.replace("removable", "removed"), done);
    assert_eq!(s.read(".dvn/HEAD"), before);
    assert_eq!(s.ok(&["gc", "--dry-run"]), "nothing to remove\n");
    s.ok(&["verify"]);
    s.write("x", b"12345");
    s.ok(&["commit", "-a", "-m", "noop"]);
}

/// rdv was the name of dvn up to 0.3.0, and its projects keep their history in `.rdv`.
/// The format is the same. Such a project is named as what it is, no second history is
/// started beside it, and it works once the folder has the new name.
#[test]
fn a_project_of_the_earlier_name_is_named_and_works_once_renamed() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("x", b"12345");
    s.ok(&["add", "x"]);
    s.ok(&["commit", "-a", "-m", "first"]);
    let log = s.ok(&["log"]);
    fs::rename(s.0.join(".dvn"), s.0.join(".rdv")).unwrap();
    fs::create_dir(s.0.join("deeper")).unwrap();
    for args in [&["status"][..], &["log"], &["init"], &["git", "off"]] {
        for folder in [s.0.clone(), s.0.join("deeper")] {
            let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
                .args(args)
                .current_dir(folder)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{args:?}");
            assert!(said.contains("the earlier name of dvn"), "{args:?}: {said}");
            assert!(said.contains("Rename its folder .rdv to .dvn"), "{said}");
        }
    }
    assert!(!s.0.join(".dvn").exists() && !s.0.join("deeper/.dvn").exists());
    fs::rename(s.0.join(".rdv"), s.0.join(".dvn")).unwrap();
    assert_eq!(s.ok(&["log"]), log);
    s.ok(&["verify"]);
}

/// A folder that a service copies to other computers is warned of when a project starts
/// there, and the project starts all the same.
#[test]
fn a_project_in_a_synced_folder_starts_with_a_warning() {
    let s = Sandbox::new();
    let start = |folder: &str, args: &[&str]| {
        let folder = s.0.join(folder);
        fs::create_dir_all(&folder).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(args)
            .current_dir(&folder)
            .output()
            .unwrap();
        assert!(out.status.success() && folder.join(".dvn").is_dir());
        String::from_utf8(out.stderr).unwrap()
    };
    let said = start("Dropbox/paper", &["init"]);
    assert!(said.contains("warning[synced-folder]"), "{said}");
    assert!(said.contains("this folder is in Dropbox"), "{said}");
    let said = start("OneDrive - A University/paper", &["--json", "init"]);
    assert!(
        said.contains("\"type\":\"warning\",\"warning\":\"synced-folder\""),
        "{said}"
    );
    assert!(said.contains("\"command\":\"dvn fsck\""), "{said}");
    // What a service keeps at the top of its folder tells as much as a name.
    fs::create_dir_all(s.0.join("shared/.stfolder")).unwrap();
    let said = start("shared/paper", &["init"]);
    assert!(said.contains("this folder is in Syncthing"), "{said}");
    assert_eq!(start("elsewhere/paper", &["init"]), "");
}

impl Sandbox {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "dvn-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap()
    }
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
    fn write(&self, path: &str, bytes: &[u8]) {
        fs::write(self.0.join(path), bytes).unwrap();
    }
    fn read(&self, path: &str) -> Vec<u8> {
        fs::read(self.0.join(path)).unwrap()
    }
    fn remove(&self, path: &str) {
        fs::remove_file(self.0.join(path)).unwrap();
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn many_paths_and_cross_file_reuse_after_return_to_earlier_state() {
    let s = Sandbox::new();
    s.ok(&["init", "--profile", "fixed"]);
    let source: Vec<u8> = (0..4 * 262144).map(|i| (i % 251) as u8).collect();
    s.write("source", &source);
    let paths: Vec<_> = (0..100).map(|i| format!("échantillon {i}")).collect();
    let mut add = vec!["add", "--", "source"];
    for (index, path) in paths.iter().enumerate() {
        s.write(path, if index == 0 { &[] } else { &source[..index] });
        add.push(path);
    }
    s.ok(&add);
    s.ok(&["commit", "-a", "-m", "many small files"]);
    let interval = &source[262144..3 * 262144];
    s.write("duplicate", interval);
    s.ok(&["add", "--", "duplicate"]);
    assert!(
        s.ok(&["commit", "-a", "-m", "copy interval"])
            .contains("; 0 bytes stored")
    );
    s.ok(&["rm", "--cached", "--", "duplicate"]);
    assert!(
        s.ok(&["commit", "-a", "-m", "back to initial"])
            .contains("; 0 bytes stored")
    );
    assert!(s.ok(&["diff", "HEAD~2", "HEAD"]).starts_with("identical: "));
    s.remove("duplicate");
    s.remove("source");
    for path in &paths {
        s.remove(path);
    }
    s.ok(&["gc"]);
    s.ok(&["checkout", "--force", "HEAD~1", "--", "."]);
    assert_eq!(s.read("duplicate"), interval);
    assert_eq!(s.read("source"), source);
    for (index, path) in paths.iter().enumerate() {
        assert_eq!(s.read(path), source[..index]);
    }
    s.ok(&["verify"]);
}

#[test]
fn usage_scenario() {
    let s = Sandbox::new();
    let name = "loans sample.dta";
    s.ok(&["init"]);
    s.write(name, b"original");
    s.ok(&["add", "--", name]);
    s.ok(&["commit", "-a", "-m", "Initial loan sample"]);
    s.write(name, b"corrected");
    assert!(s.ok(&["diff"]).contains(name));
    s.ok(&["commit", "-a", "-m", "Correct borrower identifiers"]);
    assert!(s.ok(&["diff", "HEAD~1", "HEAD", "--", name]).contains(name));
    s.ok(&["checkout", "HEAD~1", "--", name]);
    assert_eq!(s.read(name), b"original");
    assert!(s.ok(&["diff", "--staged"]).contains(name));
    s.ok(&["commit", "-a", "-m", "Restore original sample"]);
    s.ok(&["revert", "HEAD"]);
    assert_eq!(s.read(name), b"corrected");
    s.ok(&["verify"]);
    assert!(s.ok(&["log"]).contains("Initial loan sample"));
    s.ok(&["diff", "HEAD~3", "HEAD"]);
    assert!(!s.run(&["diff", "HEAD~4", "HEAD"]).status.success());
}

#[test]
fn recover_both_versions_without_working_data() {
    let s = Sandbox::new();
    let a: Vec<u8> = (0..600_019).map(|i| (i % 251) as u8).collect();
    let mut b = a.clone();
    b[262144] ^= 0xff;
    b.extend(b"tail");
    s.ok(&["init"]);
    s.write("data", &a);
    s.ok(&["add", "--", "data"]);
    s.ok(&["commit", "-a", "-m", "A"]);
    s.write("data", &b);
    s.ok(&["commit", "-a", "-m", "B"]);
    s.remove("data");
    for (rev, dest, expected) in [("HEAD~1", "a", a), ("HEAD", "b", b)] {
        s.ok(&["checkout", rev, "--output", dest, "--", "data"]);
        assert_eq!(s.read(dest), expected);
    }
    assert!(!s.0.join("data").exists());
    s.ok(&["verify"]);
}

#[test]
fn shared_content_noop_and_interrupted_commit() {
    let s = Sandbox::new();
    let data = vec![13; 262144];
    s.ok(&["init"]);
    for name in ["a", "b"] {
        s.write(name, &data);
    }
    s.ok(&["add", "--", "a", "b"]);
    s.ok(&["commit", "-a", "-m", "shared"]);
    let pack = fs::read_dir(s.0.join(".dvn/packs"))
        .unwrap()
        .map(Result::unwrap)
        .find(|e| e.path().extension().is_some_and(|v| v == "pack"))
        .unwrap();
    assert!(pack.metadata().unwrap().len() < 263000);
    let before = s.read(".dvn/HEAD");
    s.ok(&["commit", "-a", "-m", "noop"]);
    assert_eq!(s.read(".dvn/HEAD"), before);
    s.write("b", b"unpublished");
    let interrupted = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(["commit", "-a", "-m", "interrupt"])
        .env("DVN_TEST_STOP", "before-head")
        .current_dir(&s.0)
        .output()
        .unwrap();
    assert!(!interrupted.status.success());
    assert_eq!(s.read(".dvn/HEAD"), before);
    s.ok(&["verify"]);
    s.ok(&["checkout", "HEAD", "--output", "old", "--", "b"]);
    assert_eq!(s.read("old"), data);
    s.ok(&["commit", "-a", "-m", "retry"]);
    s.ok(&["verify"]);
}

#[test]
fn every_command_takes_limits() {
    let s = two_versions();
    for args in [
        &["--threads", "2", "--memory", "32", "status", "--exact"][..],
        &["verify", "--memory", "1GiB", "--drive", "hdd"],
        &["diff", "--bytes", "--threads", "1", "HEAD~1", "HEAD"],
        &["checkout", "--memory=64MiB", "HEAD", "--", "."],
        &["checkout", "--memory", "64MiB", "HEAD~1", "--", "."],
        &["--drive", "ssd", "checkout", "--force", "HEAD", "--", "."],
        &["gc", "--memory", "32MiB"],
        &["log", "--threads", "256"],
    ] {
        assert!(s.run(args).status.success(), "{args:?}");
    }
    for args in [
        &["status", "--threads", "0"][..],
        &["status", "--threads", "257"],
        &["status", "--threads", "many"],
        &["status", "--threads"],
        &["status", "--memory", "31"],
        &["status", "--memory", "64KiB"],
        &["status", "--memory", "99999999999999999GiB"],
        &["status", "--drive", "tape"],
        &["--threads", "2"],
    ] {
        assert_eq!(s.run(args).status.code(), Some(2), "{args:?}");
    }
    // Values of other options and paths after -- are not limits.
    s.write("a", b"third");
    s.ok(&["commit", "-a", "-m", "--threads"]);
    assert!(s.ok(&["log"]).contains("--threads"));
    s.write("--memory", b"a file");
    s.ok(&["add", "--threads", "1", "--", "--memory"]);
    assert!(s.ok(&["status"]).contains("--memory"));
    // The environment sets the same limits, and options win over it.
    let with = |name: &str, value: &str, args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
        command.args(args).env(name, value).current_dir(&s.0);
        command.output().unwrap().status.code()
    };
    assert_eq!(with("DVN_THREADS", "3", &["verify"]), Some(0));
    assert_eq!(with("DVN_THREADS", "", &["verify"]), Some(0));
    assert_eq!(with("DVN_THREADS", "x", &["verify"]), Some(2));
    assert_eq!(with("DVN_MEMORY", "1", &["verify"]), Some(2));
    assert_eq!(
        with("DVN_MEMORY", "1", &["verify", "--memory", "64"]),
        Some(0)
    );
    assert_eq!(with("DVN_DRIVE", "tape", &["verify"]), Some(2));
}
#[test]
fn rows_removed_everywhere_cost_little_commit_after_commit() {
    // Every chunk changes in every commit, so no chunk tells the scan how far the content
    // has moved. The old chunks at the place of a new one then include a neighbour that
    // holds none of it, and what those build on must not crowd out what holds it all.
    let s = Sandbox::new();
    s.ok(&["init"]);
    let mut rows = text_rows(110_000);
    let bytes = |rows: &[String]| rows.concat().into_bytes();
    s.write("table", &bytes(&rows));
    s.ok(&["add", "--", "table"]);
    s.ok(&["commit", "-a", "-m", "rows"]);
    let mut versions = vec![bytes(&rows)];
    for round in 0..6 {
        // One row in every 500 goes, which is several in every chunk.
        let mut n = 0;
        rows.retain(|_| {
            n += 1;
            n % 500 != 100 + round * 37
        });
        let data = bytes(&rows);
        s.write("table", &data);
        let before = pack_bytes(&s);
        s.ok(&["commit", "-a", "-m", "fewer rows"]);
        let added = pack_bytes(&s) - before;
        assert!(added < 48 << 10, "commit {round} added {added} bytes");
        versions.push(data);
    }
    exports(&s, &versions);
    s.ok(&["verify"]);
}
#[test]
fn the_command_line_follows_the_usual_rules() {
    let s = two_versions();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    // Help and the version go to standard output and are no errors.
    for args in [&[][..], &["--help"], &["-h"], &["help"]] {
        let out = s.run(args);
        assert!(out.status.success(), "{args:?}");
        let help = text(&out.stdout);
        assert!(
            help.contains("Usage:") && help.contains("checkout"),
            "{args:?}"
        );
    }
    assert!(s.ok(&["help", "diff"]).contains("--stat"));
    assert!(s.ok(&["gc", "--help"]).contains("--dry-run"));
    assert_eq!(
        s.ok(&["--version"]).trim(),
        concat!("dvn ", env!("CARGO_PKG_VERSION"))
    );
    // What is not understood changes nothing, says what to do and exits with 2.
    let before = s.ok(&["status"]);
    for args in [
        &["frobnicate"][..],
        &["status", "--sideways"],
        &["commit"],
        &["commit", "-a", "-m"],
        &["add"],
        &["rm"],
        &["rm", "--cached"],
        &["checkout"],
        &["checkout", "HEAD", "--"],
        &["checkout", "HEAD", "--output", "out"],
        &["checkout", "HEAD", "--output", "out", "--", "a", "b"],
        &["checkout", "--force", "HEAD", "--output", "out", "--", "a"],
        // A destination after the paths is a path, and no such file is tracked.
        &["checkout", "HEAD", "--", "a", "--output", "out"],
        &["revert"],
        &["diff", "--limit", "few"],
        &["init", "--profile", "round"],
        &["commit", "-a", "-m", "x", "--device", "abacus"],
    ] {
        let out = s.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(!out.stderr.is_empty(), "{args:?}");
    }
    assert!(!s.0.join("out").exists());
    assert_eq!(s.read("a"), b"updated");
    assert_eq!(s.ok(&["status"]), before);
    // Options are written in either of the usual ways.
    s.write("a", b"third");
    s.ok(&["commit", "-a", "--message=in one word"]);
    assert!(s.ok(&["log"]).contains("in one word"));
    s.ok(&["checkout", "HEAD~1", "--output=out", "--", "a"]);
    assert_eq!(s.read("out"), b"updated");
    assert!(
        s.ok(&["diff", "--stat", "--limit=3", "HEAD~1", "HEAD", "--", "a"])
            .contains('a')
    );
}
#[test]
fn many_small_files_restore_beside_large_ones() {
    // The three empty ones stay as they are, so a checkout changes 297 files.
    const FILES: usize = 300;
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("dir")).unwrap();
    let name = |n: usize| format!("{}f{n}", if n.is_multiple_of(3) { "dir/" } else { "" });
    let content = |n: usize, version: u64| {
        let len = match n % 100 {
            0 => 0,
            50 => 1_500_000,
            _ => 10 + n * 40,
        };
        noise(n as u64 * 2 + version, len)
    };
    let mut add = vec!["add".to_string(), "--".into()];
    add.extend((0..FILES).map(name));
    for version in [1, 2] {
        (0..FILES).for_each(|n| s.write(&name(n), &content(n, version)));
        if version == 1 {
            s.ok(&add.iter().map(String::as_str).collect::<Vec<_>>());
        }
        s.ok(&["commit", "-a", "-m", "version"]);
    }
    let holds = |version: u64| {
        for n in 0..FILES {
            assert!(s.read(&name(n)) == content(n, version), "file {n}");
        }
    };
    s.ok(&["checkout", "--memory", "32", "HEAD~1", "--", "."]);
    holds(1);
    s.ok(&["checkout", "--threads", "1", "--force", "HEAD", "--", "."]);
    holds(2);
    for point in [
        "staged-0",
        "staged-140",
        "staged-296",
        "backup-200",
        "install-296",
    ] {
        crash(&s, &["checkout", "HEAD~1", "--", "."], point);
        s.ok(&["recover"]);
        holds(2);
    }
    // One changed file stops the checkout before anything is replaced.
    s.write(&name(7), b"mine");
    assert_eq!(
        s.run(&["checkout", "HEAD~1", "--", "."]).status.code(),
        Some(3)
    );
    assert_eq!(s.read(&name(7)), b"mine");
    assert!(s.ok(&["status", "--exact"]).contains("  modified  f7\n"));
    s.ok(&["checkout", "--force", "HEAD~1", "--", "."]);
    holds(1);
}

fn pack_bytes(s: &Sandbox) -> u64 {
    let packs = fs::read_dir(s.0.join(".dvn/packs")).unwrap();
    packs.map(|p| p.unwrap().metadata().unwrap().len()).sum()
}
fn exports(s: &Sandbox, versions: &[Vec<u8>]) {
    for (n, data) in versions.iter().rev().enumerate() {
        let rev = format!("HEAD~{n}");
        s.ok(&["checkout", &rev, "--output", "old", "--", "table"]);
        assert!(s.read("old") == *data, "{rev}");
        s.remove("old");
    }
}
#[test]
fn commits_build_on_moved_content_and_later_ones_on_that() {
    // The second version has the columns of every row in another order, so no whole chunk
    // of the first one is left. Its chunks copy from the old ones.
    let rows = noise(77, 6000 * 320);
    let moved: Vec<u8> = rows
        .chunks(320)
        .flat_map(|row| [&row[160..], &row[..100], &row[100..160]].concat())
        .collect();
    let mut versions = vec![rows, moved];
    let s = committed(&versions);
    let log = s.ok(&["log"]);
    let after = pack_bytes(&s);
    assert!(after < versions[0].len() as u64 * 103 / 100, "{after}");
    let format = s.read(".dvn/FORMAT");
    s.ok(&["gc"]);
    assert_eq!(s.read(".dvn/FORMAT"), format);
    assert_eq!(s.ok(&["log"]), log);
    s.ok(&["verify"]);
    s.ok(&["verify", "--memory", "32", "--threads", "3"]);
    exports(&s, &versions);

    // Small edits become patches of dense chunks, and moving everything back is free.
    for at in [5, 1_000_000] {
        let mut edited = versions[versions.len() - 1].clone();
        edited[at] ^= 1;
        s.write("table", &edited);
        s.ok(&["commit", "-a", "-m", "edit"]);
        versions.push(edited);
    }
    s.write("table", &versions[0]);
    s.ok(&["commit", "-a", "-m", "back"]);
    versions.push(versions[0].clone());
    assert!(pack_bytes(&s) < after + 5000);
    s.ok(&["gc"]);
    s.ok(&["verify"]);
    exports(&s, &versions);
    assert!(
        s.ok(&["diff", "--bytes", "HEAD~3", "HEAD~2"])
            .contains("edited_bytes 1 -> 1")
    );

    // A repository that says it has raw storage must not accept these packs.
    s.write(
        ".dvn/FORMAT",
        b"RDV 1\nrequired=raw,pages\nprofile=gear-262144-v1\n",
    );
    assert_eq!(s.run(&["verify"]).status.code(), Some(4));
}
/// Rows of a table of numbers, each different from the others.
fn text_rows(count: usize) -> Vec<String> {
    salted_rows(0, count)
}
/// The same with other numbers for every `salt`, so that chunks end at other rows.
fn salted_rows(salt: u64, count: usize) -> Vec<String> {
    let row = |n: u64| {
        let x = (n + salt * 1_000_003).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let (day, whole, part) = (n % 28 + 1, x >> 44, x % 1_000_000);
        format!("{n},2026-01-{day:02},{whole}.{part:06},{}\n", x % 97)
    };
    (0..count as u64).map(row).collect()
}
#[test]
fn commits_store_only_what_insertions_and_removals_change() {
    let limited = &["--memory", "32", "--threads", "3"][..];
    for (salt, limits) in [(0, &[][..]), (0, limited), (1, &[]), (2, limited), (3, &[])] {
        let s = Sandbox::new();
        s.ok(&["init"]);
        assert!(
            s.read(".dvn/FORMAT")
                .starts_with(b"RDV 1\nrequired=raw,pages,compact-v1,notes-v1\n")
        );
        let mut rows = salted_rows(salt, 120_000);
        let mut versions = vec![rows.concat().into_bytes()];
        s.write("table", &versions[0]);
        s.ok(&["add", "--", "table"]);
        s.ok(&["commit", "-a", "-m", "rows"]);
        let mut size = pack_bytes(&s);
        // The digits of the rows alone take more.
        assert!(size > 500_000);
        let mut commit = |rows: &[String], most: u64| {
            let data = rows.concat().into_bytes();
            s.write("table", &data);
            s.ok(&[&["commit", "-a", "-m", "edit"], limits].concat());
            let now = pack_bytes(&s);
            let took = now - size;
            assert!(took < most, "table {salt}: {} rows took {took}", rows.len());
            size = now;
            versions.push(data)
        };
        // One row more and one row less.
        rows.insert(60_000, "a new row\n".into());
        commit(&rows, 2000);
        rows.remove(30_000);
        commit(&rows, 2000);
        // About ten insertions and removals in every chunk, also right at both ends.
        rows.insert(0, "first\n".into());
        rows.pop();
        for n in (500..rows.len()).step_by(1000).rev() {
            if n % 2000 < 1000 {
                rows.insert(n, format!("inserted before {n}\n"))
            } else {
                rows.remove(n);
            }
        }
        commit(&rows, 40_000);
        // More rows at the end.
        rows.extend(text_rows(300).into_iter().map(|row| format!("x{row}")));
        commit(&rows, 20_000);
        // Every version builds on an independent chunk, however many came before.
        for n in 0..12 {
            rows.insert(5000 + n * 9000, format!("generation {n}\n"));
            commit(&rows, 3000);
        }
        // What was moved may also move back.
        rows.retain(|row| !row.starts_with("generation"));
        commit(&rows, 40_000);
        for gc in [&["verify"][..], &["gc"]] {
            s.ok(&[gc, limits].concat());
            s.ok(&["verify"]);
            exports(&s, &versions);
        }
    }
}
#[test]
fn moved_content_is_safe_in_small_files_and_fixed_blocks() {
    for (init, most) in [
        (&["init"][..], 3000),
        (&["init", "--profile", "fixed"], u64::MAX),
    ] {
        let s = Sandbox::new();
        s.ok(init);
        // One chunk only, and a file of a few fixed blocks.
        for (name, count) in [("small", 9000), ("table", 60_000)] {
            let mut rows = text_rows(count);
            let mut versions = vec![rows.concat().into_bytes()];
            s.write(name, &versions[0]);
            s.ok(&["add", "--", name]);
            s.ok(&["commit", "-a", "-m", "rows"]);
            type Edit<'a> = &'a dyn Fn(&mut Vec<String>);
            let edits: [Edit; 3] = [
                &|rows| rows.insert(count / 2, "a new row\n".into()),
                &|rows| drop(rows.remove(count / 3)),
                &|rows| rows.push("the last row, without a line end".into()),
            ];
            for edit in edits {
                edit(&mut rows);
                let before = pack_bytes(&s);
                versions.push(rows.concat().into_bytes());
                s.write(name, &versions[versions.len() - 1]);
                s.ok(&["commit", "-a", "-m", "edit"]);
                assert!(pack_bytes(&s) - before < most, "{init:?} {name}");
            }
            s.ok(&["verify"]);
            for (n, data) in versions.iter().rev().enumerate() {
                let rev = format!("HEAD~{n}");
                s.ok(&["checkout", &rev, "--output", "old", "--", name]);
                assert!(s.read("old") == *data, "{init:?} {name} {rev}");
                s.remove("old");
            }
        }
        s.ok(&["gc"]);
        s.ok(&["verify"]);
    }
}
/// Data seeds for the size tests. A bound that holds for one seed can hold by luck: where
/// the cuts fall decides which older chunks a new one overlaps.
const SEEDS: std::ops::Range<u64> = 77..85;
/// Four versions of a table of 6000 rows: as written, with its columns in another order,
/// with rows inserted, and with cells overwritten in place.
fn table_history(seed: u64) -> Vec<Vec<u8>> {
    let rows = noise(seed, 6000 * 320);
    let moved: Vec<u8> = rows
        .chunks(320)
        .flat_map(|row| [&row[160..], &row[..100], &row[100..160]].concat())
        .collect();
    let mut inserted = Vec::new();
    for (n, row) in moved.chunks(320).enumerate() {
        if n % 500 == 250 {
            inserted.extend_from_slice(&noise(seed * 1000 + n as u64, 320))
        }
        inserted.extend_from_slice(row)
    }
    let mut edited = inserted.clone();
    for (n, row) in edited.chunks_mut(320).enumerate() {
        if n % 400 == 7 {
            row[40..48].copy_from_slice(&(n as u64).to_le_bytes())
        }
    }
    vec![rows, moved, inserted, edited]
}
/// Commit the versions of `table` one after another.
fn committed(versions: &[Vec<u8>]) -> Sandbox {
    let s = Sandbox::new();
    s.ok(&["init"]);
    for (n, version) in versions.iter().enumerate() {
        s.write("table", version);
        if n == 0 {
            s.ok(&["add", "--", "table"]);
        }
        s.ok(&["commit", "-a", "-m", "version"]);
    }
    s
}
fn pack_list(s: &Sandbox) -> Vec<(std::ffi::OsString, u64)> {
    let packs = fs::read_dir(s.0.join(".dvn/packs")).unwrap();
    let mut list: Vec<_> = packs
        .map(|p| p.unwrap())
        .map(|p| (p.file_name(), p.metadata().unwrap().len()))
        .collect();
    list.sort();
    list
}
#[test]
fn commits_place_content_that_moved_within_its_rows() {
    // A commit finds the old chunks at about the same place. Two versions pay for the
    // new order of the columns, with a few bytes for every row.
    for seed in SEEDS {
        let versions = table_history(seed);
        let one = versions[0].len() as u64;
        let s = committed(&versions);
        let size = pack_bytes(&s);
        assert!(size <= one * 103 / 100, "seed {seed}: {size} for {one}");
        s.ok(&["verify"]);
        exports(&s, &versions);
    }
}
#[test]
fn the_same_commands_store_the_same_bytes() {
    // The name of a pack is the hash of its bytes, so equal lists are equal packs.
    let versions = table_history(79);
    let first = pack_list(&committed(&versions[..3]));
    for _ in 0..3 {
        // However fast the workers of a commit were this time.
        let s = committed(&versions[..3]);
        assert_eq!(pack_list(&s), first);
        s.ok(&["verify"]);
    }
}
/// Versions of a table of 320-byte rows, each made from the one before by one kind of
/// change that a program makes, with places and sizes drawn from the seed. Also the bytes
/// that no earlier version holds. One of the changes adds `appended` rows at the end.
fn mixed_history(seed: u64, appended: usize) -> (Vec<Vec<u8>>, u64) {
    const ROW: usize = 320;
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut draw = |from: usize, to: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        from + (x % (to - from) as u64) as usize
    };
    let mut rows: Vec<Vec<u8>> = noise(seed, 6000 * ROW)
        .chunks(ROW)
        .map(<[u8]>::to_vec)
        .collect();
    let mut versions = vec![rows.concat()];
    let mut fresh = 0;
    // Every seed makes all kinds of change, each in another order.
    let first = draw(0, 6);
    for step in 0..6 {
        let salt = seed * 1000 + step as u64 * 100;
        match (first + step) % 6 {
            // Rows come in here and there.
            0 => {
                for n in 0..draw(5, 20) {
                    let at = draw(0, rows.len());
                    rows.insert(at, noise(salt + n as u64, ROW));
                    fresh += ROW
                }
            }
            // A run of rows goes away.
            1 => {
                let at = draw(0, rows.len() - 100);
                rows.drain(at..at + draw(10, 50));
            }
            // Cells get other values in place.
            2 => {
                for n in 0..20 {
                    let (row, at) = (draw(0, rows.len()), draw(0, ROW - 8));
                    rows[row][at..at + 8].copy_from_slice(&(salt + n).to_le_bytes());
                    fresh += 8
                }
            }
            // A long run of rows moves far away.
            3 => {
                let at = draw(0, rows.len() - 1500);
                let run: Vec<_> = rows.drain(at..at + draw(500, 1500)).collect();
                let to = draw(0, rows.len());
                rows.splice(to..to, run);
            }
            // The columns of every row get another order.
            4 => {
                let (a, b) = (draw(80, 120), draw(200, 240));
                for row in &mut rows {
                    *row = [&row[b..], &row[..a], &row[a..b]].concat()
                }
            }
            // Rows are added at the end.
            _ => {
                rows.extend(noise(salt, appended * ROW).chunks(ROW).map(<[u8]>::to_vec));
                fresh += appended * ROW
            }
        }
        versions.push(rows.concat())
    }
    (versions, fresh as u64)
}
#[test]
fn mixed_histories_take_far_less_than_their_versions() {
    for (seed, appended) in SEEDS.flat_map(|seed| [(seed, 20), (seed, 200)]) {
        let (versions, fresh) = mixed_history(seed, appended);
        let ideal = versions[0].len() as u64 + fresh;
        let s = committed(&versions);
        s.ok(&["verify"]);
        exports(&s, &versions);
        // A commit looks for the content of a chunk near its place in the last version.
        // A long run of rows that moved far away is not there, so the chunks that it
        // fills are stored again, and so is a chunk of which more than half is new. The
        // seven versions together hold seven times the first one.
        let size = pack_bytes(&s);
        assert!(size <= ideal * 3, "seed {seed}: {size} for {ideal}");
    }
}
#[test]
fn rows_added_at_the_end_cost_less_than_the_last_chunk_each_time() {
    // The last chunk of the file changes with every commit. A chunk that builds on older
    // ones cannot be built on, so it pays again for what the commits since the last whole
    // chunk added, until that is half of it and it is stored whole. Over twelve commits
    // this stays below three times the new rows, where storing the last chunk whole
    // every time took seven times.
    for seed in [77, 78, 79] {
        let mut data = noise(seed, 6000 * 320);
        let mut versions = vec![data.clone()];
        for step in 0..12 {
            data.extend(noise(seed * 100 + step, 200 * 320));
            versions.push(data.clone())
        }
        let fresh = 12 * 200 * 320;
        let s = committed(&versions);
        let added = pack_bytes(&s) - versions[0].len() as u64;
        exports(&s, &versions);
        assert!(added < fresh * 3, "seed {seed}: {added} for {fresh}");
    }
}
#[test]
fn diff_compares_columns_by_name() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    // Names, content, and what is said below the line of the file.
    let files: [(&str, &str, &str, &str); 17] = [
        (
            "added",
            "id,a,b\n1,2,3\n4,5,6\n",
            "id,x,a,b\n1,0,2,3\n4,0,5,6\n",
            "0 added, 0 removed, 0 changed; columns: x added\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  all other values are unchanged\n           !        +++\n  #  line  @@   id  x    a  b\n",
        ),
        (
            "removed",
            "id,a,b\n1,2,3\n4,5,6\n",
            "id,b\n1,3\n4,6\n",
            "0 added, 0 removed, 0 changed; columns: a removed\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  all other values are unchanged\n           !        ---\n  #  line  @@   id  a    b\n",
        ),
        (
            "moved",
            "id,a,b\n1,2,3\n4,5,6\n",
            "b,id,a\n3,1,2\n6,4,5\n",
            "0 added, 0 removed, 0 changed\n  all values are unchanged\n           !    :\n  #  line  @@   b  id  a\n",
        ),
        (
            "renamed",
            "id,a,b\n1,2,3\n4,5,6\n",
            "id,c,b\n1,2,3\n4,5,6\n",
            "0 added, 0 removed, 0 changed; columns: c added; a removed\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  all other values are unchanged\n  to compare them as one column: --rename a c\n           !        ---  +++\n  #  line  @@   id  a    c    b\n",
        ),
        // The same bytes below names that traded places are other values.
        (
            "traded",
            "id,a,b\n1,2,2\n4,5,6\n",
            "id,b,a\n1,2,2\n4,5,6\n",
            "0 added, 0 removed, 1 changed\n  changed in: b (1), a (1)\n           !              :\n  #  line  @@   id  b     a\n  1     3  ->    4  6->5  5->6\n",
        ),
        // An edit, a new row and a removed one next to a new column.
        (
            "edited",
            "id,a,b\n1,2,3\n4,5,6\n7,8,9\n10,11,12\n",
            "id,x,a,b\n1,0,2,3\n4,0,5,-6\n99,0,1,1\n10,0,11,12\n",
            "1 added, 1 removed, 1 changed; columns: x added\n  changed in: b (1)\n  line 1 was taken as the column names; values in columns that came or went are not compared\n           !        +++\n  #  line  @@   id    x  a  b\n  1     3  ->    4    0  5  6->-6\n  2     4  ---   7       8  9\n  3     4  +++  99    0  1  1\n",
        ),
        (
            "renamed and edited",
            "id,a,b\n1,2,3\n4,5,6\n",
            "id,c,b\n1,2,3\n4,5,7\n",
            "0 added, 0 removed, 1 changed; columns: c added; a removed\n  changed in: b (1)\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  to compare them as one column: --rename a c\n           !        ---  +++\n  #  line  @@   id    a    c  b\n  1     3  ->    4    5    5  6->7\n",
        ),
        // A row without a field for every name is shown as it is.
        (
            "ragged",
            "id,a\n1,2\n3,4\n",
            "id,a,x\n1,2,0\n3,4\n",
            "0 added, 0 removed, 1 changed; columns: x added\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  1 changed row does not have these columns and is shown as a line\n           !           +++\n  #  line  @@   id  a  x\n  1     3  ->   3,4\n",
        ),
        (
            "breaks",
            "id,a\r\n1,2\r\n3,4\r\n",
            "id,a,x\n1,2,0\n3,4,0\n",
            "0 added, 0 removed, 3 changed; columns: x added\n  changed in: the line break only (3)\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  3 changes are of the line break only and not listed: --full\n",
        ),
        // Names that are used twice cannot tell which column is which.
        (
            "twice",
            "id,a,a\n1,2,3\n",
            "id,a,a,a\n1,2,3,4\n",
            "0 added, 0 removed, 2 changed\n  the column names in line 1 differ, so whole lines were compared\n  #  line  @@\n  1     1  ->   id,a,a->id,a,a,a\n  2     2  ->   1,2,3->1,2,3,4\n",
        ),
        (
            "hostile",
            "id,a\n1,2\n",
            "id,a,\x1b[2J\n1,\x1b[2J,0\n",
            "0 added, 0 removed, 1 changed; columns: \\u{1b}[2J added\n  changed in: a (1)\n  line 1 was taken as the column names; values in columns that came or went are not compared\n           !                            +++\n  #  line  @@   id  a             \\u{1b}[2J\n  1     2  ->    1  2->\\u{1b}[2J          0\n",
        ),
        // The third line of the file has three fields, but it is part of a longer one.
        (
            "quoted",
            "id,a,b\n1,2,\"x\n3,4,5\n6\"\n",
            "id,c,b\n1,2,\"x\n3,9,5\n6\"\n",
            "0 added, 0 removed, 1 changed; 1 row, 3 columns; columns: c added; a removed\n  changed in: b (1)\n  line 1 was taken as the column names\n  to compare them as one column: --rename a c\n           !        ---  +++\n  #  line  @@   id    a    c  b\n  1     2  ->    1    2    2  \"x\\n3,4,5\\n6\"->\"x\\n3,9,5\\n6\"\n",
        ),
        // A first line of data that looks like names is called what it was taken for.
        (
            "headerless",
            "ann,x,k\nbob,5,k\n",
            "eve,x,k\nbob,5,k\n",
            "0 added, 0 removed, 0 changed; columns: eve added; ann removed\n  line 1 was taken as the column names; values in columns that came or went are not compared\n  all other values are unchanged\n  to compare them as one column: --rename ann eve\n           !    ---  +++\n  #  line  @@   ann  eve  x  k\n",
        ),
        (
            "latin",
            "id,a\n1,2\n2,\u{202e}\n",
            "id,a\n1,2\n2,\u{2066}\n",
            "0 added, 0 removed, 1 changed\n  changed in: a (1)\n  #  line  @@   id  a\n  1     3  ->    2  \\u{202e}->\\u{2066}\n",
        ),
        (
            "long",
            "id,a\n1,0123456789012345678901234567890123456789012345678901234567890\n",
            "id,a\n1,0123456789012345678901234567890123456789012345678901234567891\n",
            "0 added, 0 removed, 1 changed\n  changed in: a (1)\n  #  line  @@   id  a\n  1     2  ->    1  …45678901234567890->…45678901234567891\n  1 value shortened: --full\n",
        ),
        // Objects are no table, though commas are in them.
        (
            "json",
            "{\"a\":1,\"b\":2}\n{\"a\":3,\"b\":4}\n",
            "{\"a\":1,\"b\":2}\n{\"a\":3,\"b\":5}\n",
            "0 added, 0 removed, 1 changed\n  #  line  @@\n  1     2  ->   {\"a\":3,\"b\":4}->{\"a\":3,\"b\":5}\n",
        ),
        // Every row changed in the same column.
        (
            "every",
            "id,a\n1,2\n2,3\n3,4\n4,5\n5,6\n6,7\n",
            "id,a\n1,0\n2,0\n3,0\n4,0\n5,0\n6,0\n",
            "0 added, 0 removed, 6 changed\n  column a changed in all 6 rows\n  #  line  @@   id  a\n  1     2  ->    1  2->0\n  2     3  ->    2  3->0\n  3     4  ->    3  4->0\n  4     5  ->    4  5->0\n  5     6  ->    5  6->0\n  changes 1 to 5 of 6. Next: --changes 6\n",
        ),
    ];
    let expected = |(name, old, new, told): (&str, &str, &str, &str)| {
        let (counts, below) = told.split_once('\n').unwrap();
        let sizes = format!("({} -> {} bytes)", old.len(), new.len());
        format!("modified  {name}  rows: {counts} {sizes}\n{below}")
    };
    for (name, old, _, _) in files {
        s.write(name, old.as_bytes());
        s.ok(&["add", "--", name]);
    }
    s.ok(&["commit", "-a", "-m", "old"]);
    for file in files {
        s.write(file.0, file.2.as_bytes());
        assert_eq!(s.ok(&["diff", "--", file.0]), expected(file), "{}", file.0);
    }
    s.ok(&["commit", "-a", "-m", "new"]);
    for file in files {
        let found = s.ok(&["diff", "HEAD~1", "HEAD", "--", file.0]);
        assert_eq!(found, expected(file), "{}", file.0);
    }
}
#[test]
fn diff_compares_long_tables_by_name() {
    for profile in ["cdc", "fixed"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        // Long enough to be compared in parts.
        let count = 400_000;
        let value = |i: usize| i * 7919 % 100_003;
        let mut old = String::from("id,name,amount,note\n");
        let mut new = String::from("name,id,extra,amount,note\n");
        for i in 0..count {
            old += &format!("{i},n{},{},steady-filler-of-a-row\n", i % 977, value(i));
            if i == 123_456 {
                new += "new,X1,0,1,came\n"
            }
            let amount = if i % 100_000 == 7 { 0 } else { value(i) };
            if i != 300_000 {
                new += &format!(
                    "n{},{i},{},{amount},steady-filler-of-a-row\n",
                    i % 977,
                    i % 9
                )
            }
        }
        s.write("t.csv", old.as_bytes());
        s.ok(&["add", "--", "t.csv"]);
        s.ok(&["commit", "-a", "-m", "old"]);
        s.write("t.csv", new.as_bytes());
        let found = s.ok(&["diff"]);
        assert!(
            found.starts_with(
                "modified  t.csv  rows: 1 added, 1 removed, 4 changed; columns: extra added ("
            ),
            "{profile}: {found}"
        );
        let below: Vec<&str> = found.lines().skip(3).collect();
        let words = |n: usize| below[n].split_whitespace().collect::<Vec<_>>();
        assert_eq!(words(0), ["!", ":", "+++"]);
        assert_eq!(
            words(1),
            ["#", "line", "@@", "name", "id", "extra", "amount", "note"]
        );
        let amount = format!("{}->0", value(7));
        assert_eq!(
            words(2),
            [
                "1",
                "9",
                "->",
                "n7",
                "7",
                "7",
                &amount,
                "steady-filler-of-a-row"
            ]
        );
        assert_eq!(
            words(4),
            ["3", "123,458", "+++", "new", "X1", "0", "1", "came"]
        );
        assert_eq!(
            found.lines().nth(2).unwrap(),
            "  line 1 was taken as the column names; values in columns that came or went are not compared"
        );
        s.ok(&["commit", "-a", "-m", "new"]);
        for limits in [
            &["--threads", "1"][..],
            &["--threads", "4", "--memory", "32"],
        ] {
            let args = [limits, &["diff", "HEAD~1", "HEAD"]].concat();
            assert_eq!(s.ok(&args), found, "{profile} {limits:?}");
        }
        // One column computed anew, in a table that has rows of which nothing else changed.
        let rows = new.lines().skip(1).map(|row| {
            let (rest, note) = row.rsplit_once(',').unwrap();
            format!("{rest}!,{note}\n")
        });
        let every = format!("name,id,extra,amount,note\n{}", rows.collect::<String>());
        s.write("t.csv", every.as_bytes());
        let found = s.ok(&["diff"]);
        assert!(found.contains("rows: 0 added, 0 removed, 400,000 changed ("));
        assert!(
            found.contains("\n  column amount changed in all 400,000 rows\n"),
            "{found}"
        );
        assert!(
            found.contains("\n  changes 1 to 5 of 400,000. Next: --changes 6:105\n"),
            "{found}"
        );
        assert_eq!(found.lines().count(), 10, "{found}");
    }
}
#[test]
fn diff_says_why_a_table_is_not_compared() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    // The start of a SAS file, and a Stata file of version 114 without rows.
    let mut sas = vec![0; 4096];
    sas[12..16].copy_from_slice(&[0xc2, 0xea, 0x81, 0x60]);
    let mut stata = vec![114, 2, 1, 0, 1, 0, 0, 0, 0, 0];
    stata.extend([b' '; 81 + 18]);
    stata.push(255);
    stata.extend([&b"x"[..], &[0; 32]].concat());
    stata.extend([0; 4]);
    stata.extend([&b"%9.0g"[..], &[0; 44]].concat());
    stata.extend([0; 33 + 81 + 5]);
    let mut parquet = b"PAR1".to_vec();
    parquet.extend([0; 60]);
    for (name, bytes) in [("sas", &sas), ("stata", &stata), ("parquet", &parquet)] {
        s.write(name, bytes);
        s.ok(&["add", "--", name]);
    }
    s.ok(&["commit", "-a", "-m", "old"]);
    sas[3000] = 1;
    stata[20] = b'x';
    parquet[50] = 1;
    for (name, bytes, why) in [
        (
            "sas",
            &sas,
            "the old version is no table that diff can read: ",
        ),
        (
            "stata",
            &stata,
            "rows are not compared: neither version has rows\n",
        ),
        ("parquet", &parquet, "a Parquet footer cannot be read\n"),
    ] {
        s.write(name, bytes);
        let found = s.ok(&["diff", "--", name]);
        assert!(found.contains(why), "{name}: {found}");
        assert!(!found.contains("not lines of text"), "{found}");
        assert!(
            found.ends_with("\n  to list the edits: --bytes\n"),
            "{found}"
        );
    }
}
/// Text without the codes of its colours.
fn bare(text: &str) -> String {
    let mut parts = text.split("\x1b[");
    let first = parts.next().unwrap().to_string();
    parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
}
#[test]
fn an_option_after_the_dashes_is_told_from_a_file() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("a.csv", b"a\n1\n");
    s.ok(&["add", "a.csv"]);
    s.ok(&["commit", "-a", "-m", "one"]);
    s.write("a.csv", b"a\n2\n");
    let told = |args: &[&str], code: i32| {
        let out = s.run(args);
        assert_eq!(out.status.code(), Some(code), "{args:?}");
        assert!(out.stdout.is_empty());
        String::from_utf8(out.stderr).unwrap()
    };
    let read = "comes after --, so it was not read as an option\n";
    for (args, code, name, option, next) in [
        (
            &["diff", "--", "a.csv", "--json"][..],
            2,
            "unknown-path",
            "--json",
            "put options before --: dvn diff --json -- a.csv",
        ),
        (
            &["log", "--", "a.csv", "--limit", "1"],
            2,
            "unknown-path",
            "--limit",
            "put options before --: dvn log --limit 1 -- a.csv",
        ),
        (
            &["log", "--", "--limit=1", "a.csv"],
            2,
            "unknown-path",
            "--limit=1",
            "put options before --: dvn log --limit=1 -- a.csv",
        ),
        (
            &["commit", "--", "a.csv", "-m", "two words"],
            2,
            "usage",
            "-m",
            "put options before --: dvn commit -m \"two words\" -- a.csv",
        ),
        (
            &["add", "--", "a.csv", "--json"],
            3,
            "file-not-found",
            "--json",
            "put options before --: dvn add --json -- a.csv",
        ),
        (
            &["checkout", "HEAD", "--", "a.csv", "--force"],
            2,
            "unknown-path",
            "--force",
            "destroy changes, with options before --: dvn checkout HEAD --force -- a.csv",
        ),
    ] {
        let want = format!("error[{name}]: {option} {read}  {next}\n");
        assert_eq!(told(args, code), want)
    }
    // Without a file, the command would be about all of them, so none is suggested.
    let wrong = format!("error[usage]: -m {read}");
    assert_eq!(told(&["commit", "--", "-m", "two"], 2), wrong);
    assert_eq!(s.read("a.csv"), b"a\n2\n");
    // Other names are what they look like.
    assert!(told(&["log", "--", "-no.csv"], 2).contains("no commit has a file -no.csv"));
    s.write("--json", b"a\n1\n");
    s.ok(&["add", "--", "--json"]);
    s.ok(&["commit", "-m", "two", "--", "--json"]);
    assert!(s.ok(&["show", "--", "--json"]).starts_with("--json  "));
    assert!(told(&["diff", "--", "--json", "none"], 2).contains("none is in neither"));
}
/// Where the words are the same, the colours still have to say what they mean.
#[test]
fn colours_mean_the_same_in_every_command() {
    let s = Sandbox::new();
    let paint = |args: &[&str]| s.ok(&[args, &["--color", "always"]].concat());
    let (green, red, yellow) = ("\x1b[32m", "\x1b[31m", "\x1b[33m");
    let good = "\x1b[1m\x1b[32m";
    assert!(paint(&["init"]).starts_with(&format!("{good}initialised\x1b[0m ")));
    for name in ["same.csv", "old.csv"] {
        s.write(name, b"a\n1\n")
    }
    assert!(paint(&["add", "."]).starts_with(good));
    let done = paint(&["commit", "-a", "-m", "first"]);
    assert!(done.starts_with(&format!("{good}committed\x1b[0m {yellow}")));
    assert!(done.contains(&format!("{green}2 added\x1b[0m, \x1b[2m0 modified\x1b[0m")));
    assert!(paint(&["status"]).contains(&format!("{good}clean:\x1b[0m 2 files")));
    assert!(paint(&["verify"]).starts_with(good));
    s.write("same.csv", b"a\n2\n");
    fs::remove_file(s.0.join("old.csv")).unwrap();
    s.write("new.csv", b"a\n1\n");
    paint(&["add", "new.csv"]);
    let status = paint(&["status"]);
    assert!(status.contains("\x1b[1m\x1b[33mnot staged:"), "{status}");
    for line in [
        format!("{good}staged:\x1b[0m 1 file"),
        format!("{green}added\x1b[0m  new.csv"),
        format!("{red}missing \x1b[0m  old.csv"),
        format!("{yellow}modified\x1b[0m  same.csv"),
    ] {
        assert!(status.contains(&line), "{status}")
    }
    // An error is red, and so is the advice that destroys something.
    let out = s.run(&["checkout", "HEAD", "--color", "always", "--", "."]);
    let told = String::from_utf8(out.stderr).unwrap();
    assert!(told.starts_with("\x1b[1m\x1b[31merror[pending-changes]:\x1b[0m "));
    assert!(told.contains("\x1b[1mdvn commit"), "{told}");
    assert!(told.contains(&format!("{red}dvn checkout --force")));
    // The option works before the command too, and nothing is coloured without it here.
    let first = s.ok(&["--color", "always", "status"]);
    assert_eq!(first, status);
    assert!(!s.ok(&["status"]).contains('\x1b'));
    let wrong = |color| s.run(&["log", "--limit", "few", color]).stderr;
    assert!(!wrong("--color=never").contains(&0x1b));
}
#[test]
fn diff_draws_a_table_of_any_width_and_colour() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let old = "loan,state,grade,rate\n41,TX,A,3.5\n42,NY,B,4.16\n100,TX,C,3.95\n7,CA,A,2.5\n";
    let new =
        "loan,state,rate,start\n41,TX,3.5,2021-01-01\n42,NY,9.99,2021-03-01\n7,CA,2.5,2020-02-02\n";
    s.write("loans.csv", old.as_bytes());
    s.ok(&["add", "--", "loans.csv"]);
    s.ok(&["commit", "-a", "-m", "old"]);
    s.write("loans.csv", new.as_bytes());
    let head = format!(
        "modified  loans.csv  rows: 0 added, 1 removed, 1 changed; columns: start added; grade removed ({} -> {} bytes)\n",
        old.len(),
        new.len()
    );
    let note = "  line 1 was taken as the column names; values in columns that came or went are not compared\n  to compare them as one column: --rename grade start\n";
    let plain = s.ok(&["diff"]);
    assert_eq!(
        plain,
        format!(
            "{head}  changed in: rate (1)\n{note}\
             \x20          !                 ---                +++\n\
             \x20 #  line  @@   loan  state  grade  rate        start\n\
             \x20 1     3  ->     42  NY     B      4.16->9.99  2021-03-01\n\
             \x20 2     4  ---   100  TX     C      3.95\n"
        )
    );
    assert_eq!(
        s.ok(&["diff", "--width", "40"]),
        format!(
            "{head}  changed in: rate (1)\n{note}\
             \x20          !                 ---    ...\n\
             \x20 #  line  @@   loan  state  grade  ...\n\
             \x20 1     3  ->     42  NY     B      ...\n\
             \x20 2     4  ---   100  TX     C      ...\n\
             \x20 2 columns left out, 2 with changes: --full\n"
        )
    );
    // Colours add nothing but their codes.
    let painted = s.ok(&["diff", "--color", "always"]);
    assert!(painted.contains("\x1b[31m4.16\x1b[0m->\x1b[32m9.99\x1b[0m"));
    assert_eq!(bare(&painted), plain);
    assert_eq!(s.ok(&["diff", "--color", "never"]), plain);
    for view in ["--stat", "--regions", "--bytes", "--json"] {
        let painted = s.ok(&["diff", view, "--color", "always", "--width", "40"]);
        assert_eq!(bare(&painted), s.ok(&["diff", view]));
        assert_eq!(painted.contains('\x1b'), view != "--json");
    }
    assert_eq!(s.run(&["diff", "--width", "39"]).status.code(), Some(2));
}

/// Every file below a folder, by its path from there.
fn tree_of(root: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(
        root: &std::path::Path,
        at: &std::path::Path,
        all: &mut std::collections::BTreeMap<String, Vec<u8>>,
    ) {
        for entry in fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, all)
            } else {
                let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                all.insert(name.replace('\\', "/"), fs::read(&path).unwrap());
            }
        }
    }
    let mut all = std::collections::BTreeMap::new();
    walk(root, root, &mut all);
    all
}

/// A service that syncs a folder copies its files one by one, in an order of its own, so
/// another computer can have a history that is partly of one moment and partly of a later
/// one. dvn is not made for that. Whatever it finds there, it must not give wrong data
/// for right: a version comes back as it was committed, or with an error.
#[test]
fn a_history_that_was_copied_at_two_moments_gives_no_wrong_data() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let text = |file: &str, version: usize| -> Vec<u8> {
        let line = |n: usize| format!("{file},{n},{}\n", n * (version + 1) % 97);
        let rows = 2_000 + 500 * version;
        format!(
            "file,row,value\n{}",
            (0..rows).map(line).collect::<String>()
        )
        .into_bytes()
    };
    let mut moments = vec![tree_of(&s.0.join(".dvn"))];
    let mut commits = Vec::new();
    for version in 0..5 {
        for file in ["a.csv", "b.csv"] {
            s.write(file, &text(file, version))
        }
        if version == 0 {
            s.ok(&["add", "--", "a.csv", "b.csv"]);
        }
        s.ok(&["commit", "-a", "-m", &format!("version {version}")]);
        let log = s.ok(&["--json", "log", "--limit", "1"]);
        let line: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        commits.push(line["id"].as_str().unwrap().to_string());
        if version == 2 {
            s.ok(&["gc"]);
        }
        moments.push(tree_of(&s.0.join(".dvn")))
    }
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    let (mut right, mut refused, mut whole) = (0, 0, 0);
    for trial in 0..120 {
        let early = next(moments.len() as u64 - 1) as usize;
        let late = early + 1 + next((moments.len() - early - 1) as u64) as usize;
        // More and more of the later moment, so that some copies are nearly whole.
        let share = 1 + trial % 9;
        let other = Sandbox::new();
        let names: std::collections::BTreeSet<&String> =
            moments[early].keys().chain(moments[late].keys()).collect();
        for name in names {
            let from = if next(10) < share as u64 { late } else { early };
            if let Some(bytes) = moments[from].get(name) {
                let path = other.0.join(".dvn").join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap()
            }
        }
        for (version, commit) in commits.iter().enumerate() {
            for file in ["a.csv", "b.csv"] {
                let got = other.run(&["checkout", commit, "--output", "-", "--", file]);
                let said = String::from_utf8_lossy(&got.stderr).to_string();
                match got.status.code() {
                    Some(0) => {
                        assert!(
                            got.stdout == text(file, version),
                            "trial {trial}, moments {early} and {late}: {file} of version {version} came back wrong"
                        );
                        right += 1
                    }
                    Some(2..=5) => {
                        assert!(said.contains("error["), "trial {trial}: {said}");
                        refused += 1
                    }
                    code => panic!("trial {trial}, moments {early} and {late}: {code:?}: {said}"),
                }
            }
        }
        let verified = other.run(&["verify"]);
        let code = verified.status.code();
        assert!(matches!(code, Some(0 | 2..=5)), "trial {trial}: {code:?}");
        if code != Some(0) {
            continue;
        }
        // A history that verify finds whole gives every version that its log lists.
        whole += 1;
        let log = other.ok(&["--json", "log"]);
        for line in log.lines() {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            let Some(id) = line["id"].as_str().filter(|_| line["type"] == "commit") else {
                continue;
            };
            let version = commits.iter().position(|commit| commit == id).unwrap();
            for file in ["a.csv", "b.csv"] {
                let got = other.ok(&["checkout", id, "--output", "-", "--", file]);
                assert!(
                    got.as_bytes() == text(file, version),
                    "trial {trial}: verify passed, and {file} of version {version} is wrong"
                )
            }
        }
    }
    // All of these happen, or the test shows nothing.
    assert!(
        right > 100 && refused > 100 && whole > 5,
        "{right} right, {refused} refused, {whole} whole"
    )
}
