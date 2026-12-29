//! dvn beside Git: the built program and the real Git in folders of their own.
//!
//! A message that starts with "assumed:" checks something that the design leaves open. If it
//! fails, the test may be wrong and not the program.

#[path = "git/branches.rs"]
mod branches;
#[path = "git/commit.rs"]
mod commit;
#[path = "git/history.rs"]
mod history;
#[path = "git/hooks.rs"]
mod hooks;
#[path = "support/http.rs"]
mod http;
mod mixed;
#[path = "git/protection.rs"]
mod protection;
mod reproduce;
#[path = "git/revisions.rs"]
mod revisions;
#[path = "git/setup.rs"]
mod setup;

use hooks::{tags, three_versions};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

// Versions of the same few files. No two have the same length, but where a test wants that.
const A1: &str = "loan,rate\n1,3.5\n2,4.0\n3,2.0\n";
const A2: &str = "loan,rate\n1,3.5\n2,9.25\n3,2.0\n4,1.0\n";
const A3: &str = "loan,rate\n1,3.5\n2,4.0\n3,2.0\n5,6.125\n6,7.5\n";
const B1: &str = "fund,size\nx,10\ny,20\n";
const B2: &str = "fund,size\nx,10\ny,20\nz,3000\n";
const B3: &str = "fund,size\nx,10\n";
const C: &str = "only,side\n1,2\n";
const D: &str = "only,main\n3,4\n5,6\n";
const F: &str = "the,same\n7,8\n9,10\n11,12\n";

/// What no commit holds. It is as long as A1.
const PRECIOUS: &str = "loan,rate\n1,3.5\n2,4.0\n3,9.9\n";
const CONFLICT: [&str; 2] = [
    "git checkout --theirs -- dvn.lock",
    "git checkout --ours -- dvn.lock",
];
fn git_program() -> &'static Path {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    let find = || {
        let name = format!("git{}", env::consts::EXE_SUFFIX);
        let path = env::var_os("PATH")?;
        env::split_paths(&path)
            .map(|dir| dir.join(&name))
            .find(|file| file.is_file())
    };
    FOUND
        .get_or_init(find)
        .as_deref()
        .expect("git is not installed, or not on the PATH. These tests need it")
}

/// A folder for one test. Its name has a blank, as many folders of users do.
struct World(PathBuf);

