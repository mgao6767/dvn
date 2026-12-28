//! dvn beside Git: the built program and the real Git in folders of their own.
//!
//! A message that starts with "assumed:" checks something that the design leaves open. If it
//! fails, the test may be wrong and not the program.
mod mixed;
mod reproduce;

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

// The tests themselves.

#[test]
fn the_tests_use_their_own_git_and_the_built_dvn() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    let config = p.git(&["config", "--list", "--show-origin"]).out;
    // The Git that Apple ships reads a file of its own that nothing switches off. It names
    // the keychain and the first branch, and no test depends on either.
    let own = |line: &str| {
        line.starts_with("file:.git/config")
            || line.starts_with("file:/Library/Developer/")
                && line.contains("/usr/share/git-core/gitconfig\t")
    };
    assert!(config.lines().all(own), "{config}");
    p.set_hook("pre-commit", "#!/bin/sh\ndvn --version >&2\n");
    let version = format!("dvn {}", env!("CARGO_PKG_VERSION"));
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    assert_eq!(p.git(&commit).err.trim(), version);
    p.set_hook("pre-commit", "#!/bin/sh\ncommand -v dvn\nexit 0\n");
    assert_eq!(p.without_dvn().git(&commit).err, "");
    assert_eq!(p.git(&["log", "--format=%an %s"]).out, "Test x\nTest x\n");
}

// Without a lock.

#[test]
fn without_a_lock_nothing_is_different() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.write("data/a.csv", A2);
    let end = p.json(&["status"]).pop().unwrap();
    assert_eq!((&end["pending"], &end["clean"]), (&1.into(), &false.into()));
    p.ok(&["commit", "-a", "-m", "second"]);
    for name in ["dvn.lock", ".gitignore", ".gitattributes"] {
        assert!(!p.exists(name), "{name}")
    }
    p.git(&["commit", "-q", "--allow-empty", "-m", "x"]);
    p.git(&["switch", "-q", "-c", "side"]);
    p.ok(&["checkout", "HEAD~1", "--", "."]);
    assert_eq!(p.read("data/a.csv"), A1);
    // The latest commit is still what everything is compared with.
    assert_eq!(p.json(&["status"]).pop().unwrap()["pending"], 1);
    assert!(
        p.json(&["log"])
            .iter()
            .all(|line| line.get("tags").is_none())
    );
    p.run(&["checkout", "--lock"]).failed();
    assert_eq!(p.read("data/a.csv"), A1);
    assert!(!p.exists("dvn.lock"));
}

#[test]
fn a_git_commit_without_a_lock_leaves_the_data_alone() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.write("code.py", "print(1)\n");
    p.record("before dvn");
    p.git(&["branch", "old"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    p.record("with dvn");
    p.git(&["switch", "-q", "old"]);
    assert!(!p.exists("dvn.lock"));
    assert_eq!(p.read("data/a.csv"), A1);
    p.write("data/a.csv", PRECIOUS);
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.read("data/a.csv"), PRECIOUS);
}

// Turning it on and off.

#[test]
fn commit_all_warns_about_an_output_neither_program_tracks() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["git", "on"]);
    p.write("run.do", "save data/sample.dta, replace");
    p.write(".dvnignore", "private.dta\n");
    p.write(".gitignore", "scratch.dta\n");
    p.git(&["add", "run.do", ".dvnignore"]);
    p.write("private.dta", "private");
    p.write("scratch.dta", "temporary");
    p.write("data/sample.dta", A1);
    let first = p.ok(&["commit", "-am", "first"]);
    assert!(
        first.err.contains("warning[untracked-files]"),
        "{}",
        first.all
    );
    assert!(first.err.contains("data/sample.dta"), "{}", first.all);
    for name in [
        "run.do",
        "private.dta",
        "scratch.dta",
        ".gitignore",
        ".gitattributes",
        "dvn.lock",
    ] {
        assert!(!first.err.contains(name), "{}", first.all);
    }
    p.ok(&["add", "data/sample.dta"]);
    p.ok(&["commit", "-m", "first"]);
    let again = p.ok(&["commit", "-am", "same"]);
    assert!(again.err.is_empty(), "{}", again.all);
    let lock = p.read("dvn.lock");
    p.write("data/keys.dta", B1);
    let later = p.ok(&["commit", "-am", "keys", "--json"]);
    let warning: Value = serde_json::from_str(later.err.trim()).unwrap();
    assert_eq!(warning["warning"], "untracked-files");
    assert_eq!(warning["next"][0]["command"], "git status -s");
    assert!(later.err.contains("data/keys.dta"));
    assert!(!later.err.contains("sample.dta"));
    assert_eq!(later.lines()[0]["new"], false);
    assert_eq!(p.read("dvn.lock"), lock);
}

#[test]
fn on_writes_the_lock_and_all_that_git_needs() {
    let w = World::new();
    let p = w.folder("paper");
    let alone = p.ok(&["init"]).out;
    assert!(!alone.contains("Git"), "{alone}");
    fs::remove_dir_all(p.dir.join(".dvn")).unwrap();
    p.git(&["init", "-q", "-b", "main"]);
    let said = p.ok(&["init"]).out;
    assert!(said.contains("dvn git on"), "{said}");
    // Not in the order of the paths.
    p.write("data/b.csv", B1);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/b.csv"]);
    p.ok(&["add", "data/a.csv"]);
    let changes = p.json(&["diff", "--staged"]);
    let id = |path: &str| {
        let line = changes.iter().find(|line| line["path"] == path).unwrap();
        line["new_id"].as_str().unwrap().to_string()
    };
    let (a, b) = (id("data/a.csv"), id("data/b.csv"));
    p.ok(&["commit", "-m", "first"]);
    let said = p.ok(&["git", "on"]);
    let said = said.out + &said.err;
    for word in ["names", "sizes", "IDs"] {
        assert!(said.contains(word), "assumed: what becomes visible: {said}")
    }
    let (la, lb) = (A1.len(), B1.len());
    let log = p.json(&["log"]);
    let commit = log[0]["id"].as_str().unwrap();
    let lock = format!(
        "version = 1\n# dvn commit {commit}\n\n[\"data/a.csv\"]\nid = \"{a}\"\nbytes = {la}\n\n[\"data/b.csv\"]\nid = \"{b}\"\nbytes = {lb}\n"
    );
    assert_eq!(p.read("dvn.lock"), lock);
    let ignore = p.read(".gitignore");
    assert!(
        ignore.starts_with("# Data files, tracked by dvn"),
        "{ignore}"
    );
    assert!(p.ignored("data/a.csv") && p.ignored("data/b.csv"));
    // The patterns are for these files, and not for others with their names.
    assert!(!p.ignored("a.csv") && !p.ignored("other/data/a.csv"));
    assert!(!p.ignored("dvn.lock"));
    let attributes = p.read(".gitattributes");
    let line = "dvn.lock text eol=lf diff=dvn merge=dvn";
    assert!(attributes.lines().any(|l| l == line), "{attributes}");
    let command = p.git(&["config", "--local", "--get", "diff.dvn.command"]);
    assert!(command.out.contains("git diff-driver"), "{}", command.out);
    for name in [
        "post-checkout",
        "post-merge",
        "post-rewrite",
        "post-index-change",
        "pre-commit",
    ] {
        let hook = fs::read_to_string(p.hook(name)).unwrap();
        assert!(hook.starts_with("#!/bin/sh\n"), "{hook}");
        assert!(hook.contains(&format!("git hook {name}")), "{hook}");
        assert!(hook.trim_end().ends_with("exit 0"), "{hook}");
    }
    p.record("first");
    let tracked = p.git(&["ls-files"]).out;
    assert_eq!(tracked, ".gitattributes\n.gitignore\ndvn.lock\n");
    p.settled();
}

#[test]
fn on_twice_changes_nothing() {
    let w = World::new();
    let p = project(&w);
    let look = || {
        let hooks = p.hook("x").parent().unwrap().to_path_buf();
        let mut found = Vec::new();
        for file in fs::read_dir(hooks).unwrap() {
            let path = file.unwrap().path();
            let text = fs::read(&path).unwrap();
            found.push((path, text))
        }
        found.sort();
        let names = ["dvn.lock", ".gitignore", ".gitattributes", ".git/config"];
        (found, names.map(|name| p.read(name)))
    };
    let before = look();
    p.ok(&["git", "on"]);
    assert!(before == look(), "a second time changes files");
    p.settled();
}

#[test]
fn on_works_in_a_folder_of_the_git_repository() {
    let w = World::new();
    let top = w.folder("paper");
    top.git(&["init", "-q", "-b", "main"]);
    let p = w.folder("paper/my study");
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    top.record("first");
    assert!(p.exists("dvn.lock") && !top.exists("dvn.lock"));
    assert!(p.ignored("data/a.csv"));
    let tracked = top.git(&["ls-files"]).out;
    assert!(!tracked.contains("a.csv"), "{tracked}");
    top.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.ok(&["commit", "-m", "second"]);
    let shown = top.git(&["diff", "--cached"]).out;
    assert!(
        shown.contains("data/a.csv") && shown.contains("4.0->9.25"),
        "{shown}"
    );
    let shown = p.within("data").git(&["diff", "--cached"]).out;
    assert!(shown.contains("4.0->9.25"), "{shown}");
    let quiet = top.git(&["commit", "-q", "-a", "-m", "second"]);
    assert_eq!(quiet.err, "", "nothing is wrong: {}", quiet.all);
    // From the top, from the folder and from one below it.
    top.git(&["switch", "-q", "main"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.within("data").git(&["switch", "-q", "side"]);
    assert_eq!(p.read("data/a.csv"), A2);
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    assert_eq!(
        p.ok(&["checkout", "git:side", "--output", "-", "--", "data/a.csv"])
            .out,
        A2
    );
    let below = p.within("data");
    let shown = below.ok(&["show", "git:side:a.csv"]).out;
    assert!(shown.contains("9.25"), "{shown}");
}

#[test]
fn on_leaves_a_hook_of_someone_else_and_says_what_to_add() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    let own = "#!/bin/sh\necho mine >&2\n";
    p.set_hook("post-checkout", own);
    let said = p.ok(&["git", "on"]);
    p.by_hand();
    assert_eq!(fs::read_to_string(p.hook("post-checkout")).unwrap(), own);
    assert!(p.hook("post-merge").exists() && p.hook("pre-commit").exists());
    let said = format!("{}{}", said.out, said.err);
    let line = said.lines().find(|l| l.contains("git hook post-checkout"));
    let line = line
        .unwrap_or_else(|| panic!("no line to add: {said}"))
        .trim();
    p.record("first");
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("second");
    let switched = p.git(&["switch", "-q", "main"]);
    assert!(switched.err.contains("mine"), "{}", switched.all);
    assert_eq!(p.read("data/a.csv"), A2, "nothing of dvn ran");
    // The line does what it is for.
    p.set_hook("post-checkout", &format!("{own}{line}\n"));
    p.git(&["switch", "-q", "side"]);
    let switched = p.git(&["switch", "-q", "main"]);
    assert!(switched.err.contains("mine"), "{}", switched.all);
    assert_eq!(
        p.read("data/a.csv"),
        A1,
        "assumed: the line can be added as it is printed: {line}"
    );
    p.ok(&["git", "off"]);
    let kept = fs::read_to_string(p.hook("post-checkout")).unwrap();
    assert!(kept.starts_with(own), "{kept}");
}

#[test]
fn on_adds_to_files_without_a_last_line_break() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.write(".gitignore", "*.log");
    p.write(".gitattributes", "*.py text");
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    assert!(p.read(".gitignore").starts_with("*.log\n"));
    assert!(p.read(".gitattributes").starts_with("*.py text\n"));
    assert!(p.ignored("x.log") && p.ignored("data/a.csv"));
    let seen = p.git(&["check-attr", "text", "diff", "--", "x.py", "dvn.lock"]);
    for line in [
        "x.py: text: set",
        "dvn.lock: text: set",
        "dvn.lock: diff: dvn",
    ] {
        assert!(seen.out.lines().any(|l| l == line), "{}", seen.all)
    }
    p.ok(&["git", "off"]);
    assert_eq!(p.read(".gitattributes").trim_end(), "*.py text");
}

#[test]
fn on_names_data_that_git_tracks() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.write("data/a.csv", A1);
    p.write("data/b.csv", B1);
    p.git(&["add", "data/a.csv"]);
    p.git(&["commit", "-q", "-m", "data in Git"]);
    p.ok(&["init"]);
    p.ok(&["add", "data/a.csv", "data/b.csv"]);
    p.ok(&["commit", "-m", "first"]);
    let said = p.ok(&["git", "on"]);
    let said = said.out + &said.err;
    let line = said.lines().find(|line| line.contains("git rm --cached"));
    let line = line.unwrap_or_else(|| panic!("no next step: {said}"));
    assert!(
        line.contains("data/a.csv") && !line.contains("data/b.csv"),
        "assumed: file and command are in one line: {said}"
    );
    // Only the user takes it out of Git.
    assert_eq!(p.git(&["ls-files", "data"]).out, "data/a.csv\n");
    assert_eq!(p.git(&["diff", "--cached", "--name-only"]).out, "");
}

#[test]
fn on_needs_git_and_a_repository_of_each() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    let q = w.folder("no git");
    q.ok(&["init"]);
    q.write("a.csv", A1);
    q.ok(&["add", "a.csv"]);
    q.ok(&["commit", "-m", "first"]);
    q.run(&["git", "on"]).failed();
    q.git(&["init", "-q", "-b", "main"]);
    q.without_git().refused(&["git", "on"], "git-not-found");
    for name in ["dvn.lock", ".gitignore", ".gitattributes"] {
        assert!(!p.exists(name) && !q.exists(name), "{name}")
    }
    q.ok(&["git", "on"]);
    // With neither, nothing is started.
    let n = w.folder("nothing");
    n.run(&["git", "on"]).failed();
    assert!(!n.exists(".dvn"));
}

