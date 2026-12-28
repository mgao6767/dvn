//! Everything that dvn has to do with Git. It asks the program `git` where things are and
//! never reads what Git keeps in the folder `.git`. What it changes are the files
//! `dvn.lock`, `.gitignore` and `.gitattributes` beside `.dvn`, and in this clone
//! `info/exclude`, five hooks, two settings and the folder `dvn`, to which `.dvn/.git` points.
//! After a commit of dvn it adds the lock to the index of Git.
use crate::answer::{self, Connected, Mark, Shared};
use anstream::ColorChoice;
use dvn_core::{
    DiffOptions, Error, Limits, Lock, LockState, OpenOptions, Outcome, Paint, Profile, Repo,
    Result, Tone, json,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::{self, BufRead, BufReader, IsTerminal, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Child, ChildStdout, Command, Output, Stdio},
    time::Duration,
};

/// Starts the lines of `.gitignore` that dvn adds.
const HEADER: &str = "# Data files, tracked by dvn";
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
/// Those of the files that a commit of Git holds or held.
fn in_history(root: &Path, files: &BTreeSet<String>) -> Result<Vec<String>> {
    if files.is_empty() {
        return Ok(Vec::new());
    }
    let args = [
        "--literal-pathspecs",
        "log",
        "--all",
        "--format=",
        "--name-only",
        "--relative",
        "--no-renames",
        "-z",
        "--stdin",
    ];
    // The names go through a pipe, since there may be more than a command line takes. Git
    // compares each file with all of them, so many are looked for in the whole list instead.
    let mut child = command(root, &args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(started)?;
    let mut input = child.stdin.take();
    let few = files.iter().filter(|_| files.len() <= 100);
    let text: String = few.map(|path| format!("{path}\n")).collect();
    // Git reads all of them before it writes. If it ends early, it says why.
    if let Some(input) = &mut input {
        let _ = input.write_all(format!("--\n{text}").as_bytes());
    }
    drop(input);
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(refused(root, &out));
    }
    let mut found = names(&out.stdout);
    found.retain(|path| files.contains(path));
    Ok(found.into_iter().collect())
}

/// The two parts of `REV:PATH`. The revision may be `git:REV` or `data:ID`, which have a
/// colon themselves.
pub fn split(text: &str) -> Option<(&str, &str)> {
    let start = ["git:", "data:"]
        .into_iter()
        .find(|kind| text.starts_with(kind));
    let start = start.map_or(0, str::len);
    let at = start + text[start..].find(':')?;
    Some((&text[..at], &text[at + 1..]))
}
/// Look up the revisions that are Git's, so that the repository knows them.
pub fn name<'a>(repo: &mut Repo, revs: impl IntoIterator<Item = &'a str>) -> Result<()> {
    name_revisions(repo, revs, false)
}
/// For log, show and a merge base we need the history behind each lock.
/// A comparison of files alone must still work without the history.
pub fn name_commits<'a>(repo: &mut Repo, revs: impl IntoIterator<Item = &'a str>) -> Result<()> {
    name_revisions(repo, revs, true)
}
fn name_revisions<'a>(
    repo: &mut Repo,
    revs: impl IntoIterator<Item = &'a str>,
    commits: bool,
) -> Result<()> {
    for rev in revs {
        if let Some(of_git) = rev.strip_prefix("git:") {
            let mut lock = lock_at(repo.root(), of_git)?;
            if commits {
                if let Some(id) = merged(repo, of_git, &lock)? {
                    lock.commit = Some(id);
                }
                if lock.commit.is_some() {
                    repo.git_name(rev, &lock)?;
                }
            }
            repo.name_version(rev, &lock)?
        } else if repo.lock().is_some() {
            let name = rev.split(['^', '~']).next().unwrap_or_default();
            if matches!(name, "" | "HEAD" | "@")
                || name.contains([':', '@'])
                || name.len() >= 8 && name.bytes().all(|b| b.is_ascii_hexdigit())
            {
                continue;
            }
            let branch = format!("refs/heads/{name}");
            if let Ok(mut lock) = lock_at(repo.root(), &branch) {
                if let Some(id) = merged(repo, &branch, &lock)? {
                    lock.commit = Some(id);
                }
                if lock.commit.is_some() {
                    repo.git_name(name, &lock)?;
                }
            }
        }
    }
    Ok(())
}
fn unknown(why: String) -> Error {
    Error::invalid(why)
        .named("unknown-revision")
        .next("list the commits of Git", "git log --oneline")
}
/// The lock in a commit of Git.
pub fn lock_at(root: &Path, rev: &str) -> Result<Lock> {
    if rev.contains(':') {
        return Err(Error::invalid(format!(
            "git:{rev} names a file. Here a revision is expected, such as git:main"
        )));
    }
    if rev.is_empty() || rev.starts_with('-') {
        return Err(unknown(format!(
            "git:{rev} is no revision. Expected a name that Git knows, such as git:main"
        )));
    }
    let commit = format!("{rev}^{{commit}}");
    let out = git(root, &["rev-parse", "--verify", "--quiet", &commit])?;
    let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() {
        let e = refused(root, &out);
        return Err(match (e.name, out.stderr.is_empty()) {
            ("not-a-repository", _) => e,
            _ if e.message.contains("dubious ownership") => e,
            (_, true) => unknown(format!("Git knows no commit {rev}")),
            (_, false) => unknown(format!("Git knows no commit {rev}: {}", said(&out))),
        });
    }
    lock_at_id(root, &id, rev)
}

/// Git's %H and %P already give full commit IDs. There is no name
/// left to resolve, or another Git process to start for rev-parse.
fn lock_at_id(root: &Path, id: &str, rev: &str) -> Result<Lock> {
    if !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(unknown(format!("{rev} is not one commit of Git")));
    }
    let out = git(root, &["show", &format!("{id}:./{}", Lock::NAME)])?;
    if !out.status.success() {
        return Err(match said(&out) {
            text if text.contains("exist") => unknown(format!(
                "the commit {rev} of Git has no {} for this folder",
                Lock::NAME
            )),
            text => failed(format!("git: {text}")),
        });
    }
    parse_lock(&out.stdout, rev)
}

fn parse_lock(bytes: &[u8], rev: &str) -> Result<Lock> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::invalid(format!("dvn.lock in {rev} is not UTF-8")).named("bad-lock"))?;
    Lock::parse(text).map_err(|mut e| {
        e.message = format!("in the commit {rev} of Git: {}", e.message);
        // They would change the file on the disk, which is another one.
        e.next.clear();
        e
    })
}

/// A single cat-file for a walk. Ask one question, then consume its complete
/// answer before asking another. Neither pipe can fill while we wait on the other.
struct Batch {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Batch {
    fn new(root: &Path) -> Result<Self> {
        let mut child = command(root, &["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(started)?;
        let output = BufReader::new(child.stdout.take().unwrap());
        Ok(Self { child, output })
    }
    fn blob(&mut self, rev: &str) -> Result<Option<(String, Vec<u8>)>> {
        let wrong = || failed("unexpected answer from git cat-file --batch");
        if rev.contains(['\n', '\r', '\0']) {
            return Err(unknown("expected a single revision of Git".into()));
        }
        let input = self.child.stdin.as_mut().unwrap();
        writeln!(input, "{rev}:./{}", Lock::NAME)?;
        input.flush()?;
        let mut line = String::new();
        self.output.read_line(&mut line)?;
        let line = line.trim_end();
        if line.ends_with(" missing") {
            return Ok(None);
        }
        let mut words = line.split_ascii_whitespace();
        let id = words.next().ok_or_else(wrong)?;
        let kind = words.next().ok_or_else(wrong)?;
        let size = words
            .next()
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(wrong)?;
        let mut bytes = Vec::new();
        let got = self.output.by_ref().take(size).read_to_end(&mut bytes)?;
        let mut end = [0];
        self.output.read_exact(&mut end)?;
        if got as u64 != size || end[0] != b'\n' {
            return Err(wrong());
        }
        Ok((kind == "blob").then(|| (id.into(), bytes)))
    }
    fn lock(&mut self, rev: &str) -> Result<Option<Lock>> {
        self.blob(rev)?
            .map(|(_, bytes)| parse_lock(&bytes, rev))
            .transpose()
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        self.child.stdin.take();
        // Drain a partial response if the caller returned early.
        let _ = io::copy(&mut self.output, &mut io::sink());
        let _ = self.child.wait();
    }
}

// ---- Files of the user, in which a few lines are dvn's ----

/// The bytes of a small text file, or nothing if there is none. A link is not followed,
/// since it may lead to a file of someone else.
fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(meta) if meta.is_file() => {}
        Ok(_) => {
            let mut e = Error::invalid(format!("{name} is no ordinary file, so dvn leaves it"));
            e.code = 3;
            return Err(e.named("not-a-file").about(name.to_string()));
        }
    }
    let bytes = fs::read(path)?;
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        let mut e = Error::invalid(format!(
            "{name} is in UTF-16, which Git cannot read. Save it as UTF-8 first"
        ));
        e.code = 5;
        return Err(e.named("unsupported").about(name.to_string()));
    }
    Ok(Some(bytes))
}
/// Replace a file as a whole, or make it. `program` says that it is to be run.
fn write(path: &Path, bytes: &[u8], program: bool) -> Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    let new = folder.join(format!(".dvn-new-{}", std::process::id()));
    let done = (|| {
        let mut file = fs::File::create_new(&new)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            match fs::metadata(path) {
                Ok(old) => fs::set_permissions(&new, old.permissions())?,
                Err(_) if program => fs::set_permissions(&new, PermissionsExt::from_mode(0o755))?,
                Err(_) => {}
            }
        }
        #[cfg(not(unix))]
        let _ = program;
        fs::rename(&new, path)
    })();
    if done.is_err() {
        let _ = fs::remove_file(&new);
    }
    done.map_err(|e: io::Error| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let mut e = Error::from(e);
        e.message = format!("{name}: {}", e.message);
        e.about(name)
    })
}
/// The lines of a text, each with the end that it has.
fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|b| *b == b'\n').collect()
}
/// A line without its end, which is another one after Git converted the file.
fn bare(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}
/// Put lines before the line with the number `at`, with the same ends as the others.
fn insert(bytes: &[u8], at: usize, new: &[String]) -> Vec<u8> {
    let all = lines(bytes);
    let end = match all.first() {
        Some(line) if line.ends_with(b"\r\n") => "\r\n",
        _ => "\n",
    };
    let mut out = all[..at].concat();
    if !out.is_empty() && !out.ends_with(b"\n") {
        out.extend(end.as_bytes())
    }
    for line in new {
        out.extend(line.as_bytes());
        out.extend(end.as_bytes())
    }
    out.extend(all[at..].concat());
    out
}

