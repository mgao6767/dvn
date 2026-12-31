//! Everything that dvn has to do with Git. It asks the program `git` where things are and
//! never reads what Git keeps in the folder `.git`. What it changes are the files
//! `dvn.lock`, `.gitignore` and `.gitattributes` beside `.dvn`, and in this clone
//! `info/exclude`, five hooks, two settings and the folder `dvn`, to which `.dvn/.git` points.
//! After a commit of dvn it adds the lock to the index of Git.

mod drivers;
mod files;
mod history;
mod hooks;
mod ignore;
mod setup;

use dvn_core::{Error, Lock, Repo, Result};
use files::has_lock;
use history::Batch;
use std::{
    collections::BTreeSet,
    io,
    path::Path,
    process::{Command, Output, Stdio},
    time::Duration,
};

pub use drivers::{compare, driver, merge};
pub use files::{around, linked, untracked, warn};
pub use history::{history, lock_at, name, name_commits, notes_later, split, tips, upgraded};
pub use hooks::hooked;
pub use ignore::{include, keep_ignored, keep_out};
pub use setup::{choose, off, on, shelter, shelter_or_warn, start};

/// The second line keeps the data files that both sides of a merge added.
const ATTRIBUTES: [&str; 2] = [
    "dvn.lock text eol=lf diff=dvn merge=dvn",
    ".gitignore merge=union",
];

/// Git runs this with its own sh. Where dvn is not found, both locks are shown as they are:
/// a program that fails would end `git diff`. The variables keep the sh of Windows from
/// taking `-x/dvn.lock` for an option with a path, which it would convert.
const DRIVER: &str = r#"f() { command -v dvn >/dev/null 2>&1 && MSYS2_ARG_CONV_EXCL='*' MSYS2_ENV_CONV_EXCL=GIT_PREFIX dvn git diff-driver "$@" || diff -u -- "$2" "$5" 2>/dev/null || true; }; f"#;

/// The same for a merge. Without dvn, Git's own way to merge text is used.
const MERGER: &str = "if command -v dvn >/dev/null 2>&1; then dvn git merge-driver %A %O %B; else git merge-file %A %O %B; fi";

/// The settings of this clone, each with what its value holds, however it is wrapped.
const SETTINGS: [(&str, &str, &str); 2] = [
    ("diff.dvn.command", DRIVER, "dvn git diff-driver"),
    ("merge.dvn.driver", MERGER, "dvn git merge-driver"),
];

/// Git runs `post-index-change` whenever it has written its index, also after a reset, a
/// stash, a cherry-pick and a revert, which run none of the others.
const INDEX: &str = "post-index-change";
const HOOKS: [&str; 5] = [
    "post-checkout",
    "post-merge",
    "post-rewrite",
    INDEX,
    "pre-commit",
];
const HOOK_MARK: &str = "# Written by dvn git on, and removed by dvn git off";

/// How long a hook or `git diff` waits for another program that uses the repository.
const WAIT: Duration = Duration::from_secs(2);
// ---- Asking Git ----

/// Run Git in this folder. Git tells its hooks and aliases where they are with variables
/// that would lead it elsewhere here.
fn git(folder: &Path, args: &[&str]) -> Result<Output> {
    run(command(folder, args))
}
fn command(folder: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    for name in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_PREFIX",
    ] {
        command.env_remove(name);
    }
    command.arg("-C").arg(folder).args(args);
    // Its messages are looked at, so they have to be in one language.
    command.env("LC_ALL", "C");
    command
}
fn run(mut command: Command) -> Result<Output> {
    command.stdin(Stdio::null()).output().map_err(started)
}

/// Why Git did not start.
fn started(e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::NotFound => {
            failed("the program git was not found. Install it, or add it to the PATH")
                .named("git-not-found")
        }
        _ => e.into(),
    }
}
fn failed(message: impl Into<String>) -> Error {
    let mut e = Error::invalid(message).named("git-failed");
    e.code = 5;
    e
}