#[test]
fn on_starts_what_is_missing_where_git_is_used_already() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.write("code.do", "use data\n");
    p.git(&["add", "code.do"]);
    p.git(&["commit", "-q", "-m", "code"]);
    // One command, and no dvn init before it.
    let on = p.ok(&["git", "on"]);
    assert!(on.out.contains("a repository of dvn in"), "{}", on.all);
    assert!(p.exists(".dvn") && p.exists("dvn.lock"));
    p.write("data/a.csv", A1);
    p.write("data/c.csv", A2);
    p.ok(&["add", "data"]);
    p.ok(&["commit", "-m", "first"]);
    p.git(&["add", "-A"]);
    p.git(&["commit", "-q", "-m", "data"]);
    assert_eq!(p.states()["data/a.csv"], "same");
    let again = p.json(&["git", "on"]);
    let end = again.last().unwrap();
    assert_eq!(end["changed"], false, "{end}");
    assert!(end.get("initialised").is_none(), "{end}");

    // A co-author clones, puts the data in its place, and runs the same one command.
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    assert!(!c.exists(".dvn") && c.exists("dvn.lock"));
    c.write("data/a.csv", A1);
    c.write("data/b.csv", A1);
    let on = c.within("data").json(&["git", "on"]);
    let end = on.last().unwrap();
    assert!(
        end["initialised"].as_str().unwrap().ends_with("clone"),
        "{end}"
    );
    assert_eq!(end["taken"], serde_json::json!(["data/a.csv"]), "{end}");
    assert!(c.exists(".dvn") && !c.exists("data/.dvn"));
    assert_eq!(c.states()["data/a.csv"], "same");
    assert!(c.held("data/a.csv"));
    assert_eq!(c.commits(), 1);
    // The lock is as it came, and nothing is left to do for Git.
    assert_eq!(c.lock(), p.lock());
    let left = c.git(&["status", "--porcelain"]).out;
    assert!(!left.contains("dvn.lock"), "{left}");
    assert!(!c.held("data/c.csv") && !c.exists("data/c.csv"));
    // From here on the clone is as any other: Git takes the data along.
    p.write("data/a.csv", A2);
    p.save("second");
    c.git(&["pull", "-q"]);
    assert!(!c.held("data/a.csv"));
    assert_eq!(c.read("data/a.csv"), A1);
}

#[test]
fn on_takes_no_file_that_is_not_what_the_lock_names() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["git", "on"]);
    p.write("data/a.csv", A1);
    p.write("data/b.csv", A1);
    p.ok(&["add", "data"]);
    p.save("first");
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    c.write("data/a.csv", A2);
    let on = c.ok(&["git", "on"]);
    assert!(on.out.contains("dvn status --lock"), "{}", on.all);
    assert!(!on.out.contains("taken into the history"), "{}", on.all);
    assert_eq!(c.commits(), 0);
    assert_eq!(c.read("data/a.csv"), A2);
    assert!(!c.exists("data/b.csv"));
    assert_eq!(c.lock(), p.lock());
}

#[test]
fn equal_data_has_one_id_wherever_it_is() {
    let w = World::new();
    let (p, q) = (w.folder("paper"), w.folder("elsewhere"));
    // Two histories by two people, with the same files at the end.
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["git", "on"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data"]);
    p.save("first");
    p.write("data/a.csv", A2);
    p.save("second");
    let q = q.with("DVN_AUTHOR", "Somebody Else");
    q.ok(&["init"]);
    q.write("data/a.csv", A2);
    q.ok(&["add", "data"]);
    q.ok(&["commit", "-m", "all at once"]);
    let (ours, theirs) = (p.json(&["log"]), q.json(&["log"]));
    let data = ours[0]["data"].as_str().unwrap().to_string();
    assert_eq!(data.len(), 64);
    assert_eq!(theirs[0]["data"], data.as_str());
    assert_ne!(ours[0]["id"], theirs[0]["id"]);
    assert_ne!(ours[1]["data"], data.as_str());
    let short = &data[..12];
    assert!(p.ok(&["log"]).out.contains(&format!("data: {short}")));
    // The lock says it too, with or without a repository.
    let end = p.json(&["status", "--lock"]).pop().unwrap();
    assert_eq!(end["data"], data.as_str(), "{end}");
    let bare = w.folder("bare");
    bare.write("dvn.lock", &p.read("dvn.lock"));
    bare.write("data/a.csv", A2);
    let end = bare.json(&["status", "--lock"]).pop().unwrap();
    assert_eq!(
        (&end["data"], &end["same"]),
        (&data.as_str().into(), &true.into())
    );
    assert!(bare.ok(&["status", "--lock"]).out.contains(&data));
    // It names the files wherever a revision goes, in full or by its start.
    let first = ours[1]["data"].as_str().unwrap().to_string();
    let rev = format!("data:{}", &first[..10]);
    p.ok(&["checkout", &rev, "--into", "old"]);
    assert_eq!(p.read("old/data/a.csv"), A1);
    let shown = p.ok(&["show", &format!("{rev}:data/a.csv")]).out;
    assert!(
        shown.contains("3.5") && shown.contains("4 lines"),
        "{shown}"
    );
    p.ok(&["diff", &rev, &format!("data:{data}")]);
    // The same data twice in a history is the newer commit, and no doubt.
    p.write("data/a.csv", A1);
    p.save("back");
    let back = p.json(&["log"]);
    assert_eq!(back[0]["data"], first.as_str());
    p.ok(&["checkout", &rev, "--into", "again"]);
    for wrong in ["data:", "data:12345", "data:zzzzzzzzzz", "data:0000000000"] {
        p.refused(&["checkout", wrong, "--into", "none"], "unknown-revision");
    }
    q.refused(&["checkout", &rev, "--into", "none"], "unknown-revision");
}

#[test]
fn a_commit_says_who_made_it_and_with_which_code() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["git", "on"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data"]);
    // No commit of Git yet: who, and no code.
    p.ok(&["commit", "-m", "first"]);
    let first = &p.json(&["log"])[0];
    assert_eq!(first["author"], "Test", "{first}");
    assert_eq!(first["email"], "test@example.com", "{first}");
    assert!(first.get("code").is_none(), "{first}");
    p.git(&["commit", "-q", "-m", "first"]);
    let head = p.git(&["rev-parse", "HEAD"]).out.trim().to_string();
    // The configuration of the clone, where no variable says it.
    p.git(&["config", "user.name", "Grace Hopper"]);
    p.git(&["config", "user.email", "grace@example.org"]);
    let plain = p.with("GIT_AUTHOR_NAME", "").with("GIT_AUTHOR_EMAIL", "");
    p.write("data/a.csv", A2);
    plain.ok(&["commit", "-m", "second"]);
    let second = &p.json(&["log"])[0];
    assert_eq!(second["author"], "Grace Hopper", "{second}");
    assert_eq!(second["email"], "grace@example.org", "{second}");
    assert_eq!(second["code"], head.as_str(), "{second}");
    let text = p.ok(&["log"]).out;
    let line = format!(
        "  author: Grace Hopper <grace@example.org>  code: {}  data: ",
        &head[..12]
    );
    assert!(text.contains(&line), "{text}");
    // DVN_AUTHOR wins, and empty it names nobody. A revert says it as a commit does.
    let ada = p.with("DVN_AUTHOR", " Ada Lovelace  <ada@example.org> ");
    ada.ok(&["revert", "HEAD"]);
    let third = &p.json(&["log"])[0];
    assert_eq!(third["author"], "Ada Lovelace", "{third}");
    assert_eq!(third["email"], "ada@example.org", "{third}");
    p.write("data/a.csv", "x\n1\n");
    p.with("DVN_AUTHOR", "").ok(&["commit", "-m", "fourth"]);
    let fourth = &p.json(&["log"])[0];
    assert!(fourth.get("author").is_none() && fourth.get("email").is_none());
    assert_eq!(fourth["code"], head.as_str(), "{fourth}");
    // A name is one line, whatever it holds.
    p.write("data/a.csv", "x\n2\n");
    p.with("DVN_AUTHOR", "A\u{1b}[31m, \"B\"\tC")
        .ok(&["commit", "-m", "fifth"]);
    let fifth = &p.json(&["log"])[0];
    assert_eq!(fifth["author"], "A[31m, \"B\"C", "{fifth}");
    p.ok(&["verify"]);
}

#[test]
fn on_uses_the_folder_for_hooks_that_git_names() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.git(&["config", "core.hooksPath", "my hooks"]);
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    assert!(p.exists("my hooks/post-checkout"));
    assert!(!p.exists(".git/hooks/post-checkout"));
    p.record("first");
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("second");
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.read("data/a.csv"), A1);
}

#[test]
fn off_takes_back_what_on_did_but_the_lock() {
    let w = World::new();
    let p = two_branches(&w);
    p.write(
        ".gitattributes",
        &format!("{}*.py text\n", p.read(".gitattributes")),
    );
    p.record("attributes");
    let kept = ["dvn.lock", ".gitignore"].map(|name| p.read(name));
    p.ok(&["git", "off"]);
    assert_eq!(kept, ["dvn.lock", ".gitignore"].map(|name| p.read(name)));
    assert_eq!(p.read(".gitattributes"), "*.py text\n");
    for name in [
        "post-checkout",
        "post-merge",
        "post-rewrite",
        "post-index-change",
        "pre-commit",
    ] {
        assert!(!p.hook(name).exists(), "{name}")
    }
    let config = p.run_git(&["config", "--local", "--get", "diff.dvn.command"]);
    assert_eq!(config.code, Some(1), "{}", config.all);
    p.ok(&["git", "off"]);
    p.record("off");
    // The data stays where it is, and the lock still works by hand.
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.data(), main_data());
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.data(), side_data());
    p.ok(&["git", "on"]);
    p.record("on again");
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.data(), main_data());
}

#[test]
fn a_repository_with_blocks_of_one_size_has_no_lock() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init", "--profile", "fixed"]);
    p.write("a.csv", A1);
    p.ok(&["add", "a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    assert_eq!(p.refused(&["git", "on"], "unsupported")["exit"], 5);
    for name in ["dvn.lock", ".gitignore", ".gitattributes"] {
        assert!(!p.exists(name), "{name}")
    }
    p.write("dvn.lock", "version = 1\n");
    p.refused(&["status"], "unsupported");
}

// The lock.

#[test]
fn the_same_data_has_one_data_id_and_can_have_two_histories() {
    let w = World::new();
    let p = project(&w);
    let q = w.folder("other");
    q.git(&["init", "-q", "-b", "main"]);
    q.ok(&["init"]);
    // Another history, order and way to the same files.
    q.write("data/b.csv", B2);
    q.ok(&["add", "data/b.csv"]);
    q.ok(&["commit", "-m", "one"]);
    q.ok(&["git", "on"]);
    let one = q.read("dvn.lock");
    assert_ne!(one, p.read("dvn.lock"));
    q.write("data/b.csv", B1);
    q.write("data/a.csv", A1);
    q.ok(&["add", "data/a.csv"]);
    assert!(q.ignored("data/a.csv"), "add keeps .gitignore up to date");
    assert_eq!(q.read("dvn.lock"), one, "only commit writes the lock");
    q.ok(&["commit", "-m", "two"]);
    assert_eq!(q.lock(), p.lock());
    assert_ne!(q.read("dvn.lock"), p.read("dvn.lock"));
    assert_eq!(q.json(&["log"])[0]["data"], p.json(&["log"])[0]["data"]);
    // What is not tracked any more leaves the lock, and stays ignored.
    q.ok(&["rm", "--cached", "--", "data/a.csv"]);
    q.ok(&["commit", "-m", "three"]);
    assert_eq!(q.lock().into_keys().collect::<Vec<_>>(), ["data/b.csv"]);
    assert!(q.ignored("data/a.csv"));
}

#[test]
fn a_commit_starts_from_the_lock_and_not_from_the_latest_one() {
    let w = World::new();
    let p = two_branches(&w);
    // The latest commit is that of the other branch.
    assert_eq!(p.json(&["diff"]).pop().unwrap()["different"], false);
    assert_eq!(p.json(&["diff", "HEAD"]).pop().unwrap()["different"], false);
    assert_eq!(p.json(&["diff", "side"]).pop().unwrap()["different"], true);
    let (lock, commits) = (p.read("dvn.lock"), p.commits());
    let line = &p.json(&["commit", "-m", "nothing new"])[0];
    assert_eq!(line["new"], false, "{line}");
    assert_eq!((p.read("dvn.lock"), p.commits()), (lock, commits));
    let before = p.lock();
    p.write("data/b.csv", B3);
    p.write("data/f.csv", "not part of it\n");
    let line = &p.json(&["commit", "-m", "only b", "--", "data/b.csv"])[0];
    let counts = ["new", "added", "modified", "removed"].map(|field| &line[field]);
    let expected: [Value; 4] = [true.into(), 0.into(), 1.into(), 0.into()];
    assert_eq!(
        counts,
        expected.each_ref(),
        "assumed: counted from the lock: {line}"
    );
    // Every other file is that of this branch.
    let mut after = p.lock();
    assert_ne!(after["data/b.csv"], before["data/b.csv"]);
    after.insert("data/b.csv".into(), before["data/b.csv"].clone());
    assert_eq!(after, before);
    let of = |rev: &str, path| p.ok(&["checkout", rev, "--output", "-", "--", path]).out;
    assert_eq!(of("HEAD", "data/a.csv"), A1);
    assert_eq!(of("HEAD", "data/b.csv"), B3);
    assert_eq!(of("HEAD~1", "data/a.csv"), A1);
    assert_eq!(of("side", "data/a.csv"), A2);
    assert_eq!(p.states()["data/f.csv"], "changed");
    // Only this branch is in the log.
    let log = p.json(&["log"]);
    let line: Vec<_> = log.iter().filter(|line| line["type"] == "commit").collect();
    assert_eq!(line.len() as u64, commits + 1);
    assert!(
        line.windows(2)
            .all(|pair| pair[0]["parent"] == pair[1]["id"])
    );
    p.ok(&["commit", "-m", "all"]);
    p.record("main goes on");
    p.settled();
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.data(), side_data());
    p.ok(&["verify"]);
}

#[test]
fn a_commit_repairs_a_lock_that_is_behind() {
    let w = World::new();
    let p = project(&w);
    let old = p.read("dvn.lock");
    p.write("data/a.csv", A2);
    p.save("second");
    let new = p.read("dvn.lock");
    // The data is that of the latest commit, but the lock is not.
    p.write("dvn.lock", &old);
    assert_eq!(p.states()["data/a.csv"], "other");
    assert_eq!(p.json(&["status"]).pop().unwrap()["pending"], 1);
    // It looks as if Git had changed it, so the file has to be named.
    p.refused(&["commit", "-m", "again"], "behind-lock");
    assert_eq!(p.read("dvn.lock"), old);
    p.ok(&["commit", "-m", "again", "--", "data/a.csv"]);
    assert_eq!(p.read("dvn.lock"), new);
    p.settled();
}