// ---- .gitignore and .gitattributes ----

/// A pattern for exactly this file, seen from the folder of `.gitignore`.
fn pattern(path: &str) -> String {
    let mut out = String::from("/");
    for c in path.chars() {
        // Paths of dvn have no other character with a meaning, and none ends in a space.
        if "[*?\\".contains(c) {
            out.push('\\')
        }
        out.push(c)
    }
    out
}
/// Whether this file is Git's business, whoever else tracks it.
fn of_git(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path == Lock::NAME || [".gitignore", ".gitattributes", ".gitmodules"].contains(&name)
}
/// Whether there is a lock, even one that cannot be used.
fn has_lock(repo: &Repo) -> bool {
    repo.root().join(Lock::NAME).is_file()
}
/// The lock, or None if there is none.
fn lock(repo: &Repo) -> Result<Option<&Lock>> {
    if repo.lock().is_none() && has_lock(repo) {
        // This says what is wrong with it.
        repo.lock_status(false)?;
    }
    Ok(repo.lock())
}
/// The files that are data: those that are tracked, and those of the lock.
fn data(repo: &Repo) -> BTreeSet<String> {
    let mut all: BTreeSet<String> = repo.tracked().into_iter().collect();
    all.extend(
        repo.lock()
            .into_iter()
            .flat_map(|l| l.files.keys().cloned()),
    );
    all.retain(|path| !of_git(path));
    all
}
/// With a lock, a new file that neither program tracks can be an output
/// that a script meant to save. Leave out code in Git and both ignore lists.
pub fn untracked(repo: &Repo) -> Result<Vec<String>> {
    // Git's --exclude-per-directory would replace .gitignore.
    let args = [
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard",
        "--exclude=.dvn/",
    ];
    let out = match asked(repo.root(), &args) {
        Err(e) if e.name == "git-not-found" || e.name == "not-a-repository" => {
            return Ok(Vec::new());
        }
        out => out?,
    };
    let tracked = data(repo);
    let mut ignores = dvn_core::Ignores::new(repo.root());
    let files = out
        .split(|&b| b == 0)
        .filter_map(|name| str::from_utf8(name).ok());
    let files = files.filter(|&p| {
        !p.is_empty()
            && !p.ends_with('/')
            && !of_git(p)
            && !tracked.contains(p)
            && repo.path(repo.root(), p).is_ok()
            && !ignores.ignored(p, false)
    });
    Ok(files.map(String::from).collect())
}
/// Let Git ignore the data files. Lines are only added. Returns the files that are new
/// there.
pub fn ignore(repo: &Repo) -> Result<Vec<String>> {
    list_in(&repo.root().join(".gitignore"), "", data(repo))
}
/// The same in the list of this clone, which does not change with the branch. Otherwise a
/// file that stays on the disk would be added to Git where `.gitignore` does not name it.
pub fn exclude(repo: &Repo) -> Result<Vec<String>> {
    match excluded(repo.root())? {
        Some((path, prefix)) => {
            if let Some(folder) = path.parent() {
                fs::create_dir_all(folder)?
            }
            list_in(&path, &prefix, data(repo))
        }
        None => Ok(Vec::new()),
    }
}
/// The same for data that a lock brings.
pub fn keep_out(repo: &Repo) -> Result<()> {
    match has_lock(repo) {
        true => exclude(repo).map(|_| ()),
        false => Ok(()),
    }
}
// ---- Who commits ----

/// `Name <email>` as two parts. Without the brackets all of it is the name.
fn named(text: &str) -> (Option<String>, Option<String>) {
    let text = text.trim();
    let (name, email) = match text.strip_suffix('>').and_then(|t| t.rsplit_once('<')) {
        Some((name, email)) => (name.trim(), email.trim()),
        None => (text, ""),
    };
    let some = |text: &str| (!text.is_empty()).then(|| text.to_string());
    (some(name), some(email))
}
/// The name and the address that `dvn config` set, if any.
type Own = (Option<String>, Option<String>);
/// Who makes a commit here, so that the history of the data names the same person as the
/// history of the code. First what `DVN_AUTHOR` says, as `Name <email>`, or nobody if it
/// is empty. Then the variables of Git, then what `dvn config` set for this repository,
/// and then the name and the address in the configuration of Git, of this clone or of the
/// user. Without any of them, nobody.
fn author(folder: &Path, own: Own) -> (Option<String>, Option<String>) {
    if let Ok(text) = env::var("DVN_AUTHOR") {
        return named(&text);
    }
    let var = |name: &str| env::var(name).ok().filter(|text| !text.trim().is_empty());
    // After the variables comes what `dvn config` set for this repository.
    let (mut name, mut email) = (
        var("GIT_AUTHOR_NAME").or(own.0),
        var("GIT_AUTHOR_EMAIL").or(own.1),
    );
    if name.is_none() || email.is_none() {
        let out = git(folder, &["config", "--get-regexp", "^user\\.(name|email)$"]);
        // The last one counts, as for Git: that of the clone comes after that of the user.
        let out = out.map(|out| out.stdout).unwrap_or_default();
        let text = String::from_utf8_lossy(&out);
        let last = |key: &str| {
            let mut all = text.lines().filter_map(|line| line.split_once(' '));
            let found = all.rfind(|(name, _)| name.eq_ignore_ascii_case(key));
            found.map(|(_, text)| text.to_string())
        };
        name = name.or_else(|| last("user.name"));
        email = email.or_else(|| last("user.email"));
    }
    // An address alone names nobody, for Git as well.
    match name {
        Some(name) => (Some(name), email),
        None => (None, None),
    }
}
/// What a commit made here says beside its message: who made it, and where the folder is
/// in a repository of Git, the commit of the code that is checked out, which is the code
/// that the data was made with if it was committed first.
pub fn notes(folder: &Path, own: Own) -> BTreeMap<String, String> {
    let mut notes = BTreeMap::new();
    let code = || {
        let code = git(folder, &["rev-parse", "--verify", "-q", "HEAD^{commit}"]).ok();
        code.filter(|out| out.status.success()).and_then(|out| {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let hash = text.len() >= 40 && text.bytes().all(|b| b.is_ascii_hexdigit());
            hash.then_some(text)
        })
    };
    // Git is asked two things, at once.
    let ((name, email), code) = std::thread::scope(|scope| {
        let code = scope.spawn(code);
        (author(folder, own), code.join().unwrap_or(None))
    });
    for (name, text) in [("author", name), ("email", email), ("code", code)] {
        if let Some(text) = text {
            notes.insert(name.to_string(), text);
        }
    }
    notes
}
/// The same, found out beside whatever comes next, and given when a commit is made: asking
/// Git takes as long as a small commit does.
pub fn notes_later(repo: &mut Repo) {
    let folder = repo.root().to_path_buf();
    let own = repo.author();
    let found = std::thread::spawn(move || notes(&folder, own));
    repo.set_notes_later(Box::new(move || found.join().unwrap_or_default()))
}
/// Follow the lock through Git, including a merge that Git made without
/// running dvn. A change still in the index has its own data commit.
pub fn history(repo: &mut Repo, branch: bool) -> Result<()> {
    let Some(lock) = repo.lock().cloned() else {
        return Ok(());
    };
    if branch {
        let name = git(repo.root(), &["symbolic-ref", "-q", "HEAD"])
            .ok()
            .filter(|out| out.status.success())
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .and_then(|name| name.trim().strip_prefix("refs/heads/").map(String::from));
        repo.git_branch(name);
    }
    match merged(repo, "HEAD", &lock) {
        Ok(Some(id)) => repo.git_merged(&id)?,
        Ok(None) => {}
        Err(e) if e.name == "not-held" => repo.missing_parent(),
        Err(e) => return Err(e),
    }
    Ok(())
}

