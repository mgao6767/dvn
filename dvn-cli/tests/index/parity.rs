use super::*;

pub(super) fn git(dir: &Path, args: &[&str]) -> Output {
    Command::new("git")
        .args(["-c", "user.name=Ann", "-c", "user.email=ann@example.org"])
        .args(["-c", "init.defaultBranch=main", "-c", "core.autocrlf=false"])
        .args([
            "-c",
            "status.renames=false",
            "-c",
            "advice.detachedHead=false",
        ])
        .args(["-c", "merge.renames=false", "-c", "diff.renames=false"])
        // Git handles ":" itself, without launching an external editor.
        .env("GIT_EDITOR", ":")
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", dir.join(".git").join("none"))
        .current_dir(dir)
        .output()
        .unwrap()
}
pub(super) fn text(out: Output) -> String {
    String::from_utf8(out.stdout).unwrap()
}

/// What both say about the working tree, the index, the branch and the history.
#[derive(Debug, PartialEq)]
struct Seen {
    /// The lines of the short status.
    status: Vec<String>,
    branch: String,
    /// Each branch with the messages of its commits, the newest first.
    history: BTreeMap<String, Vec<String>>,
    /// Whether the working files differ from the index, and the index from `HEAD`.
    differs: (bool, bool),
    /// How many parents the commit of `HEAD` has.
    parents: usize,
}
fn of_git(dir: &Path, exact: bool) -> Seen {
    let mut status: Vec<String> = text(git(dir, &["status", "--porcelain"]))
        .lines()
        .map(String::from)
        .collect();
    status.sort();
    let branch = text(git(dir, &["symbolic-ref", "--short", "-q", "HEAD"]));
    let names = text(git(dir, &["branch", "--format=%(refname:short)"]));
    let mut history = BTreeMap::new();
    for name in names.lines().filter(|name| !name.starts_with('(')) {
        let log = text(git(dir, &["log", "--format=%s", name]));
        let mut messages: Vec<String> = log.lines().map(String::from).collect();
        if !exact {
            messages.sort()
        }
        history.insert(name.to_string(), messages);
    }
    let differs = |args: &[&str]| git(dir, args).status.code() == Some(1);
    let parents = text(git(dir, &["rev-list", "--parents", "-n", "1", "HEAD"]));
    Seen {
        parents: parents.split_whitespace().count().saturating_sub(1),
        status,
        branch: branch.trim().to_string(),
        history,
        differs: (
            differs(&["diff", "--quiet"]),
            differs(&["diff", "--cached", "--quiet"]),
        ),
    }
}
fn of_dvn(s: &Sandbox, exact: bool) -> Seen {
    let branches = json(s, &["branch"]);
    let branch = branches.last().unwrap()["head"].as_str().unwrap_or("");
    let mut history = BTreeMap::new();
    for line in branches.iter().filter(|line| line["type"] == "branch") {
        let name = line["name"].as_str().unwrap();
        if line["commit"].as_str().is_none_or(str::is_empty) {
            continue;
        }
        let log = json(s, &["log", name]);
        let messages = log.iter().filter_map(|c| c["message"].as_str());
        let mut messages: Vec<String> = messages.map(String::from).collect();
        if !exact {
            messages.sort()
        }
        history.insert(name.to_string(), messages);
    }
    let differs = |args: &[&str]| s.run(args).status.code() == Some(1);
    let tip = s.run(&["--json", "log", "-n", "1"]);
    let tip = String::from_utf8(tip.stdout).unwrap();
    let tip: Option<Value> = tip
        .lines()
        .next()
        .and_then(|line| serde_json::from_str(line).ok());
    let parents = tip.filter(|tip| tip["type"] == "commit").map_or(0, |tip| {
        usize::from(tip["parent"].is_string()) + tip["merged"].as_array().map_or(0, Vec::len)
    });
    Seen {
        parents,
        status: short(s),
        branch: branch.to_string(),
        history,
        differs: (
            differs(&["diff", "--exit-code", "--stat"]),
            differs(&["diff", "--staged", "--exit-code", "--stat"]),
        ),
    }
}

/// One step of the script: something done to the files of both, or a command for both.
pub(crate) enum Step {
    Write(&'static str, &'static str),
    /// The same rules for both, each in its own file. Both have both files.
    Ignore(&'static str),
    Delete(&'static str),
    /// The same words for both.
    Both(&'static [&'static str]),
    /// Other words for Git, where it spells the same act differently.
    Each(&'static [&'static str], &'static [&'static str]),
}