/// Keeps files in a folder from being replaced. None if this user can do it all the same.
#[cfg(windows)]
fn keep(p: &Folder) -> Option<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // Others may read it, and that is all.
    let mut options = fs::OpenOptions::new();
    let options = options.read(true).share_mode(1);
    Some(options.open(p.dir.join("dvn.lock")).unwrap())
}
#[cfg(unix)]
struct Kept(PathBuf);
#[cfg(unix)]
impl Drop for Kept {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755)).unwrap()
    }
}
#[cfg(unix)]
fn keep(p: &Folder) -> Option<Kept> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&p.dir, fs::Permissions::from_mode(0o555)).unwrap();
    let kept = Kept(p.dir.clone());
    fs::write(p.dir.join("probe"), "").is_err().then_some(kept)
}
#[test]
fn a_commit_stands_if_only_the_lock_cannot_be_written() {
    let w = World::new();
    let p = project(&w);
    let lock = p.read("dvn.lock");
    let commits = p.commits();
    p.write("data/a.csv", A2);
    let Some(kept) = keep(&p) else {
        return;
    };
    let answer = p.run(&["commit", "-m", "second"]).failed();
    assert!(answer.err.contains("dvn.lock"), "{}", answer.all);
    // HEAD follows the old lock. The commit is safe on the local branch.
    assert_eq!(p.commits(), commits);
    assert_eq!(p.json(&["log", "HEAD@{0}"])[0]["message"], "second");
    drop(kept);
    assert_eq!(p.read("dvn.lock"), lock);
    assert_eq!(p.states()["data/a.csv"], "other");
    p.ok(&["commit", "-m", "again"]);
    p.record("second");
    p.settled();
    assert_eq!(p.read("data/a.csv"), A2);
}

#[test]
fn line_breaks_of_windows_do_no_harm() {
    let w = World::new();
    let p = project(&w);
    let lock = p.read("dvn.lock");
    p.write("dvn.lock", &lock.replace('\n', "\r\n"));
    assert!(p.states().values().all(|state| state == "same"));
    let line = &p.json(&["commit", "-m", "x"])[0];
    assert_eq!(line["new"], false);
    p.git(&["checkout", "-q", "--", "dvn.lock"]);
    // Git must not convert it, whatever the settings are. It does convert .gitignore.
    let clone = ["clone", "-q", "-c", "core.autocrlf=true", "paper", "clone"];
    w.folder(".").git(&clone);
    let c = w.folder("clone");
    assert_eq!(c.read("dvn.lock"), lock);
    assert!(c.read(".gitignore").contains("\r\n"));
    c.ok(&["init"]);
    c.write("data/a.csv", A1);
    c.write("data/b.csv", B1);
    c.ok(&["add", "data/a.csv", "data/b.csv"]);
    c.ok(&["commit", "-m", "first"]);
    c.ok(&["git", "on"]);
    c.settled();
    c.write("data/c.csv", C);
    c.ok(&["add", "data/c.csv"]);
    let ignore = c.read(".gitignore");
    for name in ["data/a.csv", "data/b.csv", "data/c.csv"] {
        assert!(c.ignored(name), "{name}");
        let lines = ignore.lines().filter(|line| line.contains(name));
        assert_eq!(lines.count(), 1, "{ignore}");
    }
}

#[test]
fn a_lock_that_makes_no_sense_is_refused() {
    let w = World::new();
    let p = project(&w);
    let good = p.read("dvn.lock");
    let id = &p.lock()["data/a.csv"];
    let before = p.data();
    let q = w.folder("no repository");
    let version = "version = 1";
    for bad in [
        good.replace(version, "version = 0"),
        good.replace(version, "version = 1\nsize = 3"),
        good.replace(id, "12ab"),
        good.replace(id, &"z".repeat(64)),
        good.replace(
            "id = ",
            "<<<<<<< HEAD\nid = \"0\"\n=======\n>>>>>>> side\nid = ",
        ),
        "not a lock".to_string(),
    ] {
        p.write("dvn.lock", &bad);
        q.write("dvn.lock", &bad);
        for error in [
            p.refused(&["status"], "bad-lock"),
            p.refused(&["checkout", "--lock", "--force"], "bad-lock"),
            p.refused(&["commit", "-m", "x"], "bad-lock"),
            p.refused(&["git", "on"], "bad-lock"),
            q.refused(&["status", "--lock"], "bad-lock"),
        ] {
            assert_eq!(error["exit"], 2, "{error}");
            let next = commands(&error);
            assert!(
                CONFLICT.iter().all(|step| next.contains(step)),
                "{bad}\n{error}"
            );
        }
        assert_eq!(p.read("dvn.lock"), bad);
    }
    // Names that lead elsewhere, or that are one file on some systems.
    p.write("../evil.csv", "outside");
    let head = p.read(".dvn/HEAD");
    for name in [
        "../evil.csv",
        ".dvn/HEAD",
        ".git/hooks/post-commit",
        "data/.GIT/config",
        "git~1/hooks/post-commit",
        ".g\u{200c}it/hooks/post-commit",
        "/evil.csv",
        "data/A.csv",
        "data/../b.csv",
    ] {
        p.write(
            "dvn.lock",
            &format!(
                "{good}\n[\"{name}\"]\nid = \"{id}\"\nbytes = {}\n",
                A1.len()
            ),
        );
        p.run(&["checkout", "--lock", "--force"]).failed();
        p.run(&["status", "--lock"]).failed();
    }
    assert_eq!(p.read("../evil.csv"), "outside");
    assert_eq!(p.read(".dvn/HEAD"), head);
    assert_eq!(p.data(), before);
    assert!(!p.hook("post-commit").exists());
    p.refused(&["add", ".git/config"], "unsupported-path");
    // A later version may say more about a file.
    p.write("dvn.lock", &good.replace("bytes = ", "rows = 3\nbytes = "));
    assert!(p.states().values().all(|state| state == "same"));
}

// The data follows Git.

#[test]
fn switching_brings_the_data_along() {
    let w = World::new();
    let p = two_branches(&w);
    p.settled();
    let answer = p.git(&["switch", "-q", "side"]);
    assert!(
        !answer.err.trim().is_empty(),
        "one line says what was restored"
    );
    assert_eq!(answer.err.lines().count(), 1, "{}", answer.all);
    assert_eq!(p.data(), side_data());
    p.settled();
    // A tag, the branch before, and the older command.
    p.git(&["tag", "v1", "main"]);
    p.git(&["checkout", "-q", "v1"]);
    assert_eq!(p.data(), main_data());
    p.git(&["switch", "-q", "-"]);
    assert_eq!(p.data(), side_data());
    p.git(&["checkout", "-q", "main"]);
    assert_eq!(p.data(), main_data());
    p.settled();
    // A new branch at the same place has nothing to do.
    p.git(&["switch", "-q", "-c", "third"]);
    assert_eq!(p.data(), main_data());
    // Nothing that a branch needs is removed.
    p.ok(&["gc"]);
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.data(), side_data());
    p.ok(&["verify"]);
}

#[test]
fn taking_only_the_lock_from_git_moves_no_data() {
    let w = World::new();
    let p = two_branches(&w);
    p.git(&["checkout", "-q", "side", "--", "dvn.lock"]);
    assert_eq!(p.data(), main_data());
    let states = p.states();
    let state = |name: &str| states[&format!("data/{name}.csv")].as_str();
    let found = ["a", "b", "c", "f"].map(state);
    assert_eq!(found, ["other", "other", "missing", "same"]);
    assert_eq!(
        state("d"),
        "other",
        "assumed: a commit holds it, the lock has no such file"
    );
    p.ok(&["checkout", "--lock", "--", "data/b.csv"]);
    let mut half = main_data();
    half.insert("b.csv".into(), B2.into());
    assert_eq!(p.data(), half);
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.data(), side_data());
    // Once more there is nothing to do.
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.data(), side_data());
}

#[test]
fn the_state_of_every_file_is_told() {
    let w = World::new();
    let p = two_branches(&w);
    let code = |args: &[&str]| p.run(&[&["status", "--lock"], args].concat()).code;
    assert_eq!(code(&["--exit-code"]), Some(0));
    p.write("data/a.csv", A2);
    p.write("data/b.csv", PRECIOUS);
    p.remove("data/d.csv");
    p.write("data/new.csv", "new\n");
    p.ok(&["add", "data/new.csv"]);
    let states = p.states();
    let state = |name: &str| states[&format!("data/{name}.csv")].as_str();
    let found = ["a", "b", "d", "f"].map(state);
    assert_eq!(found, ["other", "changed", "missing", "same"]);
    assert_eq!(state("new"), "changed", "assumed: no commit holds it");
    assert!(p.held("data/a.csv") && p.held("data/d.csv"));
    assert_eq!(code(&[]), Some(0));
    assert_eq!(code(&["--exit-code"]), Some(1));
    assert_eq!(code(&["--exact", "--exit-code"]), Some(1));
}

#[test]
fn merging_brings_both_changes() {
    let w = World::new();
    let p = project(&w);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("a on side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/b.csv", B2);
    p.save("b on main");
    p.git(&["merge", "-q", "--no-edit", "side"]);
    assert_eq!(p.data(), files(&[("a.csv", A2), ("b.csv", B2)]));
    p.settled();
    // Git made the merge. Repeating a commit makes no extra version.
    let commits = p.commits();
    assert_eq!(commits, 4);
    p.ok(&["tag", "merged"]);
    for _ in 0..2 {
        assert_eq!(p.json(&["commit", "-m", "merged"])[0]["new"], false);
        assert_eq!(p.git(&["status", "--porcelain"]).out, "");
        assert_eq!(p.commits(), commits);
    }
    assert_eq!(p.json(&["log", "merged^2"])[0]["message"], "a on side");
    // This one only moves the branch forward.
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.data(), files(&[("a.csv", A2), ("b.csv", B1)]));
    p.git(&["merge", "-q", "--ff-only", "main"]);
    assert_eq!(p.data(), files(&[("a.csv", A2), ("b.csv", B2)]));
    p.settled();
}

#[test]
fn a_conflict_is_solved_with_the_steps_that_the_error_names() {
    let w = World::new();
    let p = project(&w);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/a.csv", A3);
    p.save("main");
    let before = p.data();
    for (step, wanted) in CONFLICT.iter().zip([A2, A3]) {
        let merged = p.run_git(&["merge", "side"]);
        assert_eq!(merged.code, Some(1), "{}", merged.all);
        let marked = p.read("dvn.lock");
        assert!(marked.contains("<<<<<<<"), "{marked}");
        for args in [
            &["status"][..],
            &["status", "--lock"],
            &["diff"],
            &["commit", "-m", "x"],
            &["checkout", "--lock"],
            &["checkout", "--lock", "--force"],
        ] {
            let error = p.refused(args, "bad-lock");
            assert_eq!(error["exit"], 2);
            assert!(commands(&error).contains(step), "{error}");
        }
        assert_eq!(p.read("dvn.lock"), marked);
        assert_eq!(p.data(), before);
        let args: Vec<_> = step.split(' ').skip(1).collect();
        p.git(&args);
        assert_eq!(p.data(), before, "Git moves no data here");
        p.ok(&["checkout", "--lock"]);
        assert_eq!(p.read("data/a.csv"), wanted);
        p.git(&["add", "dvn.lock"]);
        p.git(&["commit", "-q", "-m", "merged"]);
        p.settled();
        p.git(&["reset", "-q", "--hard", "HEAD~1"]);
        p.ok(&["checkout", "--lock"]);
        assert_eq!(p.data(), before);
    }
}

#[test]
fn what_a_choice_in_a_conflict_drops_is_in_the_history() {
    // Two branches that add a file at the same place are a conflict for Git, in a clone
    // where dvn does not merge the lock.
    let w = World::new();
    let p = project(&w);
    p.git(&["config", "--unset", "merge.dvn.driver"]);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/c.csv", C);
    p.ok(&["add", "data/c.csv"]);
    p.save("c on side");
    p.git(&["switch", "-q", "main"]);
    assert!(!p.exists("data/c.csv"));
    p.write("data/d.csv", D);
    p.ok(&["add", "data/d.csv"]);
    p.save("d on main");
    let merged = p.run_git(&["merge", "side"]);
    assert_eq!(merged.code, Some(1), "{}", merged.all);
    assert_eq!(p.read("data/d.csv"), D);
    p.git(&["checkout", "--theirs", "--", "dvn.lock", ".gitignore"]);
    p.ok(&["checkout", "--lock"]);
    assert!(!p.exists("data/d.csv"));
    assert_eq!(p.read("data/c.csv"), C);
    let old = [
        "checkout",
        "git:main",
        "--output",
        "data/d.csv",
        "--",
        "data/d.csv",
    ];
    p.ok(&old);
    p.ok(&["add", "data/d.csv"]);
    p.save("both");
    let names: Vec<_> = p.data().into_keys().collect();
    assert_eq!(names, ["a.csv", "b.csv", "c.csv", "d.csv"]);
    p.settled();
}

