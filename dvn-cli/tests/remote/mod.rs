//! Other repositories: two people who share one, what is refused, and every point at
//! which a copy can stop.
use super::Sandbox;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

mod web;

/// One folder in which one person runs dvn.
struct Desk {
    dir: PathBuf,
    who: &'static str,
}
impl Desk {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
        command
            .args(args)
            .current_dir(&self.dir)
            .env("DVN_AUTHOR", self.who)
            // An address of another machine starts the other dvn here, without ssh.
            .env("DVN_TEST_SSH", "1");
        command
    }
    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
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
    /// The lines of an answer and the exit code.
    fn json(&self, args: &[&str]) -> (Vec<Value>, i32) {
        let out = self.run(&[&["--json"], args].concat());
        let lines = String::from_utf8(out.stdout).unwrap();
        let lines = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap());
        (lines.collect(), out.status.code().unwrap())
    }
    /// The last line of an answer that succeeded.
    fn end(&self, args: &[&str]) -> Value {
        let (mut lines, code) = self.json(args);
        assert_eq!(code, 0, "{args:?}");
        lines.pop().unwrap()
    }
    /// The name of the error and the exit code.
    fn failed(&self, args: &[&str]) -> (String, i64) {
        let out = self.run(&[&["--json"], args].concat());
        assert!(!out.status.success(), "{args:?}");
        let error: Value = serde_json::from_slice(&out.stderr)
            .unwrap_or_else(|_| panic!("{args:?}: {}", String::from_utf8_lossy(&out.stderr)));
        let name = error["error"].as_str().unwrap().to_string();
        (name, error["exit"].as_i64().unwrap())
    }
    fn crash(&self, args: &[&str], point: &str) {
        self.stopped(args, point, 86)
    }
    /// Run a command in which this program, or the one that it talks to, ends at a
    /// point. 86 is the exit code of the one that ended there.
    fn stopped(&self, args: &[&str], point: &str, code: i32) {
        let out = self
            .command(args)
            .env("DVN_TEST_STOP", point)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(code),
            "{point}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    fn write(&self, path: &str, text: &str) {
        fs::write(self.dir.join(path), text).unwrap()
    }
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.dir.join(path)).unwrap()
    }
    /// Write a file and commit it.
    fn commit(&self, path: &str, text: &str, message: &str) {
        self.write(path, text);
        self.ok(&["add", path]);
        self.ok(&["commit", "-m", message]);
    }
    /// The IDs of the commits, the newest first.
    fn ids(&self) -> Vec<String> {
        let log = self.ok(&["log", "--oneline"]);
        log.lines().map(|line| line[..12].to_string()).collect()
    }
}
fn desk(s: &Sandbox, name: &str, who: &'static str) -> Desk {
    Desk {
        dir: s.0.join(name),
        who,
    }
}
const ANN: &str = "Ann <ann@example.org>";
const BOB: &str = "Bob <bob@example.org>";
/// How a command names a repository of the sandbox: by its folder, or as one on another
/// machine.
fn at(s: &Sandbox, name: &str, far: bool) -> String {
    if !far {
        return name.to_string();
    }
    let path = s.0.join(name);
    let path = path.to_str().unwrap().replace('\\', "/");
    let path = path.replace('%', "%25").replace(' ', "%20");
    format!("ssh://elsewhere/{}", path.trim_start_matches('/'))
}
/// A bare repository and the clones of two people.
fn shared(s: &Sandbox, far: bool) -> (Desk, Desk, Desk) {
    let root = desk(s, "", ANN);
    root.ok(&["init", "--bare", "shared.dvn"]);
    let hub = at(s, "shared.dvn", far);
    root.ok(&["clone", &hub, "ann"]);
    root.ok(&["clone", &hub, "bob"]);
    (
        desk(s, "shared.dvn", ANN),
        desk(s, "ann", ANN),
        desk(s, "bob", BOB),
    )
}
#[test]
fn fetch_and_gc_extend_the_commit_graph_in_layers() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, false);
    let chain = |desk: &Desk| {
        desk.read(".dvn/commit-graphs/commit-graph-chain")
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    ann.commit("fixed.csv", "id,x\n1,3\n", "start");
    for n in 1..5 {
        ann.commit("rates.csv", &format!("id,x\n1,{n}\n"), "edit");
    }
    ann.ok(&["gc", "--dry-run"]);
    assert!(!ann.dir.join(".dvn/commit-graphs").exists());
    ann.ok(&["gc"]);
    let base = chain(&ann);
    assert_eq!(base.len(), 1);
    ann.ok(&["push"]);
    bob.ok(&["fetch"]);
    let first = chain(&bob);
    assert_eq!(first.len(), 1);
    bob.ok(&["fetch"]);
    assert_eq!(chain(&bob), first);
    for n in 5..8 {
        ann.commit("rates.csv", &format!("id,x\n1,{n}\n"), "edit");
        ann.ok(&["gc"]);
        ann.ok(&["push"]);
        bob.ok(&["fetch"]);
        let a = chain(&ann);
        let b = chain(&bob);
        // 5 + 1, then 5 + 2, then a single layer of 8.
        if n < 7 {
            assert_eq!((a.len(), b.len()), (2, 2));
            assert_eq!(a[0], base[0]);
            assert_eq!(b[0], first[0]);
        } else {
            assert_eq!((a.len(), b.len()), (1, 1));
        }
        assert_eq!(
            bob.end(&["log", "origin/main", "--", "rates.csv"])["commits"],
            n
        );
        assert_eq!(
            bob.end(&["log", "origin/main", "--", "fixed.csv"])["commits"],
            1
        );
    }
    let before = chain(&bob);
    bob.ok(&["gc"]);
    assert_eq!(chain(&bob), before);
    bob.ok(&["fsck"]);
}

