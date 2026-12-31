#[path = "workflow/collection.rs"]
mod collection;
#[path = "workflow/concurrent.rs"]
mod concurrent;
#[path = "workflow/differences.rs"]
mod differences;
#[path = "workflow/integrity.rs"]
mod integrity;
#[path = "workflow/output.rs"]
mod output;
#[path = "workflow/packs.rs"]
mod packs;
#[path = "workflow/project.rs"]
mod project;
#[path = "workflow/recovery.rs"]
mod recovery;
#[path = "workflow/storage.rs"]
mod storage;

use integrity::damage_pack;
use packs::{exports, pack_bytes, pack_list, text_rows};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
};

static SEQ: AtomicUsize = AtomicUsize::new(0);
mod branches;
#[path = "support/http.rs"]
mod http;
mod index;
mod later;
mod merge;
mod remote;
#[path = "workflow/selection.rs"]
mod selection;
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
    // Both attempts prepare the same state. A pre-existing record
    // can be the result of the first failed directory sync.
    for _ in 0..2 {
        fail("record-dir-sync", &["branch", "topic"]);
        assert_eq!(s.read(".dvn/HEAD"), head);
    }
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
"$DVN" commit -a -m second
DVN_TEST_STOP=install-0 "$DVN" checkout HEAD~1 && exit 90
test "$?" = 86
"$DVN" recover
test "$(cat volume/data)" = updated
"$DVN" checkout HEAD~1
test "$(cat volume/data)" = original
"$DVN" checkout --force HEAD
rm volume/data
for point in plan prepared install-0; do
    DVN_TEST_STOP=$point "$DVN" checkout --force HEAD -- volume/data && exit 93
    test "$?" = 86
    if test "$point" != install-0; then
        printf updated > volume/data
    fi
    "$DVN" recover
    "$DVN" recover
    if test "$point" = install-0; then
        test ! -e volume/data
    else
        test "$(cat volume/data)" = updated
        rm volume/data
    fi
    test -z "$(find volume -name '.dvn-txn-*')"
done
"$DVN" checkout --force HEAD -- volume/data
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
"$DVN" commit -a -m four
# Hide the whole volume. Its staging directory and the only copy of
# a forced checkout's original file are still there when it returns.
mkdir offline volume/other
for point in backup-0 after-head; do
    printf draft > volume/sub/f
    DVN_TEST_STOP=$point "$DVN" checkout --force HEAD~1 -- volume/sub/f && exit 94
    test "$?" = 86
    for replacement in offline unrelated same-device; do
        case "$replacement" in
            offline) mount --bind offline volume ;;
            unrelated) mount -t tmpfs -o size=4m tmpfs volume ;;
            same-device) mount --bind volume/other volume ;;
        esac
        printf independent > volume/data
        "$DVN" recover && { echo "retired journal with $replacement volume"; exit 95; }
        test "$?" = 3
        test -f .dvn/transactions/active
        test "$(cat volume/data)" = independent
        umount volume
    done
    if test "$point" = backup-0; then
        mv volume/sub volume/moved
        "$DVN" recover && { echo "retired journal with a moved draft"; exit 96; }
        test "$?" = 3
        test -f .dvn/transactions/active
        test "$(cat volume/moved/.dvn-txn-*/old-0)" = draft
        mv volume/moved volume/sub
    fi
    "$DVN" recover
    "$DVN" recover
    if test "$point" = backup-0; then
        test "$(cat volume/sub/f)" = draft
    else
        test "$(cat volume/sub/f)" = one
    fi
    test -z "$(find volume -name '.dvn-txn-*')"
    "$DVN" checkout --force HEAD
done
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
fn pause_command(command: &mut Command, point: &str) -> std::process::Child {
    use std::{
        io::{BufRead, BufReader},
        process::Stdio,
    };
    let mut child = command
        .env("DVN_TEST_STOP", point)
        .env("DVN_TEST_WAIT", "1")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stderr.as_mut().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), point);
    child
}

fn resume(mut child: std::process::Child) -> Output {
    use std::io::Write;
    child.stdin.take().unwrap().write_all(b"+").unwrap();
    child.wait_with_output().unwrap()
}

/// Keep a writer on the replacement lock. The first writer still
/// holds the original, so both would otherwise believe they can publish.
fn replace_lock(root: &std::path::Path) -> fs::File {
    let mut options = dvn_core::OpenOptions::default();
    options.wait = Some(std::time::Duration::ZERO);
    options.writable = true;
    let error = dvn_core::Repo::open_by(root, &options).err().unwrap();
    assert_eq!(error.name, "repository-busy");
    let lock = root.join(".dvn/lock");
    fs::rename(&lock, root.join("old-lock")).unwrap();
    let newer = fs::File::create_new(&lock).unwrap();
    newer.try_lock().unwrap();
    newer
}

fn put_lock_back(root: &std::path::Path) {
    let lock = root.join(".dvn/lock");
    fs::rename(&lock, root.join("new-lock")).unwrap();
    fs::rename(root.join("old-lock"), lock).unwrap();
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