#[test]
fn the_data_follows_a_reset_a_stash_a_revert_and_a_cherry_pick() {
    let w = World::new();
    let p = project(&w);
    p.write("data/a.csv", A2);
    p.save("second");
    let state = || p.states()["data/a.csv"].clone();
    let went = p.git(&["reset", "-q", "--hard", "HEAD~1"]);
    assert!(went.err.contains("dvn: data/a.csv is now"), "{}", went.all);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    // A stash takes the lock, and the data goes with it and comes back with it.
    p.write("data/a.csv", A3);
    p.ok(&["commit", "-m", "third"]);
    p.git(&["stash", "-q"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    p.git(&["stash", "pop", "-q"]);
    assert_eq!((state(), p.read("data/a.csv")), ("same".into(), A3.into()));
    p.record("third");
    // These two are commits that Git makes itself.
    p.git(&["revert", "--no-edit", "HEAD"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    p.git(&["cherry-pick", "HEAD~1"]);
    assert_eq!(p.read("data/a.csv"), A3);
    p.settled();
    // The same from a folder below, and nothing is said where nothing is to do.
    let below = p.within("data");
    let went = below.git(&["reset", "-q", "--hard", "HEAD~1"]);
    assert_eq!(went.err.lines().count(), 1, "{}", went.all);
    assert_eq!(p.read("data/a.csv"), A1);
    let went = p.git(&["reset", "-q", "--hard"]);
    assert_eq!(went.err, "", "{}", went.all);
    // Data that no commit holds stays, and one line says so.
    p.write("data/a.csv", PRECIOUS);
    let went = p.git(&["reset", "-q", "--hard", "HEAD@{1}"]);
    assert!(went.err.contains("dvn"), "{}", went.all);
    assert_eq!(
        (state(), p.read("data/a.csv")),
        ("changed".into(), PRECIOUS.into())
    );
}

#[test]
fn status_tells_the_truth_where_git_runs_no_hook() {
    let w = World::new();
    let p = project(&w);
    p.write("data/a.csv", A2);
    p.save("second");
    p.by_hand();
    let state = || p.states()["data/a.csv"].clone();
    p.git(&["reset", "-q", "--hard", "HEAD~1"]);
    assert_eq!((state(), p.read("data/a.csv")), ("other".into(), A2.into()));
    assert_eq!(p.json(&["status"]).pop().unwrap()["pending"], 1);
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    // The stash takes the lock and leaves the data.
    p.write("data/a.csv", A3);
    p.ok(&["commit", "-m", "third"]);
    p.git(&["stash", "-q"]);
    assert_eq!((state(), p.read("data/a.csv")), ("other".into(), A3.into()));
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.settled();
    p.git(&["stash", "pop", "-q"]);
    assert_eq!(state(), "other");
    p.ok(&["checkout", "--lock"]);
    assert_eq!((state(), p.read("data/a.csv")), ("same".into(), A3.into()));
}

#[test]
fn a_commit_puts_the_lock_into_the_next_commit_of_git() {
    let w = World::new();
    let p = project(&w);
    let cached = || p.git(&["diff", "--cached", "--name-only"]).out;
    p.write("data/a.csv", A2);
    let lines = p.json(&["commit", "-m", "second"]);
    let staged: Vec<&Value> = lines.iter().filter(|l| l["type"] == "staged").collect();
    assert_eq!(staged.len(), 1, "{lines:?}");
    assert_eq!(staged[0]["path"], "dvn.lock");
    assert_eq!(cached(), "dvn.lock\n");
    p.git(&["commit", "-q", "-m", "second"]);
    p.settled();
    // A new data file brings a line of .gitignore, which goes along.
    p.write("data/c.csv", C);
    p.ok(&["add", "data/c.csv"]);
    let said = p.ok(&["commit", "-m", "third"]).out;
    let line = "in the next commit of Git: dvn.lock, .gitignore";
    assert!(said.contains(line), "{said}");
    assert_eq!(cached(), ".gitignore\ndvn.lock\n");
    p.git(&["commit", "-q", "-m", "third"]);
    p.settled();
    // A line of someone else in .gitignore is theirs to add.
    let ignore = p.read(".gitignore");
    p.write(".gitignore", &format!("{ignore}*.log\n"));
    p.write("data/d.csv", D);
    p.ok(&["add", "data/d.csv"]);
    p.ok(&["commit", "-m", "fourth"]);
    assert_eq!(cached(), "dvn.lock\n");
    p.record("fourth");
    p.settled();
    // A commit that changes no data adds nothing, and a revert is a commit.
    let lines = p.json(&["commit", "-m", "nothing"]);
    assert!(lines.iter().all(|l| l["type"] != "staged"), "{lines:?}");
    p.ok(&["revert", "HEAD"]);
    assert_eq!(cached(), "dvn.lock\n");
    // Where Git ignores the lock, it is left out and nothing is said.
    p.record("fifth");
    let exclude = p.read(".git/info/exclude");
    p.write(".git/info/exclude", &format!("{exclude}/dvn.lock\n"));
    p.git(&["rm", "-q", "--cached", "dvn.lock"]);
    p.git(&["commit", "-q", "-m", "without"]);
    p.write("data/a.csv", A3);
    let went = p.ok(&["commit", "-m", "sixth"]);
    assert_eq!((cached(), went.err), (String::new(), String::new()));
}

#[test]
fn forgetting_names_what_the_branches_of_git_still_use() {
    let w = World::new();
    let p = project(&w);
    p.git(&["tag", "v1"]);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/a.csv", A3);
    p.save("third");
    let lines = p.json(&["forget", "--", "data/a.csv"]);
    let named: Vec<&Value> = lines.iter().filter(|l| l["type"] == "named").collect();
    assert_eq!(named.len(), 1, "{lines:?}");
    assert_eq!(named[0]["path"], "data/a.csv");
    assert_eq!(named[0]["by"], serde_json::json!(["v1"]));
    let said = p.ok(&["forget", "--", "data/a.csv"]).out;
    let line = "Git still names a version of data/a.csv that goes: v1";
    assert!(said.contains(line), "{said}");
    let said = p.ok(&["forget", "--force", "--", "data/a.csv"]).out;
    let line = "Git still names a version of data/a.csv that is gone: v1";
    assert!(said.contains(line), "{said}");
    // Local branch tips keep their files. A tag alone does not.
    p.settled();
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.read("data/a.csv"), A2);
    assert!(p.held("data/a.csv"));
    p.git(&["switch", "--detach", "v1"]);
    assert!(!p.held("data/a.csv"));
    p.git(&["switch", "-q", "main"]);
    p.write("data/b.csv", B2);
    p.save("fourth");
    p.write("data/b.csv", B3);
    p.save("fifth");
    p.git(&["tag", "-d", "v1"]);
    p.git(&["branch", "-q", "-D", "side"]);
    let lines = p.json(&["forget", "--", "data/b.csv"]);
    assert!(lines.iter().any(|l| l["type"] == "file"), "{lines:?}");
    assert!(lines.iter().all(|l| l["type"] != "named"), "{lines:?}");
}

#[test]
fn the_log_names_the_branches_and_tags_of_git() {
    let w = World::new();
    let p = two_branches(&w);
    p.git(&["tag", "v1"]);
    assert_eq!(
        p.json(&["log"])[0]["git"],
        serde_json::json!(["main", "v1"])
    );
    let log = p.json(&["log", "side"]);
    assert_eq!(log[0]["git"], serde_json::json!(["side"]));
    assert_eq!(log[1]["git"], serde_json::json!(["main", "v1"]));
    assert!(log[2].get("git").is_none(), "{}", log[2]);
    let text = p.ok(&["log", "side"]).out;
    let line = text.lines().find(|line| line.contains("git: ")).unwrap();
    assert!(line.ends_with("git: side"), "{text}");
    assert!(text.contains("git: main, v1\n"), "{text}");
    // A branch whose data no commit here holds is named nowhere, and without Git
    // nothing is.
    let alone = p.without_git().json(&["log"]);
    assert!(alone.iter().all(|line| line.get("git").is_none()));
}

#[test]
fn the_data_of_a_git_revision_is_written_into_a_folder() {
    let w = World::new();
    let p = two_branches(&w);
    let all = ["checkout", "git:side", "--into", "package"];
    let end = p.json(&all).pop().unwrap();
    assert_eq!(
        (&end["files"], &end["path"]),
        (&4.into(), &"package".into())
    );
    for (name, text) in side_data() {
        assert_eq!(p.read(&format!("package/data/{name}")), text)
    }
    assert_eq!(p.data(), main_data());
    // No file is replaced, and then none is written.
    p.remove("package/data/c.csv");
    let error = p.refused(&all, "destination-exists");
    assert_eq!(error["exit"], 3);
    assert!(!p.exists("package/data/c.csv"));
    // Only the files that are named, and from a commit of dvn as well.
    let one = ["checkout", "git:side", "--into", "one", "--", "data/c.csv"];
    assert_eq!(p.json(&one).pop().unwrap()["files"], 1);
    assert!(p.exists("one/data/c.csv") && !p.exists("one/data/a.csv"));
    p.ok(&["checkout", "HEAD", "--into", "latest"]);
    assert!(!p.exists("latest/data/c.csv"));
    assert!(p.exists("latest/data/d.csv"));
    let none = ["checkout", "git:main", "--into", "two", "--", "data/c.csv"];
    p.refused(&none, "unknown-path");
    assert!(!p.exists("two"));
    let inside = ["checkout", "git:side", "--into", ".dvn/x"];
    p.refused(&inside, "unsupported-path");
    assert!(!p.exists(".dvn/x"));
    p.run(&["checkout", "--lock", "--into", "three"]).failed();
}

#[test]
fn rebasing_brings_the_data_along() {
    let w = World::new();
    let p = project(&w);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/b.csv", B2);
    p.save("main");
    p.git(&["switch", "-q", "side"]);
    p.git(&["rebase", "-q", "main"]);
    assert_eq!(p.data(), files(&[("a.csv", A2), ("b.csv", B2)]));
    p.settled();
    // The same with data that no commit holds.
    p.git(&["reset", "-q", "--hard", "HEAD~1"]);
    p.write("code.py", "print(2)\n");
    p.git(&["commit", "-q", "-a", "-m", "code"]);
    p.write("data/a.csv", PRECIOUS);
    p.git(&["rebase", "-q", "--onto", "HEAD~2", "HEAD~1"]);
    assert_ne!(
        p.states()["data/b.csv"],
        "same",
        "the lock is another one now"
    );
    assert_eq!(p.data(), files(&[("a.csv", PRECIOUS), ("b.csv", B2)]));
}

#[test]
fn an_interrupted_checkout_of_the_lock_is_finished_or_undone() {
    let w = World::new();
    let p = two_branches(&w);
    p.by_hand();
    for point in ["plan", "backup-0", "install-0", "after-head"] {
        p.git(&["reset", "-q", "--hard", "side"]);
        let killed = p.with("DVN_TEST_STOP", point).run(&["checkout", "--lock"]);
        assert_eq!(killed.code, Some(86), "{point}: {}", killed.all);
        p.ok(&["recover"]);
        let found = p.data();
        assert!(
            found == main_data() || found == side_data(),
            "{point}: {found:?}"
        );
        p.ok(&["checkout", "--lock"]);
        assert_eq!(p.data(), side_data(), "{point}");
        p.git(&["reset", "-q", "--hard", "HEAD~1"]);
        p.ok(&["checkout", "--lock"]);
        assert_eq!(p.data(), main_data(), "{point}");
    }
    p.settled();
    p.ok(&["verify"]);
}

// Data that no commit holds is never lost.

/// Ways to have data that only the disk has: what it is, where, and how it came about. All
/// of them begin on `main` and are in the way of `side`.
type Threat = (&'static str, &'static str, fn(&Folder));
const THREATS: [Threat; 9] = [
    ("an edit", "a", |p| p.write("data/a.csv", "edited\n")),
    ("an edit that shows in no size or time", "a", |p| {
        let path = p.dir.join("data/a.csv");
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        p.write("data/a.csv", PRECIOUS);
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(time).unwrap()
    }),
    ("an edit of a file that only this branch has", "d", |p| {
        p.write("data/d.csv", PRECIOUS)
    }),
    ("an edit of a file that is the same on both", "f", |p| {
        p.write("data/f.csv", PRECIOUS)
    }),
    (
        "a file of nobody where the other branch has one",
        "c",
        |p| p.write("data/c.csv", PRECIOUS),
    ),
    ("a new file where the other branch has one", "c", |p| {
        p.write("data/c.csv", PRECIOUS);
        p.ok(&["add", "data/c.csv"]);
        p.git(&["checkout", "-q", "--", ".gitignore"]);
    }),
    ("a new file that no branch has", "e", |p| {
        p.write("data/e.csv", PRECIOUS);
        p.ok(&["add", "data/e.csv"]);
        p.git(&["checkout", "-q", "--", ".gitignore"]);
    }),
    ("an edit that a failed commit stored in part", "a", |p| {
        p.write("data/a.csv", PRECIOUS);
        let killed = p.with("DVN_TEST_STOP", "before-head");
        let killed = killed.run(&["commit", "-m", "killed"]);
        assert_eq!(killed.code, Some(86), "{}", killed.all);
    }),
    ("an edit, and what dvn noted is damaged", "a", |p| {
        p.write("data/a.csv", PRECIOUS);
        p.write(".dvn/seen", "garbage\n")
    }),
];
/// Go from `main` to the lock of `side` in this way with every threat, one at a time.
fn nothing_is_lost(threats: &[Threat], hook: bool, go: fn(&Folder) -> Answer) {
    for (what, name, spoil) in threats {
        let w = World::new();
        let p = two_branches(&w);
        let wanted = p.git(&["show", "side:dvn.lock"]).out;
        spoil(&p);
        let before = p.data();
        let went = go(&p);
        // Git did its part, and all of the data is as it was, not only the file at risk.
        assert_eq!(p.read("dvn.lock"), wanted, "{what}: {}", went.all);
        assert_eq!(p.data(), before, "{what}: {}", went.all);
        assert!(
            !hook || went.err.matches("dvn:").count() == 1,
            "{what}, and it is not said once: {}",
            went.all
        );
        let answer = p.run(&["--json", "checkout", "--lock"]).failed();
        let error = error_of(&answer);
        let name = format!("data/{name}.csv");
        assert!(
            error["error"] == "pending-changes" || error["error"] == "destination-exists",
            "{what}: {error}"
        );
        assert_eq!(
            (&error["exit"], &error["path"]),
            (&3.into(), &name.as_str().into())
        );
        assert_eq!(p.data(), before, "{what}: {}", answer.all);
        assert_eq!(p.states()[&name], "changed", "{what}");
    }
}
fn switch(p: &Folder) -> Answer {
    p.git(&["switch", "-q", "side"])
}
fn merge(p: &Folder) -> Answer {
    p.write("main.py", "print(2)\n");
    p.git(&["add", "main.py"]);
    p.git(&["commit", "-q", "-m", "code"]);
    p.git(&["merge", "-q", "--no-edit", "side"])
}
fn reset(p: &Folder) -> Answer {
    p.git(&["reset", "-q", "--hard", "side"])
}
fn pull(p: &Folder) -> Answer {
    p.git(&["init", "-q", "--bare", "../shared.git"]);
    p.git(&["push", "-q", "../shared.git", "side"]);
    p.git(&["pull", "-q", "--ff-only", "../shared.git", "side"])
}
// In parts, so that they run side by side.
#[test]
fn switching_loses_nothing() {
    nothing_is_lost(&THREATS[..5], true, switch)
}
#[test]
fn switching_loses_nothing_that_is_new_or_half_stored() {
    nothing_is_lost(&THREATS[5..], true, switch)
}
#[test]
fn merging_loses_nothing() {
    nothing_is_lost(&THREATS[..5], true, merge)
}
#[test]
fn merging_loses_nothing_that_is_new_or_half_stored() {
    nothing_is_lost(&THREATS[5..], true, merge)
}
#[test]
fn a_checkout_of_the_lock_loses_nothing() {
    nothing_is_lost(&THREATS[..5], false, reset)
}
#[test]
fn a_checkout_of_the_lock_loses_nothing_that_is_new_or_half_stored() {
    nothing_is_lost(&THREATS[5..], false, reset)
}
#[test]
fn pulling_loses_nothing() {
    nothing_is_lost(&THREATS[..5], true, pull)
}
#[test]
fn pulling_loses_nothing_that_is_new_or_half_stored() {
    nothing_is_lost(&THREATS[5..], true, pull)
}

#[test]
fn data_that_is_safe_elsewhere_is_replaced() {
    // The same rule from the other side: it does not refuse where nothing is at risk.
    let w = World::new();
    let p = two_branches(&w);
    // An older version, a file that is there already, and one that a commit holds.
    p.write("data/a.csv", A3);
    p.ok(&["commit", "-m", "one more", "--", "data/a.csv"]);
    p.git(&["checkout", "-q", "HEAD", "--", "dvn.lock"]);
    p.write("data/c.csv", C);
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.data(), side_data());
    p.settled();
    // With --force, and only with it, an edit goes.
    p.write("data/a.csv", PRECIOUS);
    p.write("data/b.csv", PRECIOUS);
    p.refused(&["checkout", "--lock"], "pending-changes");
    p.refused(
        &["checkout", "--lock", "--", "data/a.csv"],
        "pending-changes",
    );
    p.ok(&["checkout", "--lock", "--force", "--", "data/a.csv"]);
    assert_eq!(p.read("data/a.csv"), A2);
    assert_eq!(p.read("data/b.csv"), PRECIOUS);
    // Kept with a commit, it can be left and found again.
    p.save("precious");
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.data(), main_data());
    p.git(&["switch", "-q", "side"]);
    assert_eq!(p.read("data/b.csv"), PRECIOUS);
    p.remove("data/b.csv");
    p.ok(&["checkout", "--lock", "--force"]);
    assert_eq!(p.read("data/b.csv"), PRECIOUS);
    p.settled();
}

// Clones, and data that is not here.

#[test]
fn a_pull_from_another_clone_names_data_that_is_not_held() {
    let w = World::new();
    let p = project(&w);
    let c = colleague(&w);
    p.write("data/a.csv", A2);
    p.write("data/b.csv", B2);
    p.save("new data");
    let before = c.data();
    let pulled = c.git(&["pull", "-q", "--ff-only"]);
    assert_eq!(c.data(), before, "nothing is done by half: {}", pulled.all);
    assert!(
        pulled.err.contains("dvn"),
        "one line says so: {}",
        pulled.all
    );
    assert_eq!(c.states()["data/a.csv"], "other");
    assert!(!c.held("data/a.csv") && c.held("data/b.csv"));
    for args in [
        &["checkout", "--lock"][..],
        &["checkout", "--lock", "--force"],
        &["checkout", "--lock", "--", "data/a.csv"],
        &["diff"],
        &["checkout", "git:HEAD"],
        &["checkout", "git:HEAD", "--output", "-", "--", "data/a.csv"],
        &["show", "git:HEAD:data/a.csv"],
        &["commit", "-m", "x"],
    ] {
        let error = c.refused(args, "not-held");
        let text = error.to_string();
        assert!(text.contains("data/a.csv"), "{args:?}: {text}");
        assert_eq!(c.data(), before, "{args:?}");
    }
    // Git shows what it can, and does not fail.
    let shown = c.git(&["diff", "HEAD~1"]);
    let line = shown.out.lines().find(|line| line.contains("data/a.csv"));
    assert!(
        line.is_some() && shown.out.contains("not held here"),
        "{}",
        shown.all
    );
    assert!(
        shown.out.contains("3000"),
        "the rows of b are there: {}",
        shown.all
    );
    // What is held can be had by name.
    c.ok(&["checkout", "--lock", "--", "data/b.csv"]);
    assert_eq!(c.data(), files(&[("a.csv", A1), ("b.csv", B2)]));
    // The file arrives in another way, and is the right one.
    c.write("data/a.csv", A2);
    assert_eq!(c.states()["data/a.csv"], "same");
    c.ok(&["commit", "-m", "from a colleague"]);
    assert!(c.held("data/a.csv"));
    c.settled();
    // Once more, now with an edit that nobody has.
    p.write("data/a.csv", A3);
    p.save("newer data");
    c.write("data/a.csv", PRECIOUS);
    c.git(&["pull", "-q", "--ff-only"]);
    assert_eq!(c.read("data/a.csv"), PRECIOUS);
    assert_eq!(c.states()["data/a.csv"], "changed");
    c.run(&["checkout", "--lock"]).failed();
    c.run(&["checkout", "--lock", "--force"]).failed();
    assert_eq!(c.read("data/a.csv"), PRECIOUS);
    // The colleague's version is replaced only by naming the file.
    c.refused(&["commit", "-m", "mine"], "not-held");
    c.ok(&["commit", "-m", "mine", "--", "data/a.csv"]);
    assert_eq!(c.states()["data/a.csv"], "same");
}

#[test]
fn checking_a_lock_reads_the_file_even_if_its_size_and_time_match() {
    let w = World::new();
    let p = project(&w);
    let path = p.dir.join("data/a.csv");
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    assert_eq!(A1.len(), PRECIOUS.len());
    p.write("data/a.csv", PRECIOUS);
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    let exact = p.json(&["status", "--lock", "--exact"]);
    assert_eq!(exact[0]["state"], "changed");
    assert_eq!(p.json(&["status", "--lock"]), exact);
    assert_eq!(p.run(&["status", "--lock", "--exit-code"]).code, Some(1));
    p.refused(&["checkout", "--lock"], "pending-changes");
    p.refused(
        &["checkout", "--lock", "--", "data/a.csv"],
        "pending-changes",
    );
    let on = p.ok(&["git", "on"]);
    assert!(on.out.contains("dvn status --lock"), "{}", on.all);
    assert_eq!(p.read("data/a.csv"), PRECIOUS);
}

#[test]
fn a_clone_is_checked_without_a_repository() {
    let w = World::new();
    let p = project(&w);
    p.write("data/c.csv", C);
    p.ok(&["add", "data/c.csv"]);
    p.save("three files");
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    let missing = |state: &String| state == "missing";
    assert!(c.states().values().all(missing));
    c.write("data/a.csv", A1);
    // As long as the right one, and another.
    c.write("data/b.csv", &B1.replace("10", "11"));
    let states = c.states();
    let states: Vec<_> = states.iter().map(|(p, s)| (&p[..], &s[..])).collect();
    let expected = [
        ("data/a.csv", "same"),
        ("data/b.csv", "different"),
        ("data/c.csv", "missing"),
    ];
    assert_eq!(states, expected);
    assert_eq!(c.run(&["status", "--lock"]).code, Some(0));
    assert_eq!(c.run(&["status", "--lock", "--exit-code"]).code, Some(1));
    c.write("data/b.csv", B1);
    c.write("data/c.csv", C);
    assert_eq!(c.run(&["status", "--lock", "--exit-code"]).code, Some(0));
    assert!(!c.exists(".dvn"), "nothing is made");
    // Everything else still needs a repository.
    c.refused(&["status"], "not-a-repository");
    w.folder("empty folder").run(&["status", "--lock"]).failed();
}

#[test]
fn another_worktree_leaves_the_data_of_the_first_alone() {
    let w = World::new();
    let p = two_branches(&w);
    p.write("data/a.csv", PRECIOUS);
    let mut before = main_data();
    before.insert("a.csv".into(), PRECIOUS.into());
    // One beside the first, and one within it.
    p.git(&["worktree", "add", "-q", "../second tree", "side"]);
    p.git(&["worktree", "add", "-q", "--detach", "inner", "side"]);
    assert_eq!(p.data(), before);
    p.write("data/a.csv", A1);
    p.within("inner")
        .git(&["checkout", "-q", "--detach", "main"]);
    p.within("inner")
        .git(&["checkout", "-q", "--detach", "side"]);
    assert_eq!(p.data(), main_data());
    let s = w.folder("second tree");
    assert!(s.states().values().all(|state| state == "missing"));
    s.git(&["switch", "-q", "-c", "third"]);
    assert_eq!(p.data(), main_data());
    // It can have a repository of its own.
    s.ok(&["init"]);
    for (name, text) in side_data() {
        s.write(&format!("data/{name}"), &text);
        s.ok(&["add", &format!("data/{name}")]);
    }
    s.ok(&["commit", "-m", "here as well"]);
    s.settled();
    s.write("data/a.csv", A3);
    s.save("third");
    s.git(&["switch", "-q", "side"]);
    assert_eq!(s.data(), side_data());
    assert_eq!(p.data(), main_data());
    assert!(p.states().values().all(|state| state == "same"));
}

// Revisions of Git.

#[test]
fn a_revision_of_git_stands_wherever_one_of_dvn_does() {
    let w = World::new();
    let p = two_branches(&w);
    p.git(&["tag", "-a", "v1-submitted", "-m", "submitted", "main"]);
    p.git(&["branch", "with/slash", "side"]);
    let id = p.git(&["rev-parse", "side"]).out;
    let id = id.trim();
    let changes = |args: &[&str]| -> Vec<(String, String)> {
        let lines = p.json(&[&["diff"], args].concat());
        let files = lines.iter().filter(|line| line["type"] == "file");
        let text = |line: &Value, field: &str| line[field].as_str().unwrap().to_string();
        files
            .map(|l| (text(l, "path"), text(l, "change")))
            .collect()
    };
    let all = [
        ("a", "modified"),
        ("b", "modified"),
        ("c", "added"),
        ("d", "removed"),
    ]
    .map(|(name, change)| (format!("data/{name}.csv"), change.to_string()));
    let there = [
        "git:side".to_string(),
        "git:with/slash".into(),
        format!("git:{id}"),
        format!("git:{}", &id[..10]),
    ];
    for side in &there {
        assert_eq!(changes(&["git:v1-submitted", side]), all, "{side}");
    }
    assert_eq!(changes(&["git:main", "git:side~1"]), []);
    // With a revision of dvn, and with the files on the disk.
    assert_eq!(changes(&["git:main", "HEAD"]), []);
    assert_eq!(changes(&["HEAD", "side"]), all);
    assert_eq!(changes(&["git:main"]), []);
    assert_eq!(changes(&["git:side"]).len(), 4);
    assert_eq!(
        changes(&["git:main", "git:side", "--", "data/a.csv"]),
        all[..1]
    );
    let one = changes(&["git:main:data/a.csv", "git:side:data/a.csv"]);
    assert_eq!(one.len(), 1);
    assert_eq!(
        changes(&["git:side:data/a.csv", "HEAD:data/a.csv"]).len(),
        1
    );
    let shown = p.ok(&["show", "git:side:data/a.csv"]).out;
    assert!(shown.contains("9.25"), "{shown}");
    let out = ["checkout", "git:side", "--output", "-", "--", "data/a.csv"];
    assert_eq!(p.ok(&out).out, A2);
    let missing = p.run(&["show", "git:side:data/d.csv"]).failed();
    assert!(missing.err.contains("data/d.csv"), "{}", missing.all);
    // Git does not learn of it, and the variables of a hook do not lead it astray.
    let other = w.folder("other");
    other.git(&["init", "-q", "-b", "main"]);
    let mut lost = p.clone();
    for (name, value) in [
        ("GIT_DIR", ".git"),
        ("GIT_WORK_TREE", "."),
        ("GIT_INDEX_FILE", "nothing"),
        ("GIT_PREFIX", "data/"),
    ] {
        lost = lost.with(name, other.dir.join(value))
    }
    assert_eq!(lost.ok(&out).out, A2);
    let lock = p.read("dvn.lock");
    p.ok(&["checkout", "git:side"]);
    assert_eq!(p.data(), side_data());
    assert_eq!(
        p.read("dvn.lock"),
        lock,
        "assumed: only commit writes the lock"
    );
    // The lock is still that of main, so the files of side count as changes.
    p.refused(&["checkout", "git:v1-submitted"], "pending-changes");
    assert_eq!(p.data(), side_data());
    p.ok(&["checkout", "--force", "git:v1-submitted"]);
    assert_eq!(p.data(), main_data());
    p.settled();
}

#[test]
fn a_checkout_of_a_git_revision_loses_nothing() {
    let w = World::new();
    let p = two_branches(&w);
    p.write("data/a.csv", PRECIOUS);
    let before = p.data();
    p.refused(&["checkout", "git:side"], "pending-changes");
    assert_eq!(p.data(), before);
    p.write("data/a.csv", A1);
    p.write("data/c.csv", PRECIOUS);
    p.refused(&["checkout", "git:side"], "destination-exists");
    assert_eq!(p.read("data/c.csv"), PRECIOUS);
}

#[test]
fn bad_revisions_of_git_are_refused() {
    let w = World::new();
    let p = project(&w);
    assert_eq!(
        p.refused(&["diff", "git:nope"], "unknown-revision")["exit"],
        2
    );
    p.refused(&["checkout", "git:nope"], "unknown-revision");
    p.refused(&["show", "git:nope:data/a.csv"], "unknown-revision");
    p.refused(&["show", "git:HEAD~9:data/a.csv"], "unknown-revision");
    // A commit without a lock. This is the empty tree, which every repository knows.
    let empty = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    p.git(&["hash-object", "-w", "-t", "tree", "--stdin"]);
    let id = p.git(&["commit-tree", empty, "-m", "empty"]).out;
    p.run(&["diff", &format!("git:{}", id.trim())]).failed();
    for bad in [
        "git:",
        "git:-p",
        "git:--output=stolen",
        "git:--ext-diff",
        "git: --output=stolen",
    ] {
        p.run(&["diff", bad]).failed();
        p.run(&["checkout", bad]).failed();
        p.run(&["show", &format!("{bad}:data/a.csv")]).failed();
    }
    let stolen = fs::read_dir(&p.dir).unwrap();
    let stolen = stolen.map(|e| e.unwrap().file_name().into_string().unwrap());
    assert!(!stolen.into_iter().any(|name| name.contains("stolen")));
    let alone = p.without_git();
    alone.refused(&["diff", "git:main"], "git-not-found");
    alone.ok(&["status"]);
    p.settled();
}

// Git's own diff.

/// Colours add nothing but their codes, and Git decides about them in its own output.
#[test]
fn colours_change_no_word() {
    let bare = |text: &str| {
        let mut parts = text.split("\x1b[");
        let first = parts.next().unwrap().to_string();
        parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
    };
    let w = World::new();
    let p = two_branches(&w);
    let painted = p.with("CLICOLOR_FORCE", "1");
    let same = |args: &[&str]| {
        let (plain, painted) = (p.run(args), painted.run(args));
        assert!(!plain.all.contains('\x1b'), "{}", plain.all);
        assert!(painted.all.contains('\x1b'), "{}", painted.all);
        assert_eq!(bare(&painted.out), plain.out);
        assert_eq!(bare(&painted.err), plain.err);
        assert_eq!(painted.code, plain.code);
    };
    same(&["git", "on"]);
    same(&["tag"]);
    p.ok(&["tag", "sent"]);
    same(&["tag"]);
    same(&["tag", "sent", "HEAD~1"]);
    same(&["status", "--lock"]);
    p.write("data/a.csv", PRECIOUS);
    p.remove("data/b.csv");
    same(&["status", "--lock"]);
    same(&["status", "--lock", "--limit", "1"]);
    same(&["checkout", "--lock"]);
    same(&["add", "data"]);
    p.write("old.lock", &p.git(&["show", "main:dvn.lock"]).out);
    p.write("new.lock", &p.git(&["show", "side:dvn.lock"]).out);
    same(&["diff", "--lock", "old.lock", "new.lock"]);
    same(&["diff", "--lock", "old.lock", "old.lock"]);
    // A clone without a repository of dvn.
    let clone = w.folder("clone");
    for name in ["old.lock", "new.lock"] {
        clone.write(name, &p.read(name))
    }
    let args = ["diff", "--lock", "old.lock", "new.lock"];
    let plain = clone.ok(&args).out;
    let coloured = clone.with("CLICOLOR_FORCE", "1").ok(&args).out;
    assert!(coloured.contains("\x1b[32m") && plain.contains("not held here"));
    assert_eq!(bare(&coloured), plain);
    // Git says whether a diff is coloured.
    let shown = ["diff", "main", "side", "--", "dvn.lock"];
    assert!(!painted.git(&shown).out.contains('\x1b'));
    let always = [&["-c", "color.diff=always"], &shown[..]].concat();
    assert_eq!(bare(&p.git(&always).out), p.git(&shown).out);
    assert!(p.git(&always).out.contains('\x1b'));
    assert_eq!(p.with("NO_COLOR", "1").git(&always).out, p.git(&shown).out);
    assert!(painted.ok(&["git", "off"]).out.starts_with("\x1b[1moff:"));
    same(&["git", "off"]);
    let on = painted.ok(&["git", "on"]).out;
    assert!(on.starts_with("\x1b[1m\x1b[32mon:\x1b[0m "), "{on}");
    assert!(on.contains("\x1b[32mwritten\x1b[0m  "), "{on}");
}
#[test]
fn git_diff_shows_rows() {
    let w = World::new();
    let p = two_branches(&w);
    let answer = p.git(&["diff", "main", "side", "--", "dvn.lock"]);
    let line = |name: &str| {
        let mut lines = answer.out.lines();
        let found = lines.find(|line| line.contains(&format!("data/{name}.csv")));
        found.unwrap_or_else(|| panic!("{name}: {}", answer.all))
    };
    assert!(line("a").contains("modified"));
    assert!(line("c").contains("added"));
    assert!(line("d").contains("removed"));
    assert!(answer.out.contains("4.0->9.25"), "{}", answer.all);
    let id = &p.lock()["data/a.csv"];
    assert!(!answer.out.contains(id), "no IDs: {}", answer.all);
    // As it is, without dvn.
    let plain = p.git(&["diff", "--no-ext-diff", "main", "side", "--", "dvn.lock"]);
    assert!(plain.out.contains(id), "{}", plain.all);
    // Every commit, from the first, which has nothing before it.
    let log = p.git(&[
        "log",
        "-p",
        "--ext-diff",
        "--format=@@@ %s",
        "side",
        "--",
        "dvn.lock",
    ]);
    let commits: Vec<_> = log.out.split("@@@ ").skip(1).collect();
    assert_eq!(commits.len(), 3, "{}", log.all);
    assert!(commits[0].contains("4.0->9.25"), "{}", log.all);
    assert!(commits[2].contains("data/a.csv"), "{}", log.all);
    p.git(&["show", "--ext-diff", "side"]);
    // What is on the disk, what is staged, and a lock that is gone.
    p.write("data/b.csv", B2);
    p.ok(&["commit", "-m", "b"]);
    p.git(&["restore", "--staged", "dvn.lock"]);
    let shown = p.git(&["diff"]).out;
    assert!(
        shown.contains("3000") && !shown.contains("data/a.csv"),
        "{shown}"
    );
    p.git(&["add", "dvn.lock"]);
    assert_eq!(p.git(&["diff"]).out, "");
    assert!(p.git(&["diff", "--cached"]).out.contains("3000"));
    p.git(&["rm", "-q", "-f", "--cached", "dvn.lock"]);
    let shown = p.git(&["diff", "--cached"]).out;
    assert!(shown.contains("data/a.csv"), "{shown}");
}

#[test]
fn git_diff_goes_on_after_data_that_is_not_held() {
    let w = World::new();
    let p = two_branches(&w);
    w.folder(".").git(&["clone", "-q", "paper", "clone"]);
    let c = w.folder("clone");
    c.ok(&["init"]);
    c.ok(&["git", "on"]);
    // This clone has no data at all.
    for args in [
        &["diff", "HEAD", "origin/side", "--", "dvn.lock"][..],
        &["log", "-p", "--ext-diff", "origin/side", "--", "dvn.lock"],
    ] {
        let shown = c.git(args);
        for name in ["data/a.csv", "data/c.csv", "data/d.csv", "not held here"] {
            assert!(shown.out.contains(name), "{name}: {}", shown.all)
        }
    }
    assert_eq!(
        c.read("dvn.lock"),
        p.read("dvn.lock"),
        "on keeps a lock that is there"
    );
}

#[test]
fn the_diff_driver_takes_what_git_gives() {
    let w = World::new();
    let p = two_branches(&w);
    // Git calls it with a single name if a merge left a conflict there.
    p.ok(&["git", "diff-driver", "dvn.lock"]);
    // With 9 words if the lock moved to another folder.
    p.write(
        ".gitattributes",
        "dvn.lock text eol=lf diff=dvn\nmoved/dvn.lock diff=dvn\n",
    );
    p.git(&["add", ".gitattributes"]);
    fs::create_dir(p.dir.join("moved")).unwrap();
    p.git(&["mv", "dvn.lock", "moved/dvn.lock"]);
    p.git(&["diff", "--cached", "-M"]);
}

#[test]
fn two_locks_are_compared() {
    let w = World::new();
    let p = two_branches(&w);
    p.write("old.lock", &p.git(&["show", "main:dvn.lock"]).out);
    p.write("new.lock", &p.git(&["show", "side:dvn.lock"]).out);
    let shown = p.ok(&["diff", "--lock", "old.lock", "new.lock"]).out;
    assert!(shown.contains("4.0->9.25"), "{shown}");
    let count = |old: &str, new: &str| {
        let lines = p.json(&["diff", "--lock", old, new]);
        lines.iter().filter(|line| line["type"] == "file").count()
    };
    assert_eq!(count("old.lock", "new.lock"), 4);
    assert_eq!(count("old.lock", "old.lock"), 0);
    let mut none = vec!["/dev/null"];
    if cfg!(windows) {
        none.push("nul")
    }
    for none in none {
        assert_eq!(count(none, "new.lock"), 4);
        assert_eq!(count("old.lock", none), 4);
    }
    p.write("bad.lock", "version = 7\n");
    p.refused(&["diff", "--lock", "old.lock", "bad.lock"], "bad-lock");
    p.run(&["diff", "--lock", "old.lock", "no such file"])
        .failed();
}

// Hooks.

#[test]
fn before_a_commit_one_line_says_what_is_wrong() {
    let w = World::new();
    let p = project(&w);
    let commit = |args: &[&str]| {
        let base = ["commit", "-q", "--allow-empty", "-m", "x"];
        p.git(&[&base[..], args].concat())
    };
    let quiet = |args: &[&str]| {
        let answer = commit(args);
        assert_eq!(answer.err, "", "nothing is wrong: {}", answer.all)
    };
    let warns = |args: &[&str]| {
        let answer = commit(args);
        assert!(answer.err.contains("dvn"), "{}", answer.all);
        assert_eq!(answer.err.lines().count(), 1, "{}", answer.all)
    };
    quiet(&[]);
    p.write("data/a.csv", A2);
    warns(&[]);
    // The data is committed, and the lock was taken out of the index of Git again.
    p.ok(&["commit", "-m", "second"]);
    p.git(&["restore", "--staged", "dvn.lock"]);
    warns(&[]);
    // Git takes it now, with an index of its own for this commit.
    quiet(&["-a"]);
    p.write("data/a.csv", A3);
    // A commit of dvn puts it there.
    p.ok(&["commit", "-m", "third"]);
    quiet(&[]);
    assert_eq!(p.git(&["log", "--format=%s"]).out.lines().count(), 6);
    p.settled();
}

#[test]
fn a_busy_repository_does_not_hold_git_up() {
    let w = World::new();
    let p = two_branches(&w);
    let (ready, started) = mpsc::channel();
    let (stop, stopped) = mpsc::channel::<()>();
    let dir = p.dir.clone();
    // It lets go in the end, so that a hook that waits for it fails this test and ends.
    let user = thread::spawn(move || {
        let repo = dvn_core::Repo::open(&dir, true).unwrap();
        ready.send(()).unwrap();
        let _ = stopped.recv_timeout(Duration::from_secs(40));
        drop(repo)
    });
    started.recv().unwrap();
    let start = Instant::now();
    let switched = p.git(&["switch", "-q", "side"]);
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    let committed = p.git(&commit);
    let took = start.elapsed();
    assert_eq!(p.data(), main_data());
    let _ = stop.send(());
    user.join().unwrap();
    assert!(
        took < Duration::from_secs(20),
        "{took:?}\n{}\n{}",
        switched.all,
        committed.all
    );
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.data(), side_data());
}