#[test]
fn independent_roots_can_be_listed_but_have_no_merge_base() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, false);
    ann.commit("data.csv", "one\n", "first");
    bob.commit("data.csv", "two\n", "other");
    ann.ok(&["push"]);
    bob.ok(&["fetch"]);
    assert_eq!(bob.end(&["log", "...origin/main"])["commits"], 2);
    assert_eq!(
        bob.failed(&["diff", "...origin/main"]).0,
        "unrelated-histories"
    );
    assert_eq!(bob.end(&["diff", "..origin/main"])["different"], true);
}
/// Flip a byte of the first record in a repository with just one pack.
fn damage(db: &Path) -> (PathBuf, Vec<u8>) {
    let path = fs::read_dir(db.join("packs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|s| s == "pack"))
        .unwrap();
    let original = fs::read(&path).unwrap();
    let mut bytes = original.clone();
    bytes[44] ^= 1;
    fs::write(&path, bytes).unwrap();
    (path, original)
}
#[test]
fn fetch_checks_old_chunks_before_moving_a_remote_branch() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (_, ann, bob) = shared(&s, far);
        ann.commit("a", "first", "one");
        ann.ok(&["push"]);
        bob.ok(&["pull"]);
        let db = bob.dir.join(".dvn");
        damage(&db);
        bob.write("a", "local edit");
        // A commit of entirely new bytes can still be fetched.
        ann.commit("a", "second", "two");
        ann.ok(&["push"]);
        bob.ok(&["fetch"]);
        let head = fs::read(db.join("HEAD")).unwrap();
        ann.commit("a", "first", "three");
        ann.ok(&["push"]);
        assert_eq!(bob.failed(&["fetch"]).1, 4);
        assert_eq!(fs::read(db.join("HEAD")).unwrap(), head);
        let read = ["checkout", "origin/main", "--output", "-", "--", "a"];
        assert_eq!(bob.ok(&read), "second");
        bob.ok(&["fsck", "--repair", "--from", "origin"]);
        bob.ok(&["fetch"]);
        assert_eq!(bob.ok(&read), "first");
        assert_eq!(bob.read("a"), "local edit");
        bob.ok(&["fsck"]);
    }
}
#[test]
fn a_push_cannot_move_a_branch_onto_a_damaged_copy() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, _) = shared(&s, far);
        ann.commit("a", "first", "one");
        ann.ok(&["push"]);
        let (pack, original) = damage(&hub.dir);
        ann.commit("a", "second", "two");
        ann.ok(&["push"]);
        let ids = hub.ids();
        ann.commit("a", "first", "three");
        assert!(!ann.run(&["push"]).status.success());
        assert_eq!(hub.ids(), ids);
        fs::write(pack, original).unwrap();
        ann.ok(&["push"]);
        assert_eq!(hub.ids(), ann.ids());
        hub.ok(&["fsck"]);
    }
}
#[test]
fn repair_from_a_remote_leaves_every_name_and_working_file_alone() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, far);
        ann.commit("a", "original", "one");
        ann.ok(&["push"]);
        bob.ok(&["pull"]);
        fs::remove_file(bob.dir.join("a")).unwrap();
        let db = bob.dir.join(".dvn");
        let head = fs::read(db.join("HEAD")).unwrap();
        let (pack, original) = damage(&db);
        assert_eq!(bob.failed(&["fsck", "--repair"]).1, 4);
        assert_eq!(bob.failed(&["fsck", "--from", "origin"]).1, 2);
        assert_eq!(
            bob.failed(&["fsck", "--repair", "--from", "missing"]).0,
            "unknown-remote"
        );
        ann.commit("a", "a later version", "two");
        ann.ok(&["push"]);
        assert_eq!(
            bob.end(&["fsck", "--repair", "--from", "origin"])["sound"],
            true
        );
        assert_eq!(fs::read(pack).unwrap(), original);
        assert_eq!(fs::read(db.join("HEAD")).unwrap(), head);
        assert!(!bob.dir.join("a").exists());
        assert_eq!(
            bob.ok(&["checkout", "HEAD", "--output", "-", "--", "a"]),
            "original"
        );
        assert_eq!(bob.ids().len(), 1);
        assert_eq!(hub.ids().len(), 2);
        bob.ok(&["fsck"]);
        hub.ok(&["fsck"]);
    }
}
#[test]
fn remote_repair_preserves_a_patch_even_when_its_base_id_was_damaged() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (_, ann, bob) = shared(&s, far);
        let mut bytes = super::noise(109, 60_000);
        for message in ["one", "two"] {
            bytes[512] ^= 1;
            fs::write(ann.dir.join("a"), &bytes).unwrap();
            ann.ok(&["add", "a"]);
            ann.ok(&["commit", "-m", message]);
            ann.ok(&["push"]);
            bob.ok(&["pull"]);
        }
        let db = bob.dir.join(".dvn");
        let pack = fs::read_dir(db.join("packs"))
            .unwrap()
            .map(Result::unwrap)
            .find(|e| {
                e.path().extension().is_some_and(|v| v == "pack")
                    && e.metadata().unwrap().len() < 200
            })
            .unwrap()
            .path();
        let original = fs::read(&pack).unwrap();
        let mut broken = original.clone();
        broken[45] ^= 1;
        for missing in [false, true] {
            fs::write(&pack, &broken).unwrap();
            if missing {
                fs::remove_file(bob.dir.join("a")).unwrap();
            }
            bob.ok(&["fsck", "--repair", "--from", "origin"]);
            assert_eq!(fs::read(&pack).unwrap(), original);
            bob.ok(&["fsck"]);
        }
    }
}
#[test]
fn a_repair_combines_working_and_remote_bytes_without_publishing_the_index() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, true);
    ann.commit("a", "original", "one");
    ann.ok(&["push"]);
    let db = ann.dir.join(".dvn");
    let (remote, first) = damage(&db);
    fs::remove_file(ann.dir.join("a")).unwrap();
    ann.write("local", "only staged");
    ann.ok(&["add", "local"]);
    let other = fs::read_dir(db.join("packs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|s| s == "pack") && *p != remote)
        .unwrap();
    let staged = fs::read(&other).unwrap();
    let mut broken = staged.clone();
    broken[44] ^= 1;
    fs::write(&other, broken).unwrap();
    let head = fs::read(db.join("HEAD")).unwrap();
    // The remote has never seen "local". Asking for that chunk would fail.
    ann.ok(&["fsck", "--repair", "--from", "origin"]);
    assert_eq!(fs::read(remote).unwrap(), first);
    assert_eq!(fs::read(other).unwrap(), staged);
    assert_eq!(fs::read(db.join("HEAD")).unwrap(), head);
    assert_eq!(fs::read_dir(db.join("tmp")).unwrap().count(), 0);
    assert_eq!(ann.read("local"), "only staged");
    assert!(!ann.dir.join("a").exists());
    ann.ok(&["commit", "-m", "two"]);
    ann.ok(&["fsck"]);
}
#[test]
fn a_bare_repository_can_be_repaired_from_another_copy() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("a", "first", "one");
    ann.ok(&["push"]);
    hub.ok(&["remote", "add", "backup", "../ann"]);
    let (pack, original) = damage(&hub.dir);
    let head = fs::read(hub.dir.join("HEAD")).unwrap();
    hub.ok(&["verify", "--repair", "--from", "backup"]);
    assert_eq!(fs::read(pack).unwrap(), original);
    assert_eq!(fs::read(hub.dir.join("HEAD")).unwrap(), head);
    hub.ok(&["fsck"]);
}
#[test]
fn gc_recognises_only_the_packs_left_by_an_interrupted_repair() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "first", "one");
    ann.ok(&["push"]);
    let db = ann.dir.join(".dvn");
    let (pack, original) = damage(&db);
    let broken = fs::read(&pack).unwrap();
    fs::remove_file(ann.dir.join("a")).unwrap();
    let args = ["fsck", "--repair", "--from", "origin"];
    ann.crash(&args, "repair-received");
    assert_eq!(fs::read(&pack).unwrap(), broken);
    let tmp = db.join("tmp");
    let left = fs::read_dir(&tmp).unwrap().next().unwrap().unwrap().path();
    assert!(left.is_dir());
    let held = left.join("keep");
    fs::write(&held, "something else").unwrap();
    ann.crash(&args, "repair-received");
    ann.ok(&args);
    assert_eq!(fs::read(&pack).unwrap(), original);
    ann.ok(&["gc"]);
    assert_eq!(fs::read_dir(&tmp).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&left).unwrap().count(), 3);
    fs::remove_file(held).unwrap();
    ann.ok(&["gc"]);
    assert_eq!(fs::read_dir(tmp).unwrap().count(), 0);
    ann.ok(&["fsck"]);
}
#[test]
fn a_damaged_remote_cannot_replace_a_local_pack() {
    for far in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, _) = shared(&s, far);
        ann.commit("a", "first", "one");
        ann.ok(&["push"]);
        ann.write("a", "local edits");
        let db = ann.dir.join(".dvn");
        let (pack, original) = damage(&db);
        let broken = fs::read(&pack).unwrap();
        let (there, good) = damage(&hub.dir);
        let args = ["fsck", "--repair", "--from", "origin"];
        assert!(!ann.run(&args).status.success());
        assert_eq!(fs::read(&pack).unwrap(), broken);
        assert_eq!(fs::read_dir(db.join("tmp")).unwrap().count(), 0);
        fs::write(there, good).unwrap();
        ann.ok(&args);
        assert_eq!(fs::read(pack).unwrap(), original);
        assert_eq!(ann.read("a"), "local edits");
    }
}
/// Text that takes more than one chunk, and differs with `seed`.
fn big(seed: u64) -> String {
    let mut text = String::from("id,value\n");
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    for row in 0..60_000 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        text.push_str(&format!("{row},{x}\n"))
    }
    text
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

