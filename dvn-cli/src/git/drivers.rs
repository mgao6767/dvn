//! Handle the diff and merge requests Git makes for dvn.lock.
use super::{
    files::{data, keep_out, lock},
    hooks::{advice, are, open, wrong},
    names, run,
    setup::leave,
};
use crate::answer;
use anstream::ColorChoice;
use dvn_core::{DiffOptions, Error, Limits, Lock, Outcome, Paint, Repo, Result, Tone, json};
use std::{
    collections::BTreeSet,
    env, fs,
    io::{self, IsTerminal, Write},
    path::{Component, Path, PathBuf},
    process::Command,
};

/// The folder of dvn, if this working tree has it. Another one of the same repository may
/// lie in the folder of the first, so nothing above is looked at.
pub(super) fn home(folder: &str) -> Result<Option<PathBuf>> {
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
pub(super) fn follow(folder: &str, start: bool, limits: Limits) -> Result<Option<String>> {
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
pub(super) fn look(folder: &str, limits: Limits) -> Result<Option<String>> {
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
pub(super) fn side(path: &Path) -> Result<Lock> {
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
pub(super) fn list(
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