#[test]
fn git_works_without_dvn() {
    let w = World::new();
    let p = two_branches(&w);
    let alone = p.without_dvn();
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    for args in [
        &["switch", "-q", "side"][..],
        &commit,
        &["switch", "-q", "main"],
        &["merge", "-q", "--no-edit", "side"],
    ] {
        assert_eq!(alone.git(args).err, "", "{args:?}")
    }
    assert_eq!(p.data(), main_data());
}

#[test]
fn a_hook_never_makes_git_fail() {
    let w = World::new();
    let p = two_branches(&w);
    p.git(&["switch", "-q", "-c", "broken"]);
    p.write("dvn.lock", "not a lock\n");
    p.git(&["commit", "-q", "-a", "-m", "broken"]);
    p.git(&["switch", "-q", "main"]);
    assert_eq!(p.data(), main_data());
    p.git(&["merge", "-q", "broken"]);
    assert_eq!(p.data(), main_data());
    p.git(&["reset", "-q", "--hard", "HEAD~1"]);
    // Called by hand, with too little, too much and nonsense.
    let folder = p.dir.to_str().unwrap();
    for args in [
        &["git", "hook", "post-checkout", folder][..],
        &["git", "hook", "post-checkout", folder, "x", "y", "z", "1"],
        &["git", "hook", "post-merge", folder],
        &["git", "hook", "pre-commit", "no such folder"],
    ] {
        p.ok(args);
    }
    // The repository is damaged, and then gone.
    let head = p.read(".dvn/HEAD");
    p.write(".dvn/HEAD", "garbage");
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    p.git(&["switch", "-q", "side"]);
    p.git(&commit);
    p.write(".dvn/HEAD", &head);
    assert_eq!(p.data(), main_data());
    fs::remove_dir_all(p.dir.join(".dvn")).unwrap();
    p.git(&["switch", "-q", "main"]);
    p.git(&commit);
    p.git(&["merge", "-q", "--no-edit", "side"]);
    assert_eq!(p.data(), main_data());
}