impl World {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let base = env::temp_dir().join(format!("dvn git {}-{n}", std::process::id()));
        fs::create_dir(&base).unwrap();
        fs::write(base.join("empty"), "").unwrap();
        Self(base)
    }
    fn folder(&self, name: &str) -> Folder {
        let dir = self.0.join(name);
        fs::create_dir_all(&dir).unwrap();
        let bin = Path::new(env!("CARGO_BIN_EXE_dvn")).parent().unwrap();
        let path = env::var_os("PATH").unwrap_or_default();
        let path = [bin.to_path_buf()]
            .into_iter()
            .chain(env::split_paths(&path));
        Folder {
            dir,
            home: self.0.clone(),
            path: env::join_paths(path).unwrap(),
            vars: Vec::new(),
        }
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// What a command answered.
struct Answer {
    code: Option<i32>,
    out: String,
    err: String,
    /// The command and all of the above, for messages.
    all: String,
}

impl Answer {
    fn done(self) -> Self {
        assert_eq!(self.code, Some(0), "{}", self.all);
        self
    }
    fn failed(self) -> Self {
        assert!(!matches!(self.code, None | Some(0 | 101)), "{}", self.all);
        self
    }
    /// The lines of an answer with --json, which has to be complete.
    fn lines(&self) -> Vec<Value> {
        let read =
            |line| serde_json::from_str(line).unwrap_or_else(|e| panic!("{e}: {}", self.all));
        let lines: Vec<Value> = self.out.lines().map(read).collect();
        let last = lines
            .last()
            .unwrap_or_else(|| panic!("no answer: {}", self.all));
        assert_eq!(last["type"], "end", "{}", self.all);
        lines
    }
}

/// Where commands run, and with what environment.
#[derive(Clone)]
struct Folder {
    dir: PathBuf,
    home: PathBuf,
    path: OsString,
    vars: Vec<(&'static str, OsString)>,
}

impl Folder {
    fn call(&self, program: &Path, args: &[&str]) -> Answer {
        let mut command = Command::new(program);
        command.args(args).current_dir(&self.dir);
        // The tests may themselves run in a hook of Git.
        for (name, _) in env::vars_os() {
            let text = name.to_string_lossy();
            if text.starts_with("GIT_") || text.starts_with("DVN_") {
                command.env_remove(&name);
            }
        }
        let empty = self.home.join("empty");
        command
            .env_remove("NO_COLOR")
            .env_remove("CLICOLOR_FORCE")
            .env("PATH", &self.path)
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", &self.home)
            .env("GIT_CONFIG_GLOBAL", &empty)
            .env("GIT_CONFIG_SYSTEM", &empty)
            .env("GIT_CEILING_DIRECTORIES", &self.home)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", "true")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_AUTHOR_DATE", "2026-01-02T03:04:05Z")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_DATE", "2026-01-02T03:04:05Z")
            .env("DVN_THREADS", "2")
            .envs(self.vars.iter().map(|(name, value)| (name, value)));
        let out = command.output().unwrap();
        let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        let (code, out, err) = (out.status.code(), text(&out.stdout), text(&out.stderr));
        let name = program.file_stem().unwrap().to_string_lossy();
        let place = self.dir.display();
        Answer {
            all: format!("{name} {args:?} in {place}: {code:?}\n--- out\n{out}\n--- err\n{err}"),
            code,
            out,
            err,
        }
    }
    fn run(&self, args: &[&str]) -> Answer {
        self.call(Path::new(env!("CARGO_BIN_EXE_dvn")), args)
    }
    fn ok(&self, args: &[&str]) -> Answer {
        self.run(args).done()
    }
    fn json(&self, args: &[&str]) -> Vec<Value> {
        self.ok(&[&["--json"], args].concat()).lines()
    }
    /// The error with this name, as JSON.
    fn refused(&self, args: &[&str], name: &str) -> Value {
        let answer = self.run(&[&["--json"], args].concat()).failed();
        let error = error_of(&answer);
        assert_eq!(error["error"], name, "{}", answer.all);
        assert_eq!(error["exit"].as_i64(), answer.code.map(i64::from));
        error
    }
    fn run_git(&self, args: &[&str]) -> Answer {
        self.call(git_program(), args)
    }
    fn git(&self, args: &[&str]) -> Answer {
        self.run_git(args).done()
    }
    /// The same place, reached with one more variable.
    fn with(&self, name: &'static str, value: impl Into<OsString>) -> Self {
        let mut other = self.clone();
        other.vars.push((name, value.into()));
        other
    }
    fn within(&self, folder: &str) -> Self {
        let mut other = self.clone();
        other.dir.push(folder);
        other
    }
    /// The same place on a computer without dvn.
    fn without_dvn(&self) -> Self {
        let mut other = self.clone();
        let name = format!("dvn{}", env::consts::EXE_SUFFIX);
        let kept = env::split_paths(&self.path).filter(|dir| !dir.join(&name).exists());
        other.path = env::join_paths(kept).unwrap();
        other
    }
    /// The same place on a computer without Git and all else.
    fn without_git(&self) -> Self {
        let mut other = self.clone();
        let none = self.home.join("no programs");
        fs::create_dir_all(&none).unwrap();
        other.path = none.into();
        other
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap()
    }
    fn read(&self, path: &str) -> String {
        let found = fs::read(self.dir.join(path));
        String::from_utf8(found.unwrap_or_else(|e| panic!("{path}: {e}"))).unwrap()
    }
    fn exists(&self, path: &str) -> bool {
        self.dir.join(path).exists()
    }
    fn remove(&self, path: &str) {
        fs::remove_file(self.dir.join(path)).unwrap()
    }
    /// Every file in the folder `data`, which is what dvn tracks in most tests.
    fn data(&self) -> BTreeMap<String, String> {
        let entries = fs::read_dir(self.dir.join("data")).unwrap();
        let name = |e: fs::DirEntry| e.file_name().into_string().unwrap();
        let names = entries.map(|e| name(e.unwrap()));
        names
            .map(|n| (n.clone(), self.read(&format!("data/{n}"))))
            .collect()
    }

    /// Commit everything that Git does not ignore.
    fn record(&self, message: &str) {
        self.git(&["add", "-A", "."]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
    }
    /// Commit the data, and then the lock with the code.
    fn save(&self, message: &str) {
        self.ok(&["commit", "-m", message]);
        self.record(message)
    }
    fn lock(&self) -> BTreeMap<String, String> {
        ids(&self.read("dvn.lock"))
    }
    /// The state of every file that `status --lock` lists, with every byte read.
    fn states(&self) -> BTreeMap<String, String> {
        let lines = self.json(&["status", "--lock", "--exact"]);
        let text = |line: &Value, field: &str| match line[field].as_str() {
            Some(text) => text.to_string(),
            None => panic!("assumed: a line \"file\" with a text {field:?}: {line}"),
        };
        let files = lines.iter().filter(|line| line["type"] == "file");
        files.map(|l| (text(l, "path"), text(l, "state"))).collect()
    }
    /// Whether the content that the lock names is in this repository.
    fn held(&self, path: &str) -> bool {
        let lines = self.json(&["status", "--lock"]);
        let line = lines.iter().find(|line| line["path"] == path).unwrap();
        let held = line["held"].as_bool();
        held.unwrap_or_else(|| panic!("assumed: a field \"held\" that is true or false: {line}"))
    }
    /// Check that the data is what the lock says, and that Git and dvn both know that.
    fn settled(&self) {
        let states = self.states();
        assert!(!states.is_empty());
        assert!(states.values().all(|state| state == "same"), "{states:?}");
        assert_eq!(self.json(&["status"]).pop().unwrap()["clean"], true);
        assert_eq!(self.git(&["status", "--porcelain"]).out, "");
    }
    /// Take away the hook that lets the data follow a reset and a stash, as with a Git from
    /// before 2019, which does not know it. Then that is done by hand.
    fn by_hand(&self) {
        fs::remove_file(self.hook("post-index-change")).unwrap()
    }
    fn commits(&self) -> u64 {
        self.json(&["log"]).pop().unwrap()["commits"]
            .as_u64()
            .unwrap()
    }
    fn hook(&self, name: &str) -> PathBuf {
        let folder = self.git(&["rev-parse", "--git-path", "hooks"]).out;
        self.dir.join(folder.trim_end()).join(name)
    }
    fn set_hook(&self, name: &str, text: &str) {
        let path = self.hook(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap()
        }
    }
    fn ignored(&self, path: &str) -> bool {
        let answer = self.run_git(&["check-ignore", "-q", "--no-index", "--", path]);
        assert!(matches!(answer.code, Some(0 | 1)), "{}", answer.all);
        answer.code == Some(0)
    }
}

/// The last line of an error, which has to be JSON.
fn error_of(answer: &Answer) -> Value {
    let line = answer.err.lines().last().unwrap_or_default();
    let error: Value = serde_json::from_str(line).unwrap_or_else(|_| panic!("{}", answer.all));
    assert_eq!(error["type"], "error", "{}", answer.all);
    error
}
fn commands(error: &Value) -> Vec<&str> {
    let next = error["next"].as_array().unwrap();
    next.iter()
        .map(|step| step["command"].as_str().unwrap())
        .collect()
}

/// The files of a lock and their IDs.
fn ids(lock: &str) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut path = "";
    for line in lock.lines() {
        if let Some(name) = line.strip_prefix("[\"") {
            path = name.strip_suffix("\"]").unwrap()
        } else if let Some(id) = line.strip_prefix("id = \"") {
            found.insert(path.to_string(), id.trim_end_matches('"').to_string());
        }
    }
    found
}

/// A paper with two files of data, connected with Git, and one commit in both.
fn project(w: &World) -> Folder {
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.write("data/b.csv", B1);
    p.write("code.py", "print(1)\n");
    p.ok(&["add", "data/a.csv", "data/b.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    p.record("first");
    p
}

/// The same with two more files, and a branch `side` that changes a and b, adds c, has no d
/// and leaves f. The branch `main` is checked out.
fn two_branches(w: &World) -> Folder {
    let p = project(w);
    p.write("data/d.csv", D);
    p.write("data/f.csv", F);
    p.ok(&["add", "data/d.csv", "data/f.csv"]);
    p.save("more");
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.write("data/b.csv", B2);
    p.write("data/c.csv", C);
    p.ok(&["add", "data/c.csv"]);
    p.ok(&["rm", "--cached", "--", "data/d.csv"]);
    p.remove("data/d.csv");
    p.save("side");
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.data(), main_data(), "switching back brings the data");
    p
}
fn files(all: &[(&str, &str)]) -> BTreeMap<String, String> {
    let owned = |(name, text): &(&str, &str)| (name.to_string(), text.to_string());
    all.iter().map(owned).collect()
}
fn main_data() -> BTreeMap<String, String> {
    files(&[("a.csv", A1), ("b.csv", B1), ("d.csv", D), ("f.csv", F)])
}
fn side_data() -> BTreeMap<String, String> {
    files(&[("a.csv", A2), ("b.csv", B2), ("c.csv", C), ("f.csv", F)])
}

/// A clone of the paper with a repository of its own, which has the first version of the
/// data. It also holds B2, from an earlier commit.
fn colleague(w: &World) -> Folder {
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    c.ok(&["init"]);
    c.write("data/a.csv", A1);
    c.write("data/b.csv", B2);
    c.ok(&["add", "data/a.csv", "data/b.csv"]);
    // This is not what the lock names, so the files have to be named.
    let both = ["data/a.csv", "data/b.csv"];
    c.ok(&["commit", "-m", "what is here", "--", both[0], both[1]]);
    c.write("data/b.csv", B1);
    c.ok(&["commit", "-m", "what the paper has"]);
    // The local copy has the same files but a different history.
    c.git(&[
        "restore",
        "--source=HEAD",
        "--staged",
        "--worktree",
        "dvn.lock",
    ]);
    c.ok(&["git", "on"]);
    c.settled();
    c
}