struct Merge {
    parents: Vec<String>,
    time: i64,
    notes: BTreeMap<String, String>,
    message: String,
}

/// Read the actual parents, in order. A resolution may have taken one
/// side whole. In that case Git still has a merge, even though the lock
/// has exactly the bytes it had on one side.
fn merge_at(
    repo: &Repo,
    rev: &str,
    lock: &Lock,
    batch: &mut Option<Batch>,
) -> Result<Option<Merge>> {
    let Ok(out) = asked(
        repo.root(),
        &[
            "log",
            "--no-show-signature",
            "--no-notes",
            "--no-color",
            "--no-decorate",
            "--encoding=UTF-8",
            "--full-history",
            "-1",
            "--format=%H%x00%P%x00%at%x00%an%x00%ae%x00%B",
            rev,
            "--",
            Lock::NAME,
        ],
    ) else {
        return Ok(None);
    };
    let text = String::from_utf8_lossy(&out);
    let mut fields = text.splitn(6, '\0');
    let code = fields.next().unwrap_or_default();
    let parents: Vec<_> = fields
        .next()
        .unwrap_or_default()
        .split_whitespace()
        .map(String::from)
        .collect();
    // Git may even have committed conflict markers. A valid working
    // lock restored from one side must remain usable in that case.
    if parents.len() < 2 {
        return Ok(None);
    }
    if batch.is_none() {
        *batch = Some(Batch::new(repo.root())?);
    }
    if batch.as_mut().unwrap().lock(code).ok().flatten().as_ref() != Some(lock) {
        return Ok(None);
    }
    let time = fields
        .next()
        .and_then(|s| s.parse::<i64>().ok())
        // Git gives Unix seconds. A dvn commit keeps nanoseconds.
        .and_then(|seconds| seconds.checked_mul(1_000_000_000))
        .ok_or_else(|| failed("the time of a Git merge is outside the supported range"))?;
    let mut notes = BTreeMap::new();
    notes.insert("code".into(), code.to_string());
    for name in ["author", "email"] {
        let value = fields.next().unwrap_or_default().trim();
        if !value.is_empty() {
            notes.insert(name.to_string(), value.to_string());
        }
    }
    let message = fields.next().unwrap_or_default().trim_end().to_string();
    Ok(Some(Merge {
        parents,
        time,
        notes,
        message,
    }))
}

/// Resolve nested merges from the leaves up. Each Git parent needs
/// looking up once, even if several branches lead to it.
fn merged(repo: &mut Repo, rev: &str, lock: &Lock) -> Result<Option<String>> {
    let mut batch = None;
    let Some(merge) = merge_at(repo, rev, lock, &mut batch)? else {
        return Ok(None);
    };
    let mut open = vec![(rev.to_string(), lock.clone(), merge)];
    let mut seen = BTreeMap::<String, Option<Lock>>::new();
    while let Some((_, _, merge)) = open.last() {
        if let Some(parent) = merge.parents.iter().find(|id| !seen.contains_key(*id)) {
            let Some(side) = batch.as_mut().unwrap().lock(parent)? else {
                seen.insert(parent.clone(), None);
                continue;
            };
            match merge_at(repo, parent, &side, &mut batch)? {
                Some(next) => open.push((parent.clone(), side, next)),
                None => {
                    let has_data = !side.files.is_empty() || side.commit.is_some();
                    seen.insert(parent.clone(), has_data.then_some(side));
                }
            }
            continue;
        }
        let (rev, mut lock, merge) = open.pop().unwrap();
        let sides: Vec<_> = merge
            .parents
            .iter()
            .filter_map(|id| seen[id].as_ref())
            .collect();
        let id = repo.git_merge(&lock, &sides, merge.time, merge.message, merge.notes)?;
        // Older Git merges have only file IDs. There is no shared
        // parent to fetch until somebody records the first data tip.
        if id.is_none() && sides.len() > 1 && sides.iter().any(|side| side.commit.is_some()) {
            return Err(Error::invalid(format!(
                "the data history of the Git merge at {rev} is not here"
            ))
            .named("not-held")
            .next("bring the history", "dvn fetch"));
        }
        if open.is_empty() {
            return Ok(id);
        }
        lock.commit = id;
        seen.insert(rev, Some(lock));
    }
    Ok(None)
}

/// Say once that a repository from before the notes has them now.
pub fn upgraded(repo: &Repo, json: bool) {
    if repo.upgraded() && !json {
        let line =
            "this repository now says who commits. An dvn up to 0.3.0 does not open it any more";
        crate::tell(|paint| paint.soft(line) + "\n")
    }
    if repo.branched() && !json {
        let line = "this repository now has more than the branch main. dvn 0.5.0 and before do not open it while it has";
        crate::tell(|paint| paint.soft(line) + "\n")
    }
}

// ---- The next commit of Git ----