// Names.

#[test]
fn names_of_every_kind_work() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.ok(&["init"]);
    let names = [
        "#hash.csv",
        "!bang.csv",
        "[ab].csv",
        "-dash.csv",
        "two  words.csv",
        "it's & 50% $x.csv",
        "\u{e9}t\u{e9}.csv",
        "\u{6570}\u{636e}.csv",
        "sub folder/#deep.csv",
    ];
    for name in names {
        p.write(name, A1)
    }
    p.ok(&[&["add", "--"], &names[..]].concat());
    p.ok(&["commit", "-m", "first"]);
    p.ok(&["git", "on"]);
    for name in names {
        assert!(p.ignored(name), "{name}\n{}", p.read(".gitignore"))
    }
    for other in [
        "a.csv",
        "b.csv",
        "hash.csv",
        "sub folder/#hash.csv",
        "x/[ab].csv",
    ] {
        assert!(!p.ignored(other), "{other}\n{}", p.read(".gitignore"))
    }
    p.record("first");
    let tracked = p.git(&["ls-files"]).out;
    assert_eq!(tracked, ".gitattributes\n.gitignore\ndvn.lock\n");
    let mut sorted = names.map(String::from);
    sorted.sort();
    assert_eq!(p.lock().into_keys().collect::<Vec<_>>(), sorted);
    p.settled();
    p.git(&["switch", "-q", "-c", "side"]);
    for name in names {
        p.write(name, A2)
    }
    p.save("second");
    p.git(&["switch", "-q", "main"]);
    for name in names {
        assert_eq!(p.read(name), A1, "{name}")
    }
    p.settled();
    let shown = p.git(&["diff", "main", "side"]).out;
    for name in names {
        assert!(shown.contains(name), "{name}\n{shown}");
        let out = ["checkout", "git:side", "--output", "-", "--", name];
        assert_eq!(p.ok(&out).out, A2, "{name}");
    }
    p.ok(&["git", "on"]);
    assert_eq!(p.git(&["status", "--porcelain"]).out, "");
}

// Tags of dvn.

/// Three versions of one file, without Git.
fn three_versions(w: &World) -> Folder {
    let p = w.folder("plain");
    p.ok(&["init"]);
    for (n, text) in [A1, A2, A3].into_iter().enumerate() {
        p.write("a.csv", text);
        p.ok(&["add", "a.csv"]);
        p.ok(&["commit", "-m", &format!("version {}", n + 1)]);
    }
    p
}
fn tags(p: &Folder) -> Vec<Value> {
    let mut lines = p.json(&["tag"]);
    lines.pop();
    lines
}
#[test]
fn a_tag_names_a_commit() {
    let w = World::new();
    let p = three_versions(&w);
    assert_eq!(tags(&p).len(), 0);
    p.ok(&["tag", "submitted", "HEAD~1"]);
    p.ok(&["tag", "v1.0_final-2"]);
    let log = p.json(&["log"]);
    let found = tags(&p);
    assert_eq!(found.len(), 2);
    let tag = found.iter().find(|tag| tag["name"] == "submitted").unwrap();
    for (field, of) in [("commit", "id"), ("time", "time"), ("message", "message")] {
        assert_eq!(tag[field], log[1][of], "assumed: a field {field:?}: {tag}")
    }
    let text = p.ok(&["tag"]).out;
    assert!(
        text.contains("submitted") && text.contains("version 2"),
        "{text}"
    );
    // The log has them beside the commit, and says nothing where there are none.
    assert_eq!(log[0]["tags"], serde_json::json!(["v1.0_final-2"]));
    assert_eq!(log[1]["tags"], serde_json::json!(["submitted"]));
    assert!(log[2].get("tags").is_none());
    let text = p.ok(&["log"]).out;
    let line = text
        .lines()
        .find(|line| line.contains("submitted"))
        .unwrap();
    assert!(
        line.starts_with("commit "),
        "assumed: in the line of the commit: {text}"
    );
    // A tag works wherever a revision does.
    let of = |rev: &str| p.ok(&["checkout", rev, "--output", "-", "--", "a.csv"]).out;
    assert_eq!((of("submitted"), of("submitted~1")), (A2.into(), A1.into()));
    let shown = p.ok(&["show", "submitted:a.csv"]).out;
    assert!(shown.contains("9.25"), "{shown}");
    p.ok(&["show", "submitted~1:a.csv"]);
    let different = |args: &[&str]| p.json(args).pop().unwrap()["different"] == true;
    assert!(different(&["diff", "submitted", "v1.0_final-2"]));
    assert!(!different(&["diff", "submitted", "HEAD~1"]));
    p.ok(&["tag", "first", "submitted~1"]);
    assert_eq!(of("first"), A1);
    p.refused(&["checkout", "submitted~2"], "unknown-revision");
    p.ok(&["checkout", "submitted", "--", "."]);
    assert_eq!(p.read("a.csv"), A2);
    // It stays at its commit, and nothing else minds it.
    p.write("a.csv", B1);
    p.ok(&["commit", "-a", "-m", "version 4"]);
    p.ok(&["verify"]);
    p.ok(&["gc"]);
    assert_eq!(of("submitted"), A2);
    p.refused(&["tag", "submitted"], "tag-exists");
    p.refused(&["tag", "submitted", "HEAD~3"], "tag-exists");
    assert_eq!(of("submitted"), A2);
    p.ok(&["tag", "--delete", "submitted"]);
    p.refused(&["checkout", "submitted"], "unknown-revision");
    p.run(&["tag", "--delete", "submitted"]).failed();
    p.ok(&["tag", "submitted", "HEAD"]);
    assert_eq!(of("submitted"), B1);
}

