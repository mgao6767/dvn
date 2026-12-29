use super::{
    HOOK_MARK, HOOKS, INDEX, WAIT, asked,
    drivers::{follow, home, look},
    failed,
    files::{bare, insert, lines, lock, read, write},
    git, refused,
    setup::shelter_of,
};
use crate::answer::{self, Mark};
use dvn_core::{Limits, Lock, LockState, OpenOptions, Repo, Result, Tone};
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
};

// ---- Hooks and the setting ----

/// Where the folder of dvn is in the working tree of Git.
pub(super) struct Place {
    root: PathBuf,
    /// From the top of the working tree, with `/`, or `.` for the top itself. Every working
    /// tree of a repository shares the hooks, so they cannot hold a full path.
    folder: String,
    /// The folder of the hooks as Git gives it, and whether it belongs to this repository.
    /// It may be one for all repositories of the user.
    hooks: String,
    pub(super) own: bool,
}

impl Place {
    pub(super) fn find(root: &Path) -> Result<Self> {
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
    pub(super) fn hook(&self, name: &str) -> (String, PathBuf) {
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
pub(super) fn full(path: &Path) -> Option<PathBuf> {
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
pub(super) fn holds(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|part| part == text.as_bytes())
}
fn is_ours(bytes: &[u8]) -> bool {
    lines(bytes)
        .iter()
        .any(|line| bare(line) == HOOK_MARK.as_bytes())
}
pub(super) fn add_hook(place: &Place, name: &str) -> Result<Mark> {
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
pub(super) fn drop_hook(place: &Place, name: &str) -> Result<Mark> {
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
pub(super) fn add_setting(root: &Path, (name, value, mark): (&str, &str, &str)) -> Result<Mark> {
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
pub(super) fn drop_setting(place: &Place, name: &str, mark: &str) -> Result<Mark> {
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
// ---- What Git runs ----

pub(super) fn open(folder: &Path, writable: bool, limits: Limits) -> Result<Repo> {
    let mut options = OpenOptions::default();
    options.writable = writable;
    options.limits = limits;
    options.wait = Some(WAIT);
    Repo::open_by(folder, &options)
}

/// Files that are not as the lock says, or that it names and dvn does not track. Sizes and
/// times are trusted.
pub(super) fn wrong(repo: &Repo) -> Result<Vec<String>> {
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
pub(super) fn are(files: &[String]) -> String {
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
pub(super) fn advice(folder: &str, command: &str) -> String {
    match folder {
        "." => format!("Run: {command}"),
        _ => format!("In {folder} run: {command}"),
    }
}