/// Whether a `.gitignore` differs from the one that Git has only by lines of dvn: no line
/// is gone, and every new one is for a data file.
fn only_ours(had: &[u8], now: &[u8], ours: &BTreeSet<Vec<u8>>) -> bool {
    let had = lines(had);
    let mut left = had.iter().map(|line| bare(line)).peekable();
    for line in lines(now) {
        let line = bare(line);
        if left.peek() == Some(&line) {
            left.next();
        } else if !(line.is_empty() || line == HEADER.as_bytes() || ours.contains(line)) {
            return false;
        }
    }
    left.next().is_none()
}
fn staged(repo: &Repo) -> Result<Vec<String>> {
    let root = repo.root();
    if !has_lock(repo) || !root.ancestors().any(|dir| dir.join(".git").exists()) {
        return Ok(Vec::new());
    }
    let ignore = ".gitignore";
    let mut status = command(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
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
    let mut add = Vec::new();
    // Each entry has the state in the index, the state of the file, a space and the path. A
    // file that Git ignores is not listed.
    for entry in out.stdout.split(|b| *b == 0) {
        let [index, file, b' ', path @ ..] = entry else {
            continue;
        };
        let name = path.rsplit(|b| *b == b'/').next().unwrap_or(path);
        if name == Lock::NAME.as_bytes() && *file != b' ' {
            add.insert(0, Lock::NAME)
        }
        let new = (*index, *file) == (b'?', b'?');
        let changed = *file == b'M' && b" MA".contains(index);
        if name == ignore.as_bytes() && (new || changed) {
            let had = match new {
                true => Vec::new(),
                false => asked(root, &["show", &format!(":./{ignore}")])?,
            };
            let now = read(&root.join(ignore))?.unwrap_or_default();
            let ours = data(repo)
                .into_iter()
                .map(|path| pattern(&path).into_bytes());
            if only_ours(&had, &now, &ours.collect()) {
                add.push(ignore)
            }
        }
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

// ---- What the branches of Git name ----

/// The locks at the tips of the branches and tags of Git, each with the name of the branch
/// or tag. `dvn forget` says which of them name what it takes away.
pub fn tips(repo: &Repo) -> Result<Vec<(String, Lock)>> {
    let root = repo.root();
    let Some(_) = excluded(root)? else {
        return Ok(Vec::new());
    };
    let format = "--format=%(objectname) %(refname) %(refname:short)";
    let refs = asked(
        root,
        &[
            "for-each-ref",
            format,
            "refs/heads",
            "refs/tags",
            "refs/remotes",
        ],
    )?;
    let refs = String::from_utf8_lossy(&refs).into_owned();
    // `origin/HEAD` is another name for a branch that is listed anyway.
    let refs: Vec<_> = refs
        .lines()
        .filter_map(|line| {
            let (id, names) = line.split_once(' ')?;
            let (full, short) = names.split_once(' ')?;
            (!full.ends_with("/HEAD")).then_some((id, short))
        })
        .collect();
    if refs.is_empty() {
        return Ok(Vec::new());
    }
    let mut batch = Batch::new(root)?;
    let mut known = BTreeMap::new();
    let mut found = Vec::new();
    let merges = repo.git_merge_ids().unwrap_or_default();
    let mut changes = BTreeMap::new();
    for (rev, short) in refs {
        let Some((id, bytes)) = batch.blob(rev)? else {
            continue;
        };
        let lock = known
            .entry(id)
            .or_insert_with(|| parse_lock(&bytes, rev).ok());
        if let Some(lock) = lock {
            let mut lock = lock.clone();
            // Only ask Git when a merge has these files. Several refs
            // often point at the same commit, possibly after code edits.
            if !merges.is_empty()
                && let Ok(data) = lock.data_id()
                && let Some(candidates) = merges.get(&data)
            {
                let code = changes.entry(rev).or_insert_with(|| {
                    let args = ["rev-list", "-1", "--full-history", rev, "--", Lock::NAME];
                    let bytes = asked(root, &args).unwrap_or_default();
                    String::from_utf8_lossy(&bytes).trim().to_string()
                });
                if let Some(id) = candidates.get(code) {
                    lock.commit = Some(id.clone());
                }
            }
            found.push((short.to_string(), lock))
        }
    }
    Ok(found)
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
    if !root.ancestors().any(|dir| dir.join(".git").exists()) {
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

// ---- Keeping Git away from the history ----

/// The folder beside Git's own that `.dvn/.git` points to.
const SHELTER: &str = "dvn";
/// Starts the line of `info/exclude` for the history.
const SHELTERED: &str = "# The history of dvn, which Git leaves alone";
/// What that folder says about itself. Git refuses to work in a repository with an
/// extension that it does not know, and so do the programs that ask Git.
const SHELTER_CONFIG: &str =
    "# Written by dvn. This is no repository of Git. The file .dvn/.git points here, so that Git
# takes the folder .dvn for a repository of its own. git clean and git stash leave such a
# folder alone, and with it the history of the data.
[core]
\trepositoryformatversion = 1
[extensions]
\tdvn = true
";

/// Where the file `.git` in this folder points, if that is what Git takes for a repository.
fn shelter_of(db: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(db.join(".git")).ok()?;
    let to = db.join(text.strip_prefix("gitdir: ")?.trim_end());
    let whole =
        to.join("HEAD").is_file() && to.join("objects").is_dir() && to.join("refs").is_dir();
    whole.then_some(to)
}
/// Let `git clean -x` and `git stash --all` leave the history in `.dvn` alone. Git keeps
/// its hands off a folder inside a working tree that is a repository of its own, so `.dvn`
/// gets what marks one: a file `.git` that points to a folder beside Git's own. Because
/// that folder is in Git's, the mark does not outlive the Git repository, and neither does
/// the line that makes Git ignore `.dvn` from then on, which it cannot look into any more.
///
/// Where all of that is in place, this reads one small file and looks at three names. Git
/// is asked only where something is missing, and nothing is done outside a working tree.
pub fn shelter(root: &Path) -> Result<()> {
    let db = root.join(".dvn");
    if shelter_of(&db).is_some() || !root.ancestors().any(|dir| dir.join(".git").exists()) {
        return Ok(());
    }
    let exclude = ["--git-path", "info/exclude"];
    let args = [
        &["rev-parse", "--show-prefix"][..],
        &exclude,
        &["--git-path", SHELTER],
    ]
    .concat();
    let out = match git(root, &args) {
        Err(e) if e.name == "git-not-found" => return Ok(()),
        out => out?,
    };
    if !out.status.success() {
        return Err(refused(root, &out));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let all: Vec<&str> = text.lines().collect();
    let [prefix, exclude, shelter] = all[..] else {
        return Err(failed("git: rev-parse gave no paths"));
    };
    // First the line: without it, `git add` stops at a repository that has no commit.
    let exclude = root.join(exclude);
    let line = pattern(&format!("{prefix}.dvn")) + "/";
    let old = read(&exclude)?.unwrap_or_default();
    let all = lines(&old);
    if !all.iter().any(|known| bare(known) == line.as_bytes()) {
        // Beside the lines for other folders of this Git repository, if there are any.
        let header = all
            .iter()
            .rposition(|line| bare(line) == SHELTERED.as_bytes());
        let (at, added) = match header {
            Some(header) => {
                let block = all[header + 1..].iter();
                let lines = block.take_while(|line| line.starts_with(b"/")).count();
                (header + 1 + lines, vec![line])
            }
            None => {
                let apart = all.last().is_some_and(|line| !bare(line).is_empty());
                let blank = apart.then(String::new);
                let added = blank.into_iter().chain([SHELTERED.to_string(), line]);
                (all.len(), added.collect())
            }
        };
        if let Some(folder) = exclude.parent() {
            fs::create_dir_all(folder)?
        }
        write(&exclude, &insert(&old, at, &added), false)?
    }
    // Then the folder, of which HEAD comes last, and then what points to it.
    let folder = root.join(shelter);
    fs::create_dir_all(folder.join("objects"))?;
    fs::create_dir_all(folder.join("refs"))?;
    write(&folder.join("config"), SHELTER_CONFIG.as_bytes(), false)?;
    write(&folder.join("HEAD"), b"ref: refs/heads/none\n", false)?;
    // Git names the folder from here or in full. A path from here still holds when the
    // project is moved.
    let to = match Path::new(shelter).is_absolute() {
        true => shelter.to_string(),
        false => format!("../{shelter}"),
    };
    write(
        &db.join(".git"),
        format!("gitdir: {to}\n").as_bytes(),
        false,
    )
}
/// The same where it is not what was asked for: a failure is worth a warning at most.
pub fn shelter_or_warn(root: &Path, json: bool) {
    if let Err(mut e) = shelter(root) {
        e.message = format!(
            "git clean -x would delete .dvn with the history of the data: {}",
            e.message
        );
        warn(&e.named("history-at-risk"), json)
    }
}
/// Whether this folder is in a working tree of Git, as far as its folders say.
pub fn around(folder: &Path) -> bool {
    folder.ancestors().any(|dir| dir.join(".git").exists())
}
/// Whether this folder is in a working tree that `git worktree add` made.
pub fn linked(folder: &Path) -> bool {
    let mut all = folder.ancestors().map(|dir| dir.join(".git"));
    let file = all.find(|path| path.exists()).filter(|path| path.is_file());
    let text = file.and_then(|path| fs::read_to_string(path).ok());
    text.is_some_and(|text| text.replace('\\', "/").contains("/worktrees/"))
}
/// That list, and how it names this folder.
fn excluded(root: &Path) -> Result<Option<(PathBuf, String)>> {
    if !root.ancestors().any(|dir| dir.join(".git").exists()) {
        return Ok(None);
    }
    let args = ["rev-parse", "--show-prefix", "--git-path", "info/exclude"];
    let out = match git(root, &args) {
        // A lock is of use without Git as well.
        Err(e) if e.name == "git-not-found" => return Ok(None),
        out => out?,
    };
    if !out.status.success() {
        return Err(refused(root, &out));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let all: Vec<&str> = text.lines().collect();
    Ok(match all[..] {
        [prefix, path] => Some((root.join(path), prefix.into())),
        _ => None,
    })
}
/// Take files out of that list which dvn does not track any more.
pub fn include(repo: &Repo, files: &[String]) -> Result<()> {
    if !has_lock(repo) {
        return Ok(());
    }
    let Some((path, prefix)) = excluded(repo.root())? else {
        return Ok(());
    };
    let old = read(&path)?.unwrap_or_default();
    let names = files.iter().map(|file| pattern(&(prefix.clone() + file)));
    let names: BTreeSet<Vec<u8>> = names.map(String::into_bytes).collect();
    let mut left = lines(&old);
    left.retain(|line| !names.contains(bare(line)));
    match left.concat() {
        left if left == old => Ok(()),
        left => write(&path, &left, false),
    }
}
/// Take back all of dvn's lines for this folder there.
fn drop_excluded(root: &Path) -> Result<Mark> {
    let Some((path, prefix)) = excluded(root)? else {
        return Ok(Mark::Unchanged);
    };
    let old = read(&path)?.unwrap_or_default();
    let start = pattern(&prefix).into_bytes();
    let mut block = false;
    let mut left = lines(&old);
    left.retain(|line| {
        block = bare(line) == HEADER.as_bytes() || block && line.starts_with(b"/");
        !(block && line.starts_with(&start))
    });
    match left.concat() {
        left if left == old => Ok(Mark::Unchanged),
        left => write(&path, &left, false).map(|()| Mark::Written),
    }
}
/// Add lines for these files, whose names follow `prefix` there.
fn list_in(path: &Path, prefix: &str, files: BTreeSet<String>) -> Result<Vec<String>> {
    let old = read(path)?.unwrap_or_default();
    let all = lines(&old);
    let known: BTreeSet<&[u8]> = all.iter().map(|line| bare(line)).collect();
    let line = |file: &String| pattern(&(prefix.to_string() + file));
    let mut new: Vec<String> = files.into_iter().collect();
    new.retain(|file| !known.contains(line(file).as_bytes()));
    if new.is_empty() {
        return Ok(new);
    }
    let mut added: Vec<String> = new.iter().map(line).collect();
    let header = all.iter().rposition(|line| bare(line) == HEADER.as_bytes());
    let at = match header {
        Some(header) => {
            let block = all[header + 1..].iter();
            header + 1 + block.take_while(|line| line.starts_with(b"/")).count()
        }
        None => {
            added.insert(0, HEADER.into());
            if all.last().is_some_and(|line| !bare(line).is_empty()) {
                added.insert(0, String::new())
            }
            all.len()
        }
    };
    write(path, &insert(&old, at, &added), false)?;
    Ok(new)
}
/// The same after a command that did its work. A failure is only worth a warning then.
pub fn keep_ignored(repo: &Repo, json: bool) -> Vec<String> {
    if !has_lock(repo) {
        return Vec::new();
    }
    let done = ignore(repo).and_then(|new| exclude(repo).map(|_| new));
    done.unwrap_or_else(|mut e| {
        e.message = format!("Git may not ignore all data files yet: {}", e.message);
        warn(&e, json);
        Vec::new()
    })
}
pub fn warn(e: &Error, json: bool) {
    match json {
        true => eprintln!("{}", e.warning_json()),
        false => crate::tell(|paint| e.warning_painted(paint)),
    }
}
/// Whether a line gives a file all that this line of dvn does, whatever else it says.
fn gives(line: &[u8], wanted: &str) -> bool {
    let text = String::from_utf8_lossy(bare(line));
    let mut words = text.split_whitespace();
    let name = words.next().unwrap_or_default();
    let has: BTreeSet<&str> = words.collect();
    let mut wanted = wanted.split(' ');
    wanted.next() == Some(name.trim_start_matches('/'))
        && wanted.filter(|w| w.contains('=')).all(|w| has.contains(w))
}
fn add_attributes(root: &Path) -> Result<Mark> {
    let path = root.join(".gitattributes");
    let old = read(&path)?.unwrap_or_default();
    let all = lines(&old);
    let there = |wanted: &str| all.iter().any(|line| gives(line, wanted));
    let new = ATTRIBUTES.iter().filter(|wanted| !there(wanted));
    let new: Vec<String> = new.map(|line| line.to_string()).collect();
    if new.is_empty() {
        return Ok(Mark::Unchanged);
    }
    write(&path, &insert(&old, all.len(), &new), false)?;
    Ok(Mark::Written)
}
fn drop_attributes(root: &Path) -> Result<Mark> {
    let path = root.join(".gitattributes");
    let Some(old) = read(&path)? else {
        return Ok(Mark::Unchanged);
    };
    let mut all = lines(&old);
    let before = all.len();
    all.retain(|line| !ATTRIBUTES.iter().any(|ours| bare(line) == ours.as_bytes()));
    if all.len() == before {
        return Ok(Mark::Unchanged);
    }
    let left = all.concat();
    if left.trim_ascii().is_empty() {
        fs::remove_file(&path)?;
        return Ok(Mark::Removed);
    }
    write(&path, &left, false)?;
    Ok(Mark::Written)
}
// ---- Hooks and the setting ----

/// Where the folder of dvn is in the working tree of Git.
struct Place {
    root: PathBuf,
    /// From the top of the working tree, with `/`, or `.` for the top itself. Every working
    /// tree of a repository shares the hooks, so they cannot hold a full path.
    folder: String,
    /// The folder of the hooks as Git gives it, and whether it belongs to this repository.
    /// It may be one for all repositories of the user.
    hooks: String,
    own: bool,
}
impl Place {
    fn find(root: &Path) -> Result<Self> {
        let out = asked(
            root,
            &[
                "rev-parse",
                "--show-toplevel",
                "--show-prefix",
                "--git-common-dir",
                "--git-path",
                "hooks",
            ],
        )?;
        let odd = || {
            failed("the path of this folder has characters that dvn cannot write into a hook")
                .named("unsupported-path")
        };
        let text = String::from_utf8(out).map_err(|_| odd())?;
        let all: Vec<&str> = text.lines().collect();
        let [top, prefix, common, hooks] = all[..] else {
            return Err(odd());
        };
        let inside = |folder: &str| {
            let (Some(hooks), Some(folder)) = (full(&root.join(hooks)), full(&root.join(folder)))
            else {
                return false;
            };
            hooks.starts_with(folder)
        };
        Ok(Self {
            root: root.into(),
            folder: match prefix.trim_end_matches('/') {
                "" => ".".into(),
                // It must not look like an option.
                name if name.starts_with('-') => format!("./{name}"),
                name => name.into(),
            },
            own: inside(common) || inside(top),
            hooks: hooks.trim_end_matches('/').into(),
        })
    }
    fn hook(&self, name: &str) -> (String, PathBuf) {
        let shown = format!("{}/{name}", self.hooks);
        let path = self.root.join(&shown);
        (shown, path)
    }
    /// A hook that is there. One behind a link or in another form is not looked into.
    fn read(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match read(&self.hook(name).1) {
            Err(e) if e.name == "not-a-file" || e.name == "unsupported" => Ok(Some(Vec::new())),
            // Some set the folder to /dev/null to have no hooks.
            Err(_) if !self.own => Ok(None),
            found => found,
        }
    }
    /// What a hook has to do. It also fits into a hook that stops at the first failure.
    fn call(&self, name: &str) -> String {
        // Git writes its index for many reasons. Only a first argument of 1 says that it
        // changed files of the working tree, and all else ends before dvn is looked for.
        let only = match name {
            INDEX => "[ \"$1\" = 1 ] && ",
            _ => "",
        };
        format!(
            "{only}command -v dvn >/dev/null 2>&1 && {}\"$@\" || true",
            self.start(name)
        )
    }
    fn start(&self, name: &str) -> String {
        format!("dvn git hook {name} {} ", quoted(&self.folder))
    }
}
/// A path without links, also if its last parts do not exist yet.
fn full(path: &Path) -> Option<PathBuf> {
    let there = path.ancestors().find(|dir| dir.exists())?;
    let rest = path.strip_prefix(there).ok()?;
    let plain = rest.components().all(|c| matches!(c, Component::Normal(_)));
    let there = there.canonicalize().ok().filter(|_| plain)?;
    Some(there.join(rest))
}
/// A word for sh, on every system: Git brings its own sh to Windows.
fn quoted(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "_-./".contains(c);
    match !text.is_empty() && text.chars().all(plain) {
        true => text.into(),
        false => format!("'{}'", text.replace('\'', "'\\''")),
    }
}
fn holds(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|part| part == text.as_bytes())
}
fn is_ours(bytes: &[u8]) -> bool {
    lines(bytes)
        .iter()
        .any(|line| bare(line) == HOOK_MARK.as_bytes())
}
fn add_hook(place: &Place, name: &str) -> Result<Mark> {
    let (_, path) = place.hook(name);
    let call = place.call(name);
    let Some(old) = place.read(name)? else {
        if !place.own {
            return Ok(Mark::Kept(call));
        }
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?
        }
        let text = format!("#!/bin/sh\n{HOOK_MARK}\n{call}\nexit 0\n");
        write(&path, text.as_bytes(), true)?;
        return Ok(Mark::Written);
    };
    if holds(&old, &place.start(name)) {
        return Ok(Mark::Unchanged);
    }
    if !place.own || !is_ours(&old) {
        return Ok(Mark::Kept(call));
    }
    // It is there for another folder with a repository of dvn.
    let all = lines(&old);
    let exit = all.iter().rposition(|line| bare(line) == b"exit 0");
    let at = exit.unwrap_or(all.len());
    write(&path, &insert(&old, at, &[call]), true)?;
    Ok(Mark::Written)
}
fn drop_hook(place: &Place, name: &str) -> Result<Mark> {
    let (_, path) = place.hook(name);
    let Some(old) = place.read(name)? else {
        return Ok(Mark::Unchanged);
    };
    let mut all = lines(&old);
    if !place.own || !is_ours(&old) {
        return Ok(match holds(&old, &place.start(name)) {
            true => Mark::Kept(place.call(name)),
            false => Mark::Unchanged,
        });
    }
    let start = place.start(name);
    all.retain(|line| !holds(line, &start));
    let idle = |line: &&[u8]| {
        let line = bare(line).trim_ascii();
        line.is_empty() || line == b"#!/bin/sh" || line == b"exit 0" || line == HOOK_MARK.as_bytes()
    };
    if all.iter().all(idle) {
        fs::remove_file(&path)?;
        return Ok(Mark::Removed);
    }
    let left = all.concat();
    if left == old {
        return Ok(Mark::Unchanged);
    }
    write(&path, &left, true)?;
    Ok(Mark::Written)
}
fn setting(root: &Path, name: &str) -> Result<Vec<String>> {
    let out = git(root, &["config", "--local", "--get-all", name])?;
    match out.status.code() {
        Some(0) => Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(String::from)
            .collect()),
        Some(1) => Ok(Vec::new()),
        _ => Err(refused(root, &out)),
    }
}
fn add_setting(root: &Path, (name, value, mark): (&str, &str, &str)) -> Result<Mark> {
    let old = setting(root, name)?;
    if old == [value] {
        return Ok(Mark::Unchanged);
    }
    if old.iter().any(|value| !value.contains(mark)) {
        return Ok(Mark::Kept(value.into()));
    }
    asked(root, &["config", "--local", "--replace-all", name, value])?;
    Ok(Mark::Written)
}
fn drop_setting(place: &Place, name: &str, mark: &str) -> Result<Mark> {
    let old = setting(&place.root, name)?;
    let ours = old.iter().all(|value| value.contains(mark));
    // Another folder of this Git repository may still use it, which its hooks show.
    let used = HOOKS.iter().any(|name| {
        let found = place.read(name).ok().flatten().unwrap_or_default();
        let (any, this) = (format!("dvn git hook {name} "), place.start(name));
        let mut all = lines(&found).into_iter();
        all.any(|line| holds(line, &any) && !holds(line, &this))
    });
    if old.is_empty() || !ours || used {
        return Ok(Mark::Unchanged);
    }
    asked(&place.root, &["config", "--local", "--unset-all", name])?;
    Ok(Mark::Removed)
}

// ---- dvn git on and off ----

/// Start a repository of dvn for `dvn git on`, where there is none: beside the nearest lock
/// in this working tree of Git, which came with a clone, or else in this folder. Git is
/// asked first, so that nothing is made where it cannot be connected.
pub fn start(cwd: &Path, json: bool) -> Result<Option<PathBuf>> {
    if cwd.ancestors().any(|dir| dir.join(".dvn").is_dir()) {
        return Ok(None);
    }
    Place::find(cwd)?;
    let up = asked(cwd, &["rev-parse", "--show-cdup"])?;
    let up = String::from_utf8_lossy(&up).matches("..").count();
    let mut inside = cwd.ancestors().take(up + 1);
    let place = inside.find(|dir| dir.join(Lock::NAME).is_file());
    let place = place.unwrap_or(cwd);
    Repo::init_with_storage(place, Profile::Gear, true)?;
    shelter_or_warn(place, json);
    Ok(Some(place.to_path_buf()))
}
/// In a clone, the lock came with the code and the data from elsewhere. Take every file
/// that is what the lock names into the history, in a commit, so that nothing is left to
/// do by hand. Returns these files, and how many files are not what the lock names.
fn adopt(repo: &mut Repo, json: bool) -> Result<(Vec<String>, u64)> {
    let Some(lock) = lock(repo)?.cloned() else {
        return Ok((Vec::new(), 0));
    };
    let named = |file: &dvn_core::LockedFile| lock.files.contains_key(&file.path);
    // Even where a commit holds the file, report a working copy that differs.
    let all = repo.lock_status(true)?;
    let same = |file: &&dvn_core::LockedFile| file.state == LockState::Same;
    let taken = all.iter().filter(|file| named(file) && !file.held);
    let taken: Vec<String> = taken.filter(same).map(|file| file.path.clone()).collect();
    let apart = all.iter().filter(|file| !same(file)).count() as u64;
    if !taken.is_empty() {
        if !json {
            let line = format!(
                "taking over {} that {} names",
                answer::files(taken.len() as u64),
                Lock::NAME
            );
            crate::tell(|paint| paint.soft(&line) + "\n")
        }
        repo.track(&taken, true)?;
        notes_later(repo);
        let message = format!("Take over the data that {} names", Lock::NAME);
        repo.commit_files(&message, &taken, |_| std::ops::ControlFlow::Continue(()))?;
        upgraded(repo, json);
    }
    Ok((taken, apart))
}

/// Connect the repository with the Git repository around it.
///
/// `tables` says whether the lock keeps the IDs of tables from now on, if that is to change.
pub fn on(repo: &mut Repo, cwd: &Path, tables: Option<bool>, json: bool) -> Result<Connected> {
    let root = repo.root().to_path_buf();
    let place = Place::find(&root)?;
    // What cannot be changed is found out before anything is.
    read(&root.join(".gitignore"))?;
    read(&root.join(".gitattributes"))?;
    let first = repo.start_lock()?;
    let first = match tables {
        Some(tables) => repo.lock_tables(tables)? || first,
        None => first,
    };
    let mark = |written| match written {
        true => Mark::Written,
        false => Mark::Unchanged,
    };
    let mut done = Connected::new(true);
    done.file(Lock::NAME, mark(first));
    done.ignored = ignore(repo)?;
    done.file(".gitignore", mark(!done.ignored.is_empty()));
    done.file(".gitattributes", add_attributes(&root)?);
    for name in HOOKS {
        done.file(&place.hook(name).0, add_hook(&place, name)?)
    }
    done.file(".git/info/exclude", mark(!exclude(repo)?.is_empty()));
    for one in SETTINGS {
        done.settings.push((one.0, add_setting(&root, one)?))
    }
    done.first = first;
    done.outside = !place.own;
    let listed = listed(&root)?;
    let data = data(repo);
    done.in_history = in_history(&root, &data)?;
    done.in_git = data.into_iter().filter(|p| listed.contains(p)).collect();
    let mut look = vec!["ls-files", "-z", "-m", "-o", "--exclude-standard", "--"];
    look.extend([Lock::NAME, ".gitignore", ".gitattributes"]);
    let add: Vec<String> = names(&asked(&root, &look)?).into_iter().collect();
    done.next = leave(&root, cwd, &done.in_git);
    let ignored = git(&root, &["check-ignore", "-q", "--", Lock::NAME])?;
    if !listed.contains(Lock::NAME) && ignored.status.success() {
        done.next.push((
            "add the lock, which Git ignores",
            "git add -f dvn.lock".into(),
        ))
    }
    if !add.is_empty() {
        done.next
            .push(("let Git have them", format!("git add {}", add.join(" "))))
    }
    let (taken, apart) = adopt(repo, json)?;
    done.taken = taken;
    if apart != 0 && !first {
        // Another clone wrote the lock.
        done.next.push((
            "see which files are not what the lock names",
            "dvn status --lock".into(),
        ))
    }
    if cwd != root && !done.next.is_empty() && done.in_git.is_empty() {
        done.next.insert(0, go(&root))
    }
    Ok(done)
}
fn go(root: &Path) -> (&'static str, String) {
    let root = dvn_core::word(&root.display().to_string());
    ("first go to", format!("cd {root}"))
}
/// How Git stops tracking these files, which stay on the disk.
fn leave(root: &Path, cwd: &Path, files: &[String]) -> Vec<(&'static str, String)> {
    if files.is_empty() {
        return Vec::new();
    }
    // Without this, Git takes [ for the start of a pattern.
    let word = |path: &String| match path.contains('[') {
        true => dvn_core::word(&format!(":(literal){path}")),
        false => dvn_core::word(path),
    };
    let names: Vec<String> = files.iter().take(answer::WORDS).map(word).collect();
    let command = format!("git rm --cached -- {}", names.join(" "));
    let first = (cwd != root).then(|| go(root));
    let step = ("leave the data to dvn", command);
    first.into_iter().chain([step]).collect()
}
/// Which of the files that `add` found it is to track. In a folder, what belongs to Git
/// stays with Git: dvn would hide a script from it.
pub fn choose(
    repo: &Repo,
    cwd: &Path,
    asked: &[String],
    files: Vec<String>,
) -> Result<(Vec<String>, Shared)> {
    let mut shared = Shared::default();
    if !has_lock(repo) {
        return Ok((files, shared));
    }
    let root = repo.root();
    let single = asked.iter().filter(|name| !cwd.join(name).is_dir());
    let single: BTreeSet<String> = single
        .filter_map(|name| repo.path(cwd, name).ok())
        .collect();
    // A lock is of use without Git as well.
    let in_git = match root.ancestors().any(|dir| dir.join(".git").exists()) {
        true => listed(root)?,
        false => BTreeSet::new(),
    };
    let tracked: BTreeSet<String> = repo.tracked().into_iter().collect();
    let mut chosen = Vec::new();
    for path in files {
        let gits = in_git.contains(&path);
        if single.contains(&path) {
            if gits {
                shared.both.push(path.clone())
            }
        } else if (gits || of_git(&path)) && !tracked.contains(&path) {
            shared.skipped.push(path);
            continue;
        }
        chosen.push(path)
    }
    shared.next = leave(root, cwd, &shared.both);
    Ok((chosen, shared))
}
/// Take back what `on` did, but for the lock and `.gitignore`. This works beside a lock
/// that cannot be read.
pub fn off(cwd: &Path) -> Result<Connected> {
    let root = cwd.ancestors().find(|dir| dir.join(".dvn").is_dir());
    let root = root.ok_or_else(|| {
        dvn_core::earlier_name(cwd).unwrap_or_else(|| {
            Error::invalid("this folder is in no repository of dvn").named("not-a-repository")
        })
    })?;
    let place = Place::find(root)?;
    let mut done = Connected::new(false);
    for name in HOOKS {
        done.file(&place.hook(name).0, drop_hook(&place, name)?)
    }
    done.file(".git/info/exclude", drop_excluded(root)?);
    let dropped = SETTINGS.map(|(name, _, mark)| (name, drop_setting(&place, name, mark)));
    for (name, mark) in dropped {
        done.settings.push((name, mark?))
    }
    done.file(".gitattributes", drop_attributes(root)?);
    done.first = root.join(Lock::NAME).exists();
    Ok(done)
}

// ---- What Git runs ----

fn open(folder: &Path, writable: bool, limits: Limits) -> Result<Repo> {
    let mut options = OpenOptions::default();
    options.writable = writable;
    options.limits = limits;
    options.wait = Some(WAIT);
    Repo::open_by(folder, &options)
}
/// Files that are not as the lock says, or that it names and dvn does not track. Sizes and
/// times are trusted.
fn wrong(repo: &Repo) -> Result<Vec<String>> {
    let Some(lock) = lock(repo)? else {
        return Ok(Vec::new());
    };
    let tracked: BTreeSet<String> = repo.tracked().into_iter().collect();
    let all = repo.lock_status(false)?.into_iter();
    let wrong = all.filter(|file| {
        let taken = tracked.contains(&file.path) || !lock.files.contains_key(&file.path);
        file.state != LockState::Same || !taken
    });
    Ok(wrong.map(|file| file.path).collect())
}
fn are(files: &[String]) -> String {
    match files {
        [one] => format!("{one} is"),
        _ => format!("{} are", answer::files(files.len() as u64)),
    }
}
/// Run by a hook of Git at the top of its working tree. It says at most one line, on
/// stderr, and never fails.
pub fn hooked(args: &[String], limits: Limits) {
    let [name, folder, rest @ ..] = args else {
        return;
    };
    let line = match name.as_str() {
        // The last argument is 0 if only files were restored.
        "post-checkout" if rest.get(2).is_some_and(|flag| flag == "1") => {
            follow(folder, rest[0].bytes().all(|b| b == b'0'), limits)
        }
        "post-merge" => follow(folder, false, limits),
        // At the end of a rebase, whose post-checkout came before the commits were applied.
        "post-rewrite" if rest.first().is_some_and(|by| by == "rebase") => {
            follow(folder, false, limits)
        }
        // In the middle of a merge that stopped, the lock may hold both sides. Git has said
        // so, and the error of every command of dvn says what to do.
        INDEX if rest.first().is_some_and(|flag| flag == "1") => {
            match follow(folder, false, limits) {
                Err(e) if e.name == "bad-lock" => Ok(None),
                done => done,
            }
        }
        "pre-commit" => look(folder, limits),
        _ => Ok(None),
    };
    let mut tone = Tone::Strong;
    let failed = line.is_err();
    let line = line.unwrap_or_else(|e| {
        tone = Tone::Care;
        let what = match e.name {
            "repository-busy" => "dvn checkout --lock",
            _ => "dvn status --lock",
        };
        Some(format!(
            "the data may not be as {} says: {}. {}",
            Lock::NAME,
            e.message,
            advice(folder, what)
        ))
    });
    if name != "pre-commit" && told(name, folder, line.as_deref().filter(|_| failed)) {
        return;
    }
    if let Some(line) = line {
        let line = dvn_core::visible(&line);
        crate::tell(|paint| format!("{} {line}\n", paint.head(tone, "dvn:")))
    }
}
/// Whether Git has heard this already. Where it changes working files, it first runs the
/// hook for its index and then the one for what it did, and both find the same: data that
/// cannot follow. The first notes what it said and for which lock, in the folder beside
/// Git's own, and the second says nothing if that is what it would say.
fn told(name: &str, folder: &str, failure: Option<&str>) -> bool {
    let Ok(Some(root)) = home(folder) else {
        return false;
    };
    let Some(note) = shelter_of(&root.join(".dvn")).map(|dir| dir.join("told")) else {
        return false;
    };
    let said = failure.map(|line| {
        let lock = fs::read(root.join(Lock::NAME)).unwrap_or_default();
        [line.as_bytes(), b"\n", &lock].concat()
    });
    match (name, said) {
        (INDEX, Some(said)) => {
            let _ = fs::write(&note, said);
            false
        }
        (_, said) => {
            let same = said.is_some() && fs::read(&note).ok() == said;
            let _ = fs::remove_file(&note);
            same
        }
    }
}
fn advice(folder: &str, command: &str) -> String {
    match folder {
        "." => format!("Run: {command}"),
        _ => format!("In {folder} run: {command}"),
    }
}
/// The folder of dvn, if this working tree has it. Another one of the same repository may
/// lie in the folder of the first, so nothing above is looked at.
fn home(folder: &str) -> Result<Option<PathBuf>> {
    let mut path = env::current_dir()?;
    for part in Path::new(folder).components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => path.push(name),
            // This leads out of the working tree.
            _ => return Ok(None),
        }
    }
    Ok(path.join(".dvn").is_dir().then_some(path))
}
/// Put back the data of the commit that Git switched to, if nothing gets lost.
fn follow(folder: &str, start: bool, limits: Limits) -> Result<Option<String>> {
    let Some(root) = home(folder)? else {
        // A new working tree of Git. Its data has to come from somewhere.
        let here = env::current_dir()?.join(folder).join(Lock::NAME).is_file();
        let what = "this working tree has no data and no repository of dvn yet";
        let next = advice(folder, "dvn status --lock");
        return Ok((start && here).then(|| format!("{what}. {next}")));
    };
    // Most often there is nothing to do, and others may read meanwhile.
    let repo = open(&root, false, limits)?;
    if lock(&repo)?.is_none() || wrong(&repo)?.is_empty() && repo.follows_lock()? {
        return Ok(None);
    }
    drop(repo);
    let mut repo = open(&root, true, limits)?;
    let listed = keep_out(&repo);
    let done = repo.checkout_lock(&[], false)?;
    listed?;
    let files: Vec<String> = done.files.into_iter().map(|(path, _)| path).collect();
    let line = format!("{} now as {} says", are(&files), Lock::NAME);
    Ok((!files.is_empty()).then_some(line))
}
/// Compare the data, the lock and what Git is about to commit.
fn look(folder: &str, limits: Limits) -> Result<Option<String>> {
    let Some(root) = home(folder)? else {
        return Ok(None);
    };
    let repo = open(&root, false, limits)?;
    let Some(lock) = lock(&repo)? else {
        return Ok(None);
    };
    // The worst comes first: data in Git stays there, and Git writes over the files with it.
    let args = [
        "diff",
        "--cached",
        "--name-only",
        "--diff-filter=A",
        "--no-renames",
        "-z",
    ];
    let mut command = Command::new("git");
    command.args(args);
    let prefix = match folder {
        "." => String::new(),
        _ => format!("{}/", folder.trim_start_matches("./")),
    };
    let added = names(&run(command)?.stdout);
    let data = data(&repo);
    let added = added.iter().filter_map(|path| path.strip_prefix(&prefix));
    let added: Vec<String> = added
        .filter(|path| data.contains(*path))
        .map(String::from)
        .collect();
    if !added.is_empty() {
        let (_, next) = leave(&root, &root, &added).remove(0);
        let line = format!(
            "this commit puts data into Git: {} tracked by dvn. {}",
            are(&added),
            advice(folder, &next)
        );
        return Ok(Some(line));
    }
    let files = wrong(&repo)?;
    if !files.is_empty() {
        let next = advice(folder, "dvn status --lock");
        let line = format!("{} not as {} says. {next}", are(&files), Lock::NAME);
        return Ok(Some(line));
    }
    let path = match folder {
        "." => Lock::NAME.to_string(),
        _ => format!("{}/{}", folder.trim_start_matches("./"), Lock::NAME),
    };
    // Git may commit from an index made for this commit, so its variables are kept.
    let mut command = Command::new("git");
    command.args(["cat-file", "blob", &format!(":0:{path}")]);
    let out = run(command)?;
    let staged = out.status.success().then_some(out.stdout);
    let staged = staged.and_then(|text| Lock::parse(&String::from_utf8(text).ok()?).ok());
    let same = staged.is_some_and(|staged| staged.to_string() == lock.to_string());
    Ok((!same).then(|| {
        let path = dvn_core::word(&path);
        format!("this commit does not have {path} as it is now. Run: git add -- {path}")
    }))
}

// ---- Merging ----

/// Merge three versions of a lock file by file, into the first one. Text that differs in
/// neighbouring lines is a conflict for Git, and the same file added on both sides is none.
/// True if somebody has to choose.
pub fn merge(files: &[PathBuf]) -> Result<bool> {
    let [ours, base, theirs] = files else {
        return Err(Error::invalid("expected the arguments that Git gives"));
    };
    let read = |path: &PathBuf| match fs::metadata(path)?.len() {
        // The side has no lock.
        0 => Ok(Lock::default()),
        _ => Lock::read(path),
    };
    let all = [ours, base, theirs].map(read);
    let [Ok(a), o, Ok(b)] = all else {
        // A lock that cannot be read is text like any other.
        let mut command = Command::new("git");
        command.arg("merge-file").args([ours, base, theirs]);
        return Ok(!run(command)?.status.success());
    };
    // Where each side merged the other before, the base can have conflicts of its own. Then
    // nobody knows which side changed a file.
    let (o, unknown) = match o {
        Ok(o) => (o, false),
        Err(_) => (Lock::default(), true),
    };
    let names: BTreeSet<&String> = [&a, &o, &b]
        .into_iter()
        .flat_map(|l| l.files.keys())
        .collect();
    // Tables are kept if either side keeps them.
    let mut merged = Lock {
        tables: a.tables || b.tables,
        ..Lock::default()
    };
    let mut open = String::new();
    // The text of one file, as it is in a lock.
    let part = |lock: &Lock, path: &String| {
        let mut one = Lock {
            tables: lock.tables,
            ..Lock::default()
        };
        one.files.extend(
            lock.files
                .get(path)
                .map(|file| (path.clone(), file.clone())),
        );
        let text = one.to_string();
        text.split_once("\n\n")
            .map(|(_, part)| part.to_string())
            .unwrap_or_default()
    };
    for path in names {
        let sides = [&a, &o, &b].map(|lock| lock.files.get(path));
        // The content decides. The ID of its table follows from it, so a side that keeps
        // those IDs did not change a file by that.
        let [x, before, y] = sides.map(|file| file.map(|file| (&file.id, file.bytes)));
        let (ours, theirs) = (sides[0], sides[2]);
        let chosen = match () {
            () if x == y || !unknown && y == before => ours,
            () if !unknown && x == before => theirs,
            () => {
                let (x, y) = (part(&a, path), part(&b, path));
                open += &format!("\n<<<<<<< ours\n{x}=======\n{y}>>>>>>> theirs\n");
                continue;
            }
        };
        let Some(chosen) = chosen else { continue };
        let mut file = chosen.clone();
        let same = sides.iter().flatten().filter(|side| side.id == file.id);
        file.table = file
            .table
            .or(same.filter_map(|side| side.table.clone()).next());
        merged.files.insert(path.clone(), file);
    }
    fs::write(ours, merged.to_string() + &open)?;
    Ok(!open.is_empty())
}

// ---- Two locks ----

/// A lock on the disk. Git gives the name of an empty file for a version without one, and
/// its sh changes that name on Windows.
fn side(path: &Path) -> Result<Lock> {
    let empty = path == Path::new("/dev/null")
        || cfg!(windows) && path.as_os_str().eq_ignore_ascii_case("nul");
    if empty {
        return Ok(Lock::default());
    }
    Lock::read(path).map_err(|mut e| {
        let name = path.display().to_string();
        if !e.message.contains(&name) {
            e.message = format!("{name}: {}", e.message)
        }
        // They are about the lock of this folder.
        e.next.clear();
        e.about(name)
    })
}
/// The names under which the repository knows both of them.
const SIDES: [&str; 2] = ["git:OLD", "git:NEW"];
/// Compare the data that two locks name. Without a repository, only what the locks say.
pub fn compare(
    files: &[PathBuf],
    paths: &[String],
    opts: &DiffOptions,
    open: impl FnOnce() -> Result<Repo>,
    paths_in: impl FnOnce(&Repo, &[String]) -> Result<Vec<String>>,
    out: &mut dyn Write,
) -> Result<Outcome> {
    let (old, new) = (side(&files[0])?, side(&files[1])?);
    let mut repo = match open() {
        Ok(repo) => repo,
        Err(e) if e.name == "not-a-repository" => return list(&old, &new, paths, opts, out),
        Err(e) => return Err(e),
    };
    repo.name_version(SIDES[0], &old)?;
    repo.name_version(SIDES[1], &new)?;
    let paths = paths_in(&repo, paths)?;
    repo.diff(&SIDES.map(String::from), &paths, opts, out)
}
/// What two locks say, without the data.
fn list(
    old: &Lock,
    new: &Lock,
    paths: &[String],
    opts: &DiffOptions,
    out: &mut dyn Write,
) -> Result<Outcome> {
    let mut names: BTreeSet<&String> = old.files.keys().chain(new.files.keys()).collect();
    if let Some(path) = paths.iter().find(|path| !names.contains(path)) {
        let e = Error::invalid(format!("{path} is in neither of the locks"));
        return Err(e.named("unknown-path").about(path.clone()));
    }
    names.retain(|path| paths.is_empty() || paths.contains(path));
    let mut done = Outcome::default();
    done.compared = names.len() as u64;
    for path in names {
        let (a, b) = (old.files.get(path), new.files.get(path));
        if a.map(|f| &f.id) == b.map(|f| &f.id) {
            continue;
        }
        done.different += 1;
        let count = |file: Option<&dvn_core::Locked>| answer::group(file.map_or(0, |f| f.bytes));
        let (kind, sizes) = match (a, b) {
            (None, _) => ("added", count(b)),
            (_, None) => ("removed", count(a)),
            _ => ("modified", format!("{} -> {}", count(a), count(b))),
        };
        if !opts.json {
            let line = format!("{kind}  {path}  not held here ({sizes} bytes)");
            writeln!(out, "{}", Paint(opts.color).title(kind, &line))?;
            continue;
        }
        let mut line = json::Object::new("file");
        line.text("path", path).text("change", kind);
        for (name, side) in [("old_id", a), ("new_id", b)] {
            line.raw(name, &side.map_or("null".into(), |f| json::quote(&f.id)));
        }
        line.number("old_bytes", a.map_or(0, |f| f.bytes))
            .number("new_bytes", b.map_or(0, |f| f.bytes))
            .raw("format", "null")
            .text("compared", "none");
        for name in [
            "old_rows", "new_rows", "added", "removed", "changed", "matching", "shown",
        ] {
            line.raw(name, "null");
        }
        let side = match (a, b) {
            (None, _) => "new",
            (_, None) => "old",
            _ => "both",
        };
        line.text("not_held", side)
            .raw("columns", "[]")
            .raw("notes", "[]");
        writeln!(out, "{}", line.line())?
    }
    done.complete = true;
    if opts.json {
        let mut end = json::end();
        end.number("files", done.different)
            .number("compared", done.compared)
            .flag("different", done.different != 0)
            .flag("complete", done.complete);
        writeln!(out, "{}", end.line())?
    } else if done.different == 0 {
        let head = Paint(opts.color).head(Tone::Good, "identical:");
        writeln!(out, "{head} {}", answer::files(done.compared))?
    }
    Ok(done)
}
/// What `git diff` shows for a lock. Git ends if this fails, so it says what is wrong and
/// does not.
pub fn driver(args: &[String], limits: Limits, terminal: usize) -> Result<()> {
    let tty = io::stdout().is_terminal();
    let color = match painted(tty) {
        false => ColorChoice::Never,
        true if tty => ColorChoice::Auto,
        // Into the pager of Git, which knows colours.
        true => ColorChoice::Always,
    };
    let (path, sides, other) = match args {
        [path] => {
            return crate::answer(color, true, |color, out| {
                let head = Paint(color).tone(Tone::Care, "unmerged");
                Ok(writeln!(out, "{head}  {}", dvn_core::visible(path))?)
            });
        }
        [path, old, _, _, new, _, _] => (path, [old, new].map(PathBuf::from), None),
        // A renamed file comes with its new name and with what Git says about it.
        [path, old, _, _, new, _, _, to, ..] => (path, [old, new].map(PathBuf::from), Some(to)),
        _ => return Err(Error::invalid("expected the arguments that Git gives")),
    };
    let paged = env::var_os("GIT_PAGER_IN_USE").is_some();
    let mut opts = DiffOptions::default();
    let columns = env::var("COLUMNS").ok().and_then(|n| n.parse().ok());
    opts.width = match columns {
        Some(width) if paged && !tty => usize::clamp(width, 40, 10_000),
        _ => terminal,
    };
    let cwd = env::current_dir()?;
    let near = |path: &str| {
        let folder = Path::new(path).parent().unwrap_or(Path::new(""));
        // With --relative, the path starts where the user is.
        let prefix = env::var("GIT_PREFIX").unwrap_or_default();
        [cwd.join(folder), cwd.join(prefix).join(folder)]
    };
    let places: Vec<PathBuf> = other
        .into_iter()
        .chain([path])
        .flat_map(|p| near(p))
        .collect();
    let known = places.iter().find(|dir| dir.join(".dvn").is_dir());
    let place = known.unwrap_or(&places[0]);
    let title = match other {
        Some(to) => format!("data in {path} -> {to}:"),
        None => format!("data in {path}:"),
    };
    crate::answer(color, true, |color, out| {
        opts.color = color;
        let paint = Paint(color);
        writeln!(out, "{}", paint.strong(&dvn_core::visible(&title)))?;
        let all = |_: &Repo, _: &[String]| Ok(Vec::new());
        let open = || open(place, false, limits);
        let shown = compare(&sides, &[], &opts, open, all, out);
        let Err(e) = shown else { return Ok(()) };
        if e.name == "output-closed" {
            return Err(e);
        }
        let why = paint.tone(Tone::Care, &dvn_core::visible(&e.message));
        writeln!(out, "  {why}")?;
        // What the locks say is better than nothing, for instance beside a long commit.
        if e.name == "repository-busy" {
            list(&side(&sides[0])?, &side(&sides[1])?, &[], &opts, out)?;
        }
        Ok(())
    })
}
/// Whether Git would colour a diff here.
fn painted(tty: bool) -> bool {
    if env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    let mut command = Command::new("git");
    let tty = if tty { "true" } else { "false" };
    command.args(["config", "--get-colorbool", "color.diff", tty]);
    run(command).is_ok_and(|out| out.stdout.trim_ascii() == b"true")
}