/// Where Git changed the lock and the files did not follow, a commit of everything would
/// silently take back the work of a colleague or of another branch.
#[test]
fn a_commit_does_not_take_back_what_git_brought() {
    let w = World::new();
    let p = project(&w);
    let c = colleague(&w);
    // A new version from elsewhere, and a change of one's own.
    p.write("data/a.csv", A2);
    p.save("a");
    c.git(&["pull", "-q"]);
    c.write("data/b.csv", B2);
    let lock = c.read("dvn.lock");
    let e = c.refused(&["commit", "-m", "b"], "not-held");
    assert_eq!(e["path"], "data/a.csv");
    assert_eq!(c.read("dvn.lock"), lock);
    // With the file it works, and also by naming what is meant.
    c.write("data/a.csv", A2);
    c.ok(&["commit", "-m", "both"]);
    assert_eq!(c.data(), files(&[("a.csv", A2), ("b.csv", B2)]));
}
#[test]
fn a_commit_after_a_reset_does_not_mix_branches() {
    let w = World::new();
    let p = two_branches(&w);
    // Without the hook for it, the data is still that of main.
    p.by_hand();
    p.git(&["reset", "-q", "--hard", "side"]);
    let lock = p.read("dvn.lock");
    p.write("data/f.csv", PRECIOUS);
    p.refused(&["commit", "-m", "f"], "behind-lock");
    assert_eq!(p.read("dvn.lock"), lock);
    p.ok(&["commit", "-m", "f", "--", "data/f.csv"]);
    p.ok(&["checkout", "--lock"]);
    let mut wanted = side_data();
    wanted.insert("f.csv".into(), PRECIOUS.into());
    assert_eq!(p.data(), wanted);
    // Now they follow, and going back to an older version is an ordinary change.
    p.ok(&["checkout", "git:main", "--", "data/a.csv"]);
    p.ok(&["commit", "-m", "the old a"]);
    p.ok(&["rm", "--cached", "--", "data/b.csv"]);
    p.ok(&["commit", "-m", "without b"]);
    assert!(!p.lock().contains_key("data/b.csv"));
}
#[test]
fn data_stays_out_of_git_on_every_branch() {
    let w = World::new();
    let p = project(&w);
    p.git(&["branch", "old"]);
    p.write("data/new.csv", PRECIOUS);
    p.ok(&["add", "data/new.csv"]);
    p.git(&["commit", "-q", "-a", "-m", "ignore"]);
    // The file stays, and the list of this branch does not name it.
    p.git(&["switch", "-q", "old"]);
    assert_eq!(p.read("data/new.csv"), PRECIOUS);
    p.git(&["add", "-A"]);
    assert_eq!(p.git(&["ls-files", "data"]).out, "");
    // Somebody insists.
    p.git(&["add", "-f", "data/new.csv"]);
    let said = p.git(&["commit", "-q", "-m", "data"]).err;
    let step = "git rm --cached -- data/new.csv";
    assert!(said.contains(step), "{said}");
    p.git(&["rm", "-q", "--cached", "--", "data/new.csv"]);
    p.ok(&["rm", "--cached", "--", "data/new.csv"]);
    let left = p.git(&["status", "--porcelain", "-uall"]).out;
    assert!(left.contains("data/new.csv"), "it is free again: {left}");
}
/// For text, two files that were added at the same place are a conflict.
#[test]
fn a_merge_goes_file_by_file() {
    let w = World::new();
    let p = project(&w);
    p.git(&["switch", "-q", "-c", "side"]);
    for name in ["data/x.csv", "data/z.csv"] {
        p.write(name, C);
        p.ok(&["add", name]);
    }
    p.save("x and z");
    p.git(&["switch", "-q", "main"]);
    p.write("data/y.csv", D);
    p.ok(&["add", "data/y.csv"]);
    p.save("y");
    p.git(&["merge", "-q", "--no-edit", "side"]);
    let all = ["a", "b", "x", "y", "z"].map(|name| format!("data/{name}.csv"));
    assert!(p.lock().keys().eq(all.iter()));
    p.settled();
    // The same file in two versions: somebody has to choose.
    p.git(&["switch", "-q", "side"]);
    p.write("data/a.csv", A2);
    p.save("a on side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/a.csv", A3);
    p.save("a on main");
    assert_ne!(p.run_git(&["merge", "side"]).code, Some(0));
    p.refused(&["status"], "bad-lock");
    let text = p.read("dvn.lock");
    assert_eq!(text.matches("<<<<<<<").count(), 1, "{text}");
    p.git(&["checkout", "--theirs", "--", "dvn.lock"]);
    p.ok(&["checkout", "--lock"]);
    assert_eq!(p.read("data/a.csv"), A2);
}
/// A file that came with the lock and was copied here is not one that somebody took out.
#[test]
fn a_file_that_a_colleague_added_stays_in_the_lock() {
    let w = World::new();
    let p = project(&w);
    let c = colleague(&w);
    c.git(&["branch", "old"]);
    p.write("data/z.csv", C);
    p.ok(&["add", "data/z.csv"]);
    p.save("z");
    c.git(&["pull", "-q", "--ff-only"]);
    let lock = c.read("dvn.lock");
    // It is not here yet, and one's own work can go on.
    c.write("data/b.csv", PRECIOUS);
    c.refused(&["commit", "-m", "b"], "not-held");
    let said = c.ok(&["status", "--lock"]).out;
    let step = "dvn commit -m \"...\" -- data/b.csv";
    assert!(said.contains(step), "{said}");
    c.ok(&["commit", "-m", "b", "--", "data/b.csv"]);
    assert_eq!(c.lock()["data/z.csv"], p.lock()["data/z.csv"]);
    c.write("dvn.lock", &lock);
    c.write("data/b.csv", B1);
    c.write("data/z.csv", C);
    for args in [
        &["commit", "-m", "z", "--", "data/z.csv"][..],
        &["commit", "-m", "z"],
    ] {
        c.ok(args);
        assert_eq!(c.read("dvn.lock"), lock);
    }
    assert!(c.held("data/z.csv"));
    // Taking it out is another thing.
    c.ok(&["rm", "--cached", "--", "data/z.csv"]);
    c.ok(&["commit", "-m", "without z"]);
    assert!(!c.lock().contains_key("data/z.csv"));
}
#[test]
fn data_that_a_checkout_takes_over_stays_out_of_git() {
    let w = World::new();
    let p = project(&w);
    let c = colleague(&w);
    c.git(&["branch", "old"]);
    p.write("data/z.csv", C);
    p.ok(&["add", "data/z.csv"]);
    p.save("z");
    c.git(&["pull", "-q", "--ff-only"]);
    c.write("data/z.csv", C);
    c.ok(&["checkout", "--lock"]);
    c.write("data/z.csv", PRECIOUS);
    c.git(&["switch", "-q", "old"]);
    c.git(&["add", "-A"]);
    assert_eq!(c.git(&["ls-files", "data"]).out, "");
    c.git(&["switch", "-q", "main"]);
    assert_eq!(c.read("data/z.csv"), PRECIOUS);
}
/// The checkout was as good as done, so the next commit is an ordinary one.
#[test]
fn a_commit_after_a_checkout_that_was_stopped_at_its_end() {
    let w = World::new();
    let p = two_branches(&w);
    p.by_hand();
    p.git(&["reset", "-q", "--hard", "side"]);
    let killed = p.with("DVN_TEST_STOP", "after-head");
    let killed = killed.run(&["checkout", "--lock"]);
    assert_eq!(killed.code, Some(86), "{}", killed.all);
    assert_eq!(p.data(), side_data());
    p.write("data/a.csv", PRECIOUS);
    p.ok(&["commit", "-m", "an edit"]);
    assert_eq!(p.states()["data/a.csv"], "same");
}
/// Where each side merged the other before, Git merges the bases first, and that can be a
/// conflict of its own.
#[test]
fn a_merge_with_a_base_that_cannot_be_read() {
    let w = World::new();
    let p = project(&w);
    let entry = |name: &str, n: u32| format!("\n[\"{name}\"]\nid = \"{n:064x}\"\nbytes = {n}\n");
    let lock = |files: &[(&str, u32)]| {
        let files = files.iter().map(|(name, n)| entry(name, *n));
        format!("version = 1\n{}", files.collect::<String>())
    };
    let merge = |ours: &str, theirs: &str| {
        p.write("ours", ours);
        p.write(
            "base",
            &format!("{}\n<<<<<<< a\n=======\n>>>>>>> b\n", lock(&[("b", 1)])),
        );
        p.write("theirs", theirs);
        let done = p.run(&["git", "merge-driver", "ours", "base", "theirs"]);
        (done.code, p.read("ours"))
    };
    let same = lock(&[("b", 2), ("c", 3)]);
    assert_eq!(merge(&same, &same), (Some(0), same.clone()));
    // Nobody knows who changed b, or whether c was added or removed.
    let (code, text) = merge(&same, &lock(&[("b", 1)]));
    assert_eq!(code, Some(1));
    assert_eq!(text.matches("<<<<<<<").count(), 2, "{text}");
    assert_eq!(text.matches("[\"c\"]").count(), 1, "{text}");
}
#[test]
fn a_history_in_a_linked_working_tree_is_at_risk() {
    let w = World::new();
    let p = project(&w);
    p.git(&["worktree", "add", "-q", "-b", "side", "../tree"]);
    let t = w.folder("tree");
    let said = t.ok(&["init"]).err;
    assert!(said.contains("warning[history-at-risk]"), "{said}");
    assert!(said.contains("git worktree lock ."), "{said}");
    t.git(&["worktree", "lock", "."]);
    assert_ne!(p.run_git(&["worktree", "remove", "../tree"]).code, Some(0));
    assert!(t.dir.join(".dvn").is_dir());
}
/// A folder within the first may be another working tree, whose data is not that of it.
#[test]
fn a_working_tree_within_another_is_its_own() {
    let w = World::new();
    let p = project(&w);
    p.git(&["worktree", "add", "-q", "-b", "inner", "inner"]);
    let q = p.within("inner");
    q.write("data/a.csv", PRECIOUS);
    p.write("data/a.csv", A3);
    for args in [
        &["status"][..],
        &["commit", "-m", "x"],
        &["checkout", "--lock", "--force"],
        &["git", "on"],
    ] {
        q.refused(args, "not-a-repository");
    }
    assert_eq!(p.read("data/a.csv"), A3);
    p.ok(&["add", "."]);
    assert!(p.states().keys().all(|path| !path.starts_with("inner")));
    q.ok(&["init"]);
    q.ok(&["add", "data/a.csv"]);
    q.write("data/b.csv", B1);
    q.ok(&["add", "data/b.csv"]);
    q.ok(&["commit", "-m", "here", "--", "data/a.csv", "data/b.csv"]);
    assert_eq!(p.read("data/a.csv"), A3);
}
/// The latest commit of dvn may be the work of another branch.
#[test]
fn on_another_branch_the_latest_commit_is_not_meant() {
    let w = World::new();
    let p = two_branches(&w);
    let log = p.json(&["log"]);
    let done = p.json(&["commit", "-m", "nothing new"]);
    assert_eq!(done[0]["new"], false);
    assert_eq!(done[0]["id"], log[0]["id"], "the commit of this branch");
    p.ok(&["tag", "submitted"]);
    assert_eq!(tags(&p)[0]["commit"], log[0]["id"]);
    p.ok(&["revert", "HEAD"]);
    assert_eq!(p.json(&["log"])[0]["parent"], log[0]["id"]);
    p.record("undo more");
    p.git(&["switch", "-q", "side"]);
    let side = p.json(&["log"]);
    p.ok(&["tag", "side"]);
    assert_eq!(tags(&p)[0]["commit"], side[0]["id"]);
    p.ok(&["revert", "HEAD"]);
}
#[test]
fn names_that_no_tag_can_have_are_refused() {
    let w = World::new();
    let p = three_versions(&w);
    let long = "x".repeat(101);
    for name in [
        "",
        ".a",
        "_a",
        "a.",
        "a.lock",
        "HEAD",
        "head",
        "Head",
        "12345678",
        "deadBEEF01",
        "nul",
        "COM1.txt",
        "a/b",
        "a\\b",
        "../a",
        "a b",
        "a:b",
        "git:a",
        "a~1",
        "\u{e9}",
        &long,
    ] {
        p.run(&["tag", name]).failed();
    }
    p.run(&["tag", "--delete", "../HEAD"]).failed();
    p.run(&["tag", "--delete", "../lock"]).failed();
    assert!(p.exists(".dvn/HEAD") && p.exists(".dvn/lock"));
    assert_eq!(tags(&p).len(), 0);
    let long = &long[1..];
    let good = ["1234567", "deadbeefs", "0", "V2", long];
    for name in good {
        p.ok(&["tag", name]);
        p.ok(&["diff", name]);
    }
    // One name on systems that do not tell the case.
    p.run(&["tag", "v2", "HEAD~1"]).failed();
    p.refused(&["tag", "x", "nope"], "unknown-revision");
    p.refused(&["tag", "x", "HEAD~7"], "unknown-revision");
    assert_eq!(tags(&p).len(), good.len());
    let q = w.folder("new");
    q.ok(&["init"]);
    q.refused(&["tag", "x"], "unknown-revision");
}

#[test]
fn a_tag_of_dvn_does_not_take_a_revision_of_git() {
    let w = World::new();
    let p = project(&w);
    p.run(&["tag", "x", "git:main"]).failed();
    assert_eq!(tags(&p).len(), 0);
    // The same name in both stays two things.
    p.ok(&["tag", "v1"]);
    p.write("data/a.csv", A2);
    p.save("second");
    p.git(&["tag", "v1"]);
    let of = |rev: &str| {
        p.ok(&["checkout", rev, "--output", "-", "--", "data/a.csv"])
            .out
    };
    assert_eq!((of("v1"), of("git:v1")), (A1.into(), A2.into()));
}