/// The second of the acceptance tests of the design: the parity of the index with Git.
#[test]
fn the_index_does_what_the_index_of_git_does() {
    let script = [
        Both(&["init"]),
        Write("a.csv", "id,v\n1,a\n2,b\n"),
        Write("b.csv", "id,v\n1,x\n"),
        Write("data/c.csv", "id,v\n7,c\n"),
        Write("notes.log", "a log\n"),
        Write("data/deep/run.log", "a log\n"),
        Ignore("*.log\n"),
        Both(&["add", "a.csv"]),
        Both(&["commit", "-m", "one"]),
        Write("a.csv", "id,v\n1,a\n2,c\n"),
        // Nothing is staged, so there is nothing to commit.
        Both(&["commit", "-m", "none"]),
        Both(&["add", "a.csv"]),
        Write("a.csv", "id,v\n1,a\n2,d\n"),
        Both(&["commit", "-m", "two"]),
        Both(&["add", "."]),
        Both(&["restore", "--staged", "b.csv"]),
        Both(&["commit", "-m", "three"]),
        // A file that the rules leave out is not taken by its name either.
        Both(&["add", "notes.log"]),
        Both(&["rm", "data/c.csv"]),
        Each(
            &["reset", "--", "data/c.csv"],
            &["reset", "-q", "--", "data/c.csv"],
        ),
        Both(&["restore", "data/c.csv"]),
        Delete("a.csv"),
        Both(&["add", "-u"]),
        Both(&["commit", "-m", "four"]),
        Write("a.csv", "id,v\n1,new\n"),
        Both(&["add", "-A"]),
        Both(&["commit", "-m", "five"]),
        Both(&["reset", "--soft", "HEAD~1"]),
        Both(&["commit", "-m", "five again"]),
        Write("b.csv", "id,v\n1,y\n"),
        Both(&["commit", "-a", "-m", "six"]),
        Each(
            &["reset", "--mixed", "HEAD~1"],
            &["reset", "-q", "--mixed", "HEAD~1"],
        ),
        Each(
            &["reset", "--hard", "HEAD"],
            &["reset", "-q", "--hard", "HEAD"],
        ),
        Both(&["rm", "--cached", "b.csv"]),
        Both(&["commit", "-m", "seven"]),
        Both(&["switch", "-c", "side"]),
        Write("a.csv", "id,v\n1,side\n"),
        // A staged change goes along to a branch where the file is the same.
        Both(&["add", "a.csv"]),
        Both(&["switch", "main"]),
        Both(&["switch", "side"]),
        Both(&["commit", "-m", "eight"]),
        Both(&["switch", "main"]),
        Both(&["restore", "--source", "side", "a.csv"]),
        Both(&[
            "restore",
            "--staged",
            "--worktree",
            "--source",
            "HEAD",
            "a.csv",
        ]),
        Write("a.csv", "id,v\n1,main\n"),
        Write("data/c.csv", "id,v\n7,main\n"),
        Both(&["add", "data/c.csv"]),
        // Only the named file, though another one is staged.
        Both(&["commit", "-m", "nine", "--", "a.csv"]),
        Both(&["commit", "-m", "ten"]),
        Delete("data/c.csv"),
        Both(&["commit", "-a", "-m", "eleven"]),
        Each(
            &["reset", "--hard", "HEAD~2"],
            &["reset", "-q", "--hard", "HEAD~2"],
        ),
        Both(&["rm", "-r", "data"]),
        Both(&["commit", "-m", "twelve"]),
    ];
    parity(&script, true)
}

/// Do the same in Git and in dvn, and compare what both say after every step. With
/// `exact` the commits of a branch are in the same order as well, which for two lines
/// that were merged depends on the second in which each commit was made.
pub(crate) fn parity(script: &[Step], exact: bool) {
    let s = Sandbox::new();
    let g = Sandbox::new();
    let (dvn, repo) = (s.0.as_path(), g.0.as_path());
    for (n, step) in script.iter().enumerate() {
        let said = match step {
            Write(path, content) => {
                for dir in [dvn, repo] {
                    fs::create_dir_all(dir.join(path).parent().unwrap()).unwrap();
                    fs::write(dir.join(path), content).unwrap();
                }
                format!("write {path}")
            }
            Ignore(rules) => {
                for dir in [dvn, repo] {
                    fs::write(dir.join(".gitignore"), rules).unwrap();
                    fs::write(dir.join(".dvnignore"), rules).unwrap();
                }
                "the rules of what is left out".to_string()
            }
            Delete(path) => {
                for dir in [dvn, repo] {
                    fs::remove_file(dir.join(path)).unwrap();
                }
                format!("delete {path}")
            }
            Both(args) | Each(args, _) => {
                let for_git = match step {
                    Each(_, other) => other,
                    _ => args,
                };
                let ours = s.run(args);
                let theirs = git(repo, for_git);
                assert_eq!(
                    ours.status.success(),
                    theirs.status.success(),
                    "step {n} {args:?}: {}\n{}",
                    String::from_utf8_lossy(&ours.stderr),
                    String::from_utf8_lossy(&theirs.stderr)
                );
                format!("{args:?}")
            }
        };
        assert_eq!(
            of_dvn(&s, exact),
            of_git(repo, exact),
            "after step {n}: {said}"
        );
    }
    s.ok(&["fsck"]);
}
