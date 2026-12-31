//! Other repositories: two people who share one, what is refused, and every point at
//! which a copy can stop.

mod branches;
mod integrity;
mod publication;
mod share;
mod web;

use super::Sandbox;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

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