// Git need only give the second clone the lock. Use a real Git repository
// for the writer and just its lock in the receiving dvn repository.
fn exchange_lock(ann: &Desk, bob: &Desk) {
    ann.commit("a.csv", "k\n0\n", "initial values");
    ann.commit("a.csv", "k\n1\n", "for the paper");
    assert!(
        Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&ann.dir)
            .output()
            .unwrap()
            .status
            .success()
    );
    ann.ok(&["git", "on"]);
    let pushed = ann.end(&["push"]);
    assert_eq!(pushed["commits"], 2);
    bob.write("dvn.lock", &ann.read("dvn.lock"));
    let fetched = bob.end(&["fetch"]);
    assert_eq!(fetched["data"], pushed["data"]);
    assert_eq!(fetched["chunks"], 2);
    assert_eq!(bob.end(&["fetch"])["bytes"], 0);
    bob.ok(&["checkout", "--lock"]);
    assert_eq!(bob.read("a.csv"), "k\n1\n");
    assert_eq!(bob.end(&["verify"])["commits"], 2);
    assert!(bob.ok(&["log"]).contains("initial values"));
    bob.ok(&["status", "--exit-code"]);
}

#[test]
fn exchange_locks_over_ssh() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, true);
    exchange_lock(&ann, &bob);
}

