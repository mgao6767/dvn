//! Resolve Git revisions and read the locks that connect their data histories.
use super::{
    HEADER, asked, command, failed,
    files::{bare, excluded, lines, named},
    git, names, refused, said, started,
};
use dvn_core::{Error, Lock, Repo, Result};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    io::{self, BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdout, Stdio},
};

/// Those of the files that a commit of Git holds or held.
pub(super) fn in_history(root: &Path, files: &BTreeSet<String>) -> Result<Vec<String>> {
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
pub(super) fn unknown(why: String) -> Error {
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
pub(super) struct Batch {
    child: Child,
    output: BufReader<ChildStdout>,
}

impl Batch {
    pub(super) fn new(root: &Path) -> Result<Self> {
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
    pub(super) fn lock(&mut self, rev: &str) -> Result<Option<Lock>> {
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
pub(super) struct Merge {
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
pub(super) fn merged(repo: &mut Repo, rev: &str, lock: &Lock) -> Result<Option<String>> {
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
pub(super) fn only_ours(had: &[u8], now: &[u8], ours: &BTreeSet<Vec<u8>>) -> bool {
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
