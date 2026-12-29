//! Install or remove the integration in a Git working tree.
use super::{
    HOOKS, SETTINGS, asked, failed,
    files::{
        add_attributes, bare, data, drop_attributes, drop_excluded, exclude, has_lock, ignore,
        insert, lines, lock, of_git, pattern, read, warn, write,
    },
    git,
    history::{in_history, notes_later, upgraded},
    hooks::{Place, add_hook, add_setting, drop_hook, drop_setting},
    listed, names, refused,
};
use crate::answer::{self, Connected, Mark, Shared};
use dvn_core::{Error, Lock, LockState, Profile, Repo, Result};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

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
pub(super) fn shelter_of(db: &Path) -> Option<PathBuf> {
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
pub(super) fn go(root: &Path) -> (&'static str, String) {
    let root = dvn_core::word(&root.display().to_string());
    ("first go to", format!("cd {root}"))
}

/// How Git stops tracking these files, which stay on the disk.
pub(super) fn leave(root: &Path, cwd: &Path, files: &[String]) -> Vec<(&'static str, String)> {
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