/// What Git said when it failed.
fn said(out: &Output) -> String {
    let text = String::from_utf8_lossy(&out.stderr);
    let line = text.lines().find(|line| !line.trim().is_empty());
    let line = line.unwrap_or("it gave no reason").trim();
    let line = line.trim_start_matches("fatal: ");
    line.trim_start_matches("error: ").to_string()
}
fn refused(folder: &Path, out: &Output) -> Error {
    let said = said(out);
    let outside = ["not a git repository", "must be run in a work tree"];
    if outside.iter().any(|text| said.contains(text)) {
        let folder = folder.display();
        return Error::invalid(format!("{folder} is in no working tree of Git"))
            .named("not-a-repository")
            .next("start a Git repository", "git init");
    }
    failed(format!("git: {said}"))
}
fn asked(folder: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = git(folder, args)?;
    match out.status.success() {
        true => Ok(out.stdout),
        false => Err(refused(folder, &out)),
    }
}

/// A lock can travel without Git. Only the absence of Git or a working
/// tree makes the query optional. Propagate failures from an existing one.
fn ask_if_available(root: &Path, args: &[&str]) -> Result<Option<Vec<u8>>> {
    if !around(root) {
        return Ok(None);
    }
    match asked(root, args) {
        Err(e) if e.name == "git-not-found" => Ok(None),
        result => result.map(Some),
    }
}

/// The files in the index of Git, seen from this folder.
fn listed(root: &Path) -> Result<BTreeSet<String>> {
    Ok(names(&asked(root, &["ls-files", "-z"])?))
}
fn names(out: &[u8]) -> BTreeSet<String> {
    // Some lists of Git have line breaks as well. No name of dvn has one.
    let names = out.split(|b| *b == 0 || *b == b'\n');
    let names = names.filter(|name| !name.is_empty());
    names
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect()
}

/// The fields needed from git status --porcelain=v2 --no-renames -z.
/// Split only the fixed fields. A parent directory can contain spaces.
struct Status<'a> {
    name: &'a [u8],
    xy: &'a [u8],
    same_mode: bool,
}

fn status_entry(entry: &[u8]) -> Option<Status<'_>> {
    let count = match entry.first()? {
        b'1' => 9,  // ordinary
        b'u' => 11, // unmerged
        b'?' => 2,  // untracked
        _ => return None,
    };
    let fields: Vec<_> = entry.splitn(count, |b| *b == b' ').collect();
    let (xy, same_mode, path) = match fields.as_slice() {
        [b"1", xy, _, _, index, work, _, _, path] => (*xy, index == work, *path),
        [b"u", xy, .., path] => (*xy, false, *path),
        [b"?", path] => (&b"??"[..], true, *path),
        _ => return None,
    };
    Some(Status {
        name: path.rsplit(|b| *b == b'/').next()?,
        xy,
        same_mode,
    })
}

fn staged(repo: &Repo) -> Result<Vec<String>> {
    let root = repo.root();
    if !has_lock(repo) || !around(root) {
        return Ok(Vec::new());
    }
    let ignore = ".gitignore";
    let mut status = command(
        root,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--no-renames",
            // A display preference must not hide a new lock or ignore file.
            "--untracked-files=all",
            "--",
            Lock::NAME,
            ignore,
        ],
    );
    // Only a question: Git need not write its index for it.
    status.env("GIT_OPTIONAL_LOCKS", "0");
    let out = match run(status) {
        // A lock is of use without Git as well.
        Err(e) if e.name == "git-not-found" => return Ok(Vec::new()),
        out => out?,
    };
    if !out.status.success() {
        return Err(refused(root, &out));
    }
    let entries: Vec<_> = out
        .stdout
        .split(|b| *b == 0)
        .filter_map(status_entry)
        .collect();
    let mut add = Vec::new();
    if entries
        .iter()
        .any(|s| s.name == Lock::NAME.as_bytes() && !s.xy.ends_with(b"."))
    {
        add.push(Lock::NAME);
    }
    // A staged deletion and an untracked replacement produce two entries
    // for the same name. Adding the replacement would undo the deletion.
    let mut rules = entries.iter().filter(|s| s.name == ignore.as_bytes());
    if let Some(rule) = rules.next()
        && rules.next().is_none()
        && rule.same_mode
        && matches!(rule.xy, b"??" | b".M" | b"MM" | b"AM")
        && ignore::can_stage(repo, rule.xy == b"??")?
    {
        add.push(ignore);
    }
    if !add.is_empty() {
        asked(root, &[&["add", "--"][..], &add].concat())?;
    }
    Ok(add.into_iter().map(String::from).collect())
}