#[test]
fn every_new_command_answers_in_json() {
    let w = World::new();
    let p = project(&w);
    for args in [
        &["git", "on"][..],
        &["status", "--lock"],
        &["status", "--lock", "--exact"],
        &["checkout", "--lock"],
        &["checkout", "--lock", "--force"],
        &["checkout", "git:main"],
        &["diff", "git:main"],
        &["diff", "--lock", "/dev/null", "dvn.lock"],
        &["tag", "x"],
        &["tag"],
        &["tag", "--delete", "x"],
        &["git", "off"],
    ] {
        let end = p.json(args).pop().unwrap();
        assert_eq!(end["schema"], 2, "{args:?}: {end}");
        // The same for a person, which is never nothing.
        let text = p.run(args);
        assert!(!(text.out + &text.err).is_empty(), "{args:?}");
    }
    assert_eq!(p.json(&["checkout", "--lock"]).pop().unwrap()["files"], 0);
}

#[test]
fn a_conflict_that_was_added_to_git_has_a_way_out() {
    let w = World::new();
    let p = project(&w);
    p.git(&["switch", "-q", "-c", "side"]);
    p.write("data/a.csv", A2);
    p.save("side");
    p.git(&["switch", "-q", "main"]);
    p.write("data/a.csv", A3);
    p.save("main");
    let ids = |rev: &str| {
        p.git(&["rev-parse", "--short=12", rev])
            .out
            .trim()
            .to_string()
    };
    let (main, side) = (ids("main"), ids("side"));
    let take = |rev: &str| format!("git checkout {rev} -- dvn.lock");
    let follow = |command: &str, wanted: &str| {
        let args: Vec<_> = command.split(' ').skip(1).collect();
        p.git(&args);
        p.ok(&["status"]);
        p.ok(&["checkout", "--lock", "--force"]);
        assert_eq!(p.read("data/a.csv"), wanted, "{command}");
    };
    for (n, wanted) in [A3, A2, A3, A2].into_iter().enumerate() {
        assert_eq!(p.run_git(&["merge", "side"]).code, Some(1));
        let said = p.refused(&["status"], "bad-lock");
        assert_eq!(commands(&said), CONFLICT, "Git still has both sides");
        // The marks are added, as `git add -A` does to all that is there.
        p.git(&["add", "-A", "."]);
        let said = p.refused(&["status"], "bad-lock");
        assert_eq!(
            commands(&said),
            [take("HEAD"), take("MERGE_HEAD")],
            "{said}"
        );
        if n < 2 {
            follow(commands(&said)[n], wanted);
            p.git(&["merge", "--abort"]);
            continue;
        }
        // And then committed, and one more commit on top.
        p.git(&["commit", "-q", "-m", "with the marks"]);
        p.write("code.py", &format!("print({n})\n"));
        p.record("more");
        for args in [
            &["status"][..],
            &["commit", "-m", "x"],
            &["checkout", "--lock"],
        ] {
            let said = p.refused(args, "bad-lock");
            assert_eq!(commands(&said), [take(&main), take(&side)], "{said}");
        }
        follow(&[take(&main), take(&side)][n - 2], wanted);
        // Back to before the merge, for the other way.
        p.git(&["reset", "-q", "--hard", &main]);
        p.ok(&["checkout", "--lock", "--force"]);
    }
    // Without a commit that has a whole lock, the lock goes and dvn writes it again from
    // its own last commit. Git removes a lock that it lists and cleans away one that it
    // does not.
    for listed in [true, false] {
        let alone = w.folder(if listed { "listed" } else { "unlisted" });
        alone.git(&["init", "-q", "-b", "main"]);
        alone.ok(&["init"]);
        alone.write("data/a.csv", A2);
        alone.ok(&["add", "data"]);
        alone.ok(&["commit", "-m", "first"]);
        alone.write("dvn.lock", "<<<<<<< HEAD\n");
        let remove = match listed {
            true => {
                alone.record("only marks");
                "git rm -q -f -- dvn.lock"
            }
            false => "git clean -q -f -x -- dvn.lock",
        };
        let said = alone.refused(&["status"], "bad-lock");
        assert_eq!(commands(&said), [remove, "dvn git on"], "{said}");
        let args: Vec<_> = remove.split(' ').skip(1).collect();
        alone.git(&args);
        assert!(!alone.exists("dvn.lock"));
        alone.ok(&["git", "on"]);
        alone.ok(&["status"]);
        assert!(alone.read("dvn.lock").contains("data/a.csv"));
    }
}

// What Git does to folders that it ignores.

/// Whether Git would take the history into a commit or already ignores it.
fn history_is_out_of_git(p: &Folder) {
    p.git(&["add", "-A", "."]);
    let tracked = p.git(&["ls-files"]).out;
    assert!(!tracked.contains(".dvn"), "{tracked}");
    assert_eq!(
        p.git(&["status", "--porcelain"])
            .out
            .matches(".dvn")
            .count(),
        0
    );
}
fn history_is_whole(p: &Folder) {
    p.ok(&["checkout", "--force", "HEAD", "--", "data/a.csv"]);
    assert_eq!(p.read("data/a.csv"), A1);
    p.ok(&["verify"]);
}
#[test]
fn git_clean_and_stash_leave_the_history() {
    let w = World::new();
    let p = project(&w);
    assert_eq!(p.read(".dvn/.git"), "gitdir: ../.git/dvn\n");
    assert!(p.read(".git/info/exclude").contains("\n/.dvn/\n"));
    history_is_out_of_git(&p);
    // Git and the programs that ask it do not work in there.
    let inside = p.within(".dvn").run_git(&["status"]);
    assert_eq!(inside.code, Some(128), "{}", inside.all);
    assert!(inside.err.contains("extension"), "assumed: {}", inside.all);
    for clean in [
        &["clean", "-fdx"][..],
        &["clean", "-fdX"],
        &["stash", "--all"],
    ] {
        p.write("code.py", "print(2)\n");
        p.git(&[clean, &["-q"]].concat());
        // After the stash the data is back at once, since a commit holds it.
        match clean[0] {
            "stash" => assert_eq!(p.read("data/a.csv"), A1),
            _ => assert!(!p.exists("data"), "{clean:?}"),
        }
        history_is_whole(&p);
        history_is_out_of_git(&p);
    }
    // Whoever forces twice means it.
    p.git(&["clean", "-ffdxq"]);
    assert!(!p.exists(".dvn"));
}
#[test]
fn the_history_is_kept_from_git_as_soon_as_there_is_git() {
    let w = World::new();
    let p = w.folder("paper");
    p.ok(&["init"]);
    p.write("data/a.csv", A1);
    p.ok(&["add", "data/a.csv"]);
    p.ok(&["commit", "-m", "first"]);
    assert!(!p.exists(".dvn/.git"));
    let again = |p: &Folder| {
        p.git(&["init", "-q", "-b", "main"]);
        p.write(".gitignore", "/data/\n");
        // Git came after the last command of dvn, and nothing is in the way of either.
        history_is_out_of_git(p);
        p.ok(&["status"]);
        assert!(p.exists(".git/dvn/HEAD"));
        history_is_out_of_git(p);
        p.git(&["clean", "-fdxq"]);
        history_is_whole(p);
    };
    again(&p);
    // Another program left the empty folders out. One command of dvn puts them back.
    for folder in ["objects", "refs"] {
        fs::remove_dir(p.dir.join(".git/dvn").join(folder)).unwrap()
    }
    p.ok(&["log"]);
    p.git(&["clean", "-fdxq"]);
    history_is_whole(&p);
    // The lines of dvn git on come and go beside the one for the history.
    p.ok(&["git", "on"]);
    p.ok(&["git", "off"]);
    assert!(p.read(".git/info/exclude").contains("\n/.dvn/\n"));
    assert!(!p.read(".git/info/exclude").contains("a.csv"));
    // A new Git repository in the same place.
    fs::remove_dir_all(p.dir.join(".git")).unwrap();
    p.remove("dvn.lock");
    again(&p);
    // The project under another name, before dvn runs there.
    let moved = w.0.join("moved paper");
    fs::rename(&p.dir, &moved).unwrap();
    let p = w.folder("moved paper");
    p.git(&["clean", "-fdxq"]);
    history_is_whole(&p);
    // What is in the place of the file is left as it is.
    p.remove(".dvn/.git");
    fs::create_dir(p.dir.join(".dvn/.git")).unwrap();
    p.ok(&["status"]);
    assert!(p.dir.join(".dvn/.git").is_dir());
}
#[test]
fn the_history_is_kept_from_git_in_any_folder_of_it() {
    let w = World::new();
    let p = w.folder("paper");
    p.git(&["init", "-q", "-b", "main"]);
    p.write("code.py", "print(1)\n");
    p.record("code");
    // Two studies in one Git repository.
    for name in ["one [1]", "two"] {
        let study = p.within(name);
        fs::create_dir(&study.dir).unwrap();
        study.ok(&["init"]);
        study.write("data/a.csv", A1);
        study.ok(&["add", "data/a.csv"]);
        study.ok(&["commit", "-m", "first"]);
        assert_eq!(study.read(".dvn/.git"), "gitdir: ../../.git/dvn\n");
    }
    let exclude = p.read(".git/info/exclude");
    let lines = "\n# The history of dvn, which Git leaves alone\n/one \\[1]/.dvn/\n/two/.dvn/\n";
    assert!(exclude.ends_with(lines), "{exclude}");
    p.write(".gitignore", "data/\n");
    history_is_out_of_git(&p);
    p.git(&["clean", "-fdxq"]);
    for name in ["one [1]", "two"] {
        history_is_whole(&p.within(name))
    }
    // A working tree of its own has the mark among its own things in Git.
    p.record("ignore");
    p.git(&["worktree", "add", "-q", "-b", "side", "../tree"]);
    let t = w.folder("tree");
    t.run(&["init"]).done();
    let points = t.read(".dvn/.git");
    assert!(
        points.trim_end().ends_with("/.git/worktrees/tree/dvn"),
        "{points}"
    );
    t.write("data/a.csv", A1);
    t.ok(&["add", "data/a.csv"]);
    t.ok(&["commit", "-m", "first"]);
    history_is_out_of_git(&t);
    t.git(&["clean", "-fdxq"]);
    history_is_whole(&t);
}

/// What `status --lock` says of one file.
fn state_of(p: &Folder, path: &str) -> (String, Value) {
    let lines = p.json(&["status", "--lock", "--exact"]);
    let line = lines.iter().find(|line| line["path"] == path).unwrap();
    (
        line["state"].as_str().unwrap().to_string(),
        line["same_table"].clone(),
    )
}

#[test]
fn a_lock_with_table_ids_knows_a_file_that_was_saved_again() {
    let w = World::new();
    let p = project(&w);
    let plain = p.read("dvn.lock");
    assert_eq!(state_of(&p, "data/a.csv").1, Value::Null);
    p.ok(&["git", "on", "--table-ids"]);
    let lock = p.read("dvn.lock");
    assert!(lock.starts_with("version = 2\ntables = \"t1\"\n"), "{lock}");
    assert_eq!(lock.matches("\ntable = \"t1:").count(), 2, "{lock}");
    // It stays on, and saying it again changes nothing.
    for again in [&["git", "on"][..], &["git", "on", "--table-ids"]] {
        p.ok(again);
        assert_eq!(p.read("dvn.lock"), lock)
    }
    p.record("with table IDs");
    assert_eq!(state_of(&p, "data/a.csv"), ("same".into(), Value::Null));
    // The same rows in another order and with other ends of lines: another file, and
    // the same table.
    p.write("data/a.csv", "loan,rate\r\n3,2.0\r\n1,3.5\r\n2,4.0\r\n");
    assert_eq!(
        state_of(&p, "data/a.csv"),
        ("changed".into(), Value::Bool(true))
    );
    let said = p.ok(&["status", "--lock"]).out;
    assert!(said.contains("the same table"), "{said}");
    // Somebody with the lock and the files alone learns the same.
    let reader = w.folder("reader");
    reader.write("dvn.lock", &lock);
    reader.write("data/a.csv", "rate,loan\n3.5,1\n4.0,2\n2.0,3\n");
    reader.write("data/b.csv", B2);
    assert_eq!(
        state_of(&reader, "data/a.csv"),
        ("different".into(), Value::Bool(true))
    );
    assert_eq!(
        state_of(&reader, "data/b.csv"),
        ("different".into(), Value::Bool(false))
    );
    // Another value is another table, and a commit gives the lock the ID of the new one.
    p.write("data/a.csv", A2);
    assert_eq!(
        state_of(&p, "data/a.csv"),
        ("changed".into(), Value::Bool(false))
    );
    p.save("second");
    let second = p.read("dvn.lock");
    let table = |lock: &str, path: &str| {
        let part = lock.split_once(&format!("[\"{path}\"]")).unwrap().1;
        let line = part.lines().find(|line| line.starts_with("table = "));
        line.unwrap().to_string()
    };
    assert_ne!(table(&second, "data/a.csv"), table(&lock, "data/a.csv"));
    assert_eq!(table(&second, "data/b.csv"), table(&lock, "data/b.csv"));
    assert_eq!(state_of(&p, "data/a.csv"), ("same".into(), Value::Null));
    // Off again, the lock is what it would have been.
    p.ok(&["git", "on", "--no-table-ids"]);
    let off = p.read("dvn.lock");
    assert!(
        off.starts_with("version = 1\n") && !off.contains("table"),
        "{off}"
    );
    assert_eq!(ids(&off), ids(&second));
    assert_ne!(off, plain)
}

#[test]
fn table_ids_on_one_branch_do_not_stand_in_the_way_of_a_merge() {
    let w = World::new();
    let p = project(&w);
    p.git(&["checkout", "-q", "-b", "side"]);
    p.ok(&["git", "on", "--table-ids"]);
    p.record("table IDs");
    p.git(&["checkout", "-q", "main"]);
    p.write("data/b.csv", B2);
    p.save("more funds");
    p.git(&["merge", "-q", "side", "-m", "merged"]);
    let lock = p.read("dvn.lock");
    assert!(lock.starts_with("version = 2\ntables = \"t1\"\n"), "{lock}");
    assert!(!lock.contains("<<<<<<<"), "{lock}");
    assert_eq!(p.read("data/b.csv"), B2);
    assert!(
        p.states().values().all(|state| state == "same"),
        "{:?}",
        p.states()
    );
    // The next commit fills in the table that the merge could not know.
    p.write("data/a.csv", A2);
    p.save("after the merge");
    let lock = p.read("dvn.lock");
    assert_eq!(lock.matches("\ntable = \"t1:").count(), 2, "{lock}")
}