#[test]
fn a_damaged_lock_transfer_publishes_nothing() {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, false);
    ann.commit("a.csv", "k\n1\n", "first");
    assert!(
        Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&ann.dir)
            .output()
            .unwrap()
            .status
            .success()
    );
    ann.ok(&["git", "on"]);
    ann.crash(&["push"], "push-lock");
    assert_eq!(hub.end(&["verify"])["commits"], 0);
    ann.ok(&["push"]);
    let lock = ann.read("dvn.lock");
    bob.write("dvn.lock", &lock);
    let (pack, bytes) = damage(&hub.dir);
    assert!(!bob.run(&["fetch"]).status.success());
    assert_eq!(bob.end(&["verify"])["commits"], 0);
    fs::write(pack, bytes).unwrap();
    bob.write("dvn.lock", &lock.replace("bytes = 4", "bytes = 5"));
    assert_eq!(bob.failed(&["fetch"]).0, "bad-lock");
    assert_eq!(bob.end(&["verify"])["commits"], 0);
    bob.write("dvn.lock", &lock);
    bob.ok(&["fetch"]);
    bob.ok(&["checkout", "--lock"]);
    assert_eq!(bob.read("a.csv"), "k\n1\n");
}

/// Where Git says which data is in place, its branches lead, and dvn moves none.
#[test]
fn with_git_on_the_branches_are_those_of_git() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a.csv", "k\n1\n", "first");
    ann.ok(&["push"]);
    let root = desk(&s, "", BOB);
    root.ok(&["init", "code"]);
    let code = desk(&s, "code", BOB);
    code.commit("b.csv", "k\n2\n", "data");
    let out = Command::new("git")
        .args(["init", "-b", "main"])
        .current_dir(&code.dir)
        .output()
        .unwrap();
    assert!(out.status.success());
    code.ok(&["git", "on"]);
    code.ok(&["remote", "add", "origin", "../shared.dvn"]);
    code.ok(&["fetch", "--prune"]);
    assert!(code.ok(&["log", "origin/main"]).contains("first"));
    assert_eq!(code.read("b.csv"), "k\n2\n");
    for args in [
        &["push", "--all"][..],
        &["push", "--tags"],
        &["pull", "origin", "main"],
        &["push", "origin", "another-branch"],
    ] {
        assert_eq!(code.failed(args), ("follows-git".into(), 2), "{args:?}");
    }
    // And nobody pushes into it.
    ann.ok(&["remote", "add", "code", "../code"]);
    ann.ok(&["switch", "-c", "side"]);
    assert_eq!(
        ann.failed(&["push", "code", "side"]),
        ("follows-git".into(), 2)
    );
    // Its history can still be taken from it.
    assert_eq!(ann.end(&["fetch", "code"])["commits"], 1);
    root.ok(&["clone", "code", "from-code"]);
    assert_eq!(desk(&s, "from-code", BOB).read("b.csv"), "k\n2\n");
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