/// After a command that may have rewritten the lock: add it to the index of Git, so that
/// the next commit of Git has it. `.gitignore` goes with it if all that Git does not have
/// of it are lines of dvn. Returns what was added. A failure is only worth a warning: the
/// command has done its work.
pub fn stage(repo: &Repo, json: bool) -> Vec<String> {
    staged(repo).unwrap_or_else(|mut e| {
        e.message = format!(
            "the next commit of Git does not have {} as it is now: {}",
            Lock::NAME,
            e.message
        );
        e.next.clear();
        let name = dvn_core::word(Lock::NAME);
        let e = e.next("add it yourself", format!("git add -- {name}"));
        warn(&e.named("not-staged"), json);
        Vec::new()
    })
}
// ---- A lock that cannot be read ----

/// Such a lock comes with two commands of Git that take one side of a conflict. They work
/// while Git holds both sides, and also while it holds one whole lock. Once the lock was
/// added to Git with the marks of the conflict in it, they bring back those marks. Then the
/// commands that lead on are others: those that take the lock of a commit which has a whole
/// one. Where Git has no whole lock at all, the lock goes and dvn writes it again from its
/// own last commit, so that no such error is without a way out.
pub fn way_out(root: &Path, e: &mut Error) {
    if let Ok(Some(next)) = whole_locks(root) {
        e.next = next
    }
}
fn whole_locks(root: &Path) -> Result<Option<Vec<(&'static str, String)>>> {
    let name = Lock::NAME;
    if !around(root) {
        return Ok(None);
    }
    // In a commit, or with nothing before the colon, in what is added for the next one.
    let mut batch = Batch::new(root)?;
    let mut whole = |rev: &str| batch.lock(rev).is_ok_and(|lock| lock.is_some());
    let sides = asked(root, &["ls-files", "--unmerged", "--", name])?;
    if !sides.is_empty() || whole("") {
        return Ok(None);
    }
    let revs = asked(
        root,
        &["rev-list", "--first-parent", "--max-count=50", "HEAD"],
    );
    let revs = String::from_utf8_lossy(&revs.unwrap_or_default()).into_owned();
    let revs: Vec<&str> = revs.lines().collect();
    let take = |rev: &str| format!("git checkout {rev} -- {name}");
    let short = |rev: &str| rev[..rev.len().min(12)].to_string();
    let mut next = Vec::new();
    if let Some(at) = revs.iter().position(|rev| whole(rev)) {
        let rev = match at {
            0 => "HEAD".to_string(),
            _ => short(revs[at]),
        };
        next.push((
            "take the lock of the last commit of Git with a whole one",
            take(&rev),
        ));
        // The commit after it brought the marks. If it is a merge, the other side has a lock.
        let other = at.checked_sub(1).map(|child| format!("{}^2", revs[child]));
        if let Some(other) = other.filter(|other| whole(other))
            && let Ok(id) = asked(root, &["rev-parse", &other])
        {
            let id = String::from_utf8_lossy(&id);
            next.push((
                "take the lock of what was merged into it",
                take(&short(id.trim())),
            ))
        }
    }
    for other in ["MERGE_HEAD", "CHERRY_PICK_HEAD", "REBASE_HEAD"] {
        if whole(other) {
            next.push(("take the lock of the other side", take(other)))
        }
    }
    if next.is_empty() {
        // Git removes what it lists, and cleans away what it does not.
        let listed = !asked(root, &["ls-files", "--", name])?.is_empty();
        let remove = match listed {
            true => format!("git rm -q -f -- {name}"),
            false => format!("git clean -q -f -x -- {name}"),
        };
        next.push((
            "first remove the lock, which Git has whole in no commit",
            remove,
        ));
        next.push((
            "then write it from the last commit of dvn",
            "dvn git on".into(),
        ));
    }
    Ok(Some(next))
}