/// What is particular to another machine: how it is named, and what happens when the
/// other end is not there or is not dvn.
#[test]
fn another_machine_is_named_and_reached() {
    let s = Sandbox::new();
    let root = desk(&s, "", ANN);
    root.ok(&["init", "--bare", "my data.dvn"]);
    let hub = desk(&s, "my data.dvn", ANN);
    // The folder of a clone is named like the last part of the path.
    let address = at(&s, "my data.dvn", true);
    assert!(address.contains("my%20data.dvn"));
    root.ok(&["clone", &address]);
    let ann = desk(&s, "my data", ANN);
    assert!(ann.ok(&["remote", "-v"]).contains(&address));
    ann.commit("a.csv", "k\n1\n", "first");
    ann.ok(&["push"]);
    // HOST:PATH is the same place, with the path as it is.
    let path = s.0.join("my data.dvn");
    let short = format!(
        "ann@elsewhere:{}",
        path.to_str().unwrap().replace('\\', "/")
    );
    root.ok(&["clone", &short, "bob"]);
    let bob = desk(&s, "bob", BOB);
    assert_eq!(bob.read("a.csv"), "k\n1\n");
    assert!(bob.ok(&["remote", "-v"]).contains(&short));
    bob.commit("a.csv", "k\n2\n", "second");
    assert_eq!(bob.end(&["push"])["change"], "forward");
    assert_eq!(ann.end(&["pull"])["merge"], "forward");
    assert_eq!(ann.ids(), hub.ids());
    hub.ok(&["fsck"]);
    // What the other machine refuses comes back as its own error.
    let nothing = at(&s, "nothing", true);
    assert_eq!(
        root.failed(&["clone", &nothing, "late"]),
        ("not-a-repository".into(), 2)
    );
    assert!(!s.0.join("late").exists());
    ann.ok(&["remote", "add", "gone", &nothing]);
    assert_eq!(ann.failed(&["fetch", "gone"]).0, "not-a-repository");
    assert_eq!(ann.failed(&["push", "gone", "main"]).0, "not-a-repository");
    // An address that would be an option of ssh, or leads nowhere, is none.
    for wrong in [
        "ssh://-oProxyCommand=x/srv/data",
        "ssh://elsewhere",
        "elsewhere:",
    ] {
        assert_eq!(root.failed(&["clone", wrong, "late"]).1, 2, "{wrong}");
        assert_eq!(
            ann.failed(&["remote", "add", "wrong", wrong]).1,
            2,
            "{wrong}"
        );
    }
    assert_eq!(
        root.failed(&["clone", "ftp://example.org/data.dvn", "late"])
            .1,
        5
    );
    // Without ssh there is one error that says so.
    let no_ssh = |program: &str| {
        let mut command = ann.command(&["--json", "fetch"]);
        command.env_remove("DVN_TEST_SSH").env("DVN_SSH", program);
        let out = command.output().unwrap();
        let text = String::from_utf8_lossy(&out.stderr).to_string();
        (out.status.code(), text)
    };
    // As GIT_SSH_COMMAND: a command with its options, in the words of a shell.
    let command = |line: &str| {
        let mut command = ann.command(&["fetch"]);
        command
            .env_remove("DVN_TEST_SSH")
            .env("DVN_SSH_COMMAND", line);
        command.output().unwrap().status.code()
    };
    let dvn = env!("CARGO_BIN_EXE_dvn").replace('\\', "/");
    assert_eq!(command(&format!("'{dvn}' --json -x")), Some(5));
    assert_eq!(command("'ssh -x"), Some(2));
    let (code, text) = no_ssh("no-such-program-of-dvn-tests");
    assert_eq!(code, Some(5));
    assert!(text.contains("ssh-not-found"), "{text}");
    // A program at the other end that does not answer as dvn: here dvn itself, which reads
    // the arguments of ssh as a command that it does not have.
    let (code, text) = no_ssh(env!("CARGO_BIN_EXE_dvn"));
    assert_eq!(code, Some(5));
    assert!(text.contains("remote-failed"), "{text}");
    assert_eq!(ann.end(&["status"])["clean"], true);
    // The command that ssh starts answers a program, and says nothing to anything else.
    use std::{io::Write, process::Stdio};
    let said = |args: &[&str], input: &[u8]| {
        let mut started = hub.command(args);
        started.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = started.spawn().unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        child.wait_with_output().unwrap()
    };
    let out = said(&["upload-pack", "."], b"hello, is this a shell?\n");
    assert!(!out.status.success());
    assert_eq!(out.stdout, b"DVNP1\n");
    // upload-pack only reads, whatever is asked of it: a key that is bound to
    // `dvn upload-pack PATH` on the other machine can fetch and cannot push.
    let push = b"DVNP1\no\x01\0\0\0\x01";
    let out = said(&["upload-pack", "."], push);
    assert_eq!(out.stdout[..7], *b"DVNP1\ne");
    assert!(String::from_utf8_lossy(&out.stdout).contains("read-only"));
    let out = said(&["receive-pack", "."], push);
    assert_eq!(out.stdout[..7], *b"DVNP1\ni");
    let out = said(&["upload-pack", "."], b"DVNP1\no\x01\0\0\0\0");
    assert_eq!(out.stdout[..7], *b"DVNP1\ni");
    hub.ok(&["fsck"]);
    ann.ok(&["fsck"]);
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
