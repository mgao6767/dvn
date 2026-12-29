use super::{ATTRIBUTES, HEADER, asked, git, refused};
use crate::answer::Mark;
use dvn_core::{Error, Lock, Repo, Result};
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

// ---- Files of the user, in which a few lines are dvn's ----

/// The bytes of a small text file, or nothing if there is none. A link is not followed,
/// since it may lead to a file of someone else.
pub(super) fn read(path: &Path) -> Result<Option<Vec<u8>>> {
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
pub(super) fn write(path: &Path, bytes: &[u8], program: bool) -> Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    let done = (|| {
        let mut builder = tempfile::Builder::new();
        builder.prefix(".dvn-new-");
        #[cfg(unix)]
        let permissions = {
            use std::os::unix::fs::PermissionsExt;
            match fs::metadata(path) {
                Ok(old) => Some(old.permissions()),
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                Err(_) if program => Some(fs::Permissions::from_mode(0o755)),
                Err(_) => {
                    // A new ordinary file follows the user's umask.
                    builder.permissions(fs::Permissions::from_mode(0o666));
                    None
                }
            }
        };
        #[cfg(not(unix))]
        let _ = program;
        let mut file = builder.tempfile_in(folder)?;
        file.write_all(bytes)?;
        file.as_file().sync_all()?;
        #[cfg(unix)]
        if let Some(mode) = permissions {
            file.as_file().set_permissions(mode)?;
        }
        file.into_temp_path().persist(path).map_err(|e| e.error)
    })();
    done.map_err(|e: io::Error| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let mut e = Error::from(e);
        e.message = format!("{name}: {}", e.message);
        e.about(name)
    })
}

/// The lines of a text, each with the end that it has.
pub(super) fn lines(bytes: &[u8]) -> Vec<&[u8]> {
    bytes.split_inclusive(|b| *b == b'\n').collect()
}

/// A line without its end, which is another one after Git converted the file.
pub(super) fn bare(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Put lines before the line with the number `at`, with the same ends as the others.
pub(super) fn insert(bytes: &[u8], at: usize, new: &[String]) -> Vec<u8> {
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
pub(super) fn pattern(path: &str) -> String {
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
pub(super) fn of_git(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path == Lock::NAME || [".gitignore", ".gitattributes", ".gitmodules"].contains(&name)
}

/// Whether there is a lock, even one that cannot be used.
pub(super) fn has_lock(repo: &Repo) -> bool {
    repo.root().join(Lock::NAME).is_file()
}

/// The lock, or None if there is none.
pub(super) fn lock(repo: &Repo) -> Result<Option<&Lock>> {
    if repo.lock().is_none() && has_lock(repo) {
        // This says what is wrong with it.
        repo.lock_status(false)?;
    }
    Ok(repo.lock())
}

/// The files that are data: those that are tracked, and those of the lock.
pub(super) fn data(repo: &Repo) -> BTreeSet<String> {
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
pub(super) fn named(text: &str) -> (Option<String>, Option<String>) {
    let text = text.trim();
    let (name, email) = match text.strip_suffix('>').and_then(|t| t.rsplit_once('<')) {
        Some((name, email)) => (name.trim(), email.trim()),
        None => (text, ""),
    };
    let some = |text: &str| (!text.is_empty()).then(|| text.to_string());
    (some(name), some(email))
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
pub(super) fn excluded(root: &Path) -> Result<Option<(PathBuf, String)>> {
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
pub(super) fn drop_excluded(root: &Path) -> Result<Mark> {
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
pub(super) fn gives(line: &[u8], wanted: &str) -> bool {
    let text = String::from_utf8_lossy(bare(line));
    let mut words = text.split_whitespace();
    let name = words.next().unwrap_or_default();
    let has: BTreeSet<&str> = words.collect();
    let mut wanted = wanted.split(' ');
    wanted.next() == Some(name.trim_start_matches('/'))
        && wanted.filter(|w| w.contains('=')).all(|w| has.contains(w))
}
pub(super) fn add_attributes(root: &Path) -> Result<Mark> {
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
pub(super) fn drop_attributes(root: &Path) -> Result<Mark> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacing_a_git_file_leaves_other_files_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".gitattributes");
        let other = dir.path().join(format!(".dvn-new-{}", std::process::id()));
        fs::write(&path, b"before").unwrap();
        fs::write(&other, b"keep").unwrap();
        let result = write(&path, b"after", false);
        assert_eq!(fs::read(&other).unwrap(), b"keep");
        result.unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"after");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_failed_rename_removes_only_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("post-checkout");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), b"mine").unwrap();
        assert!(write(&path, b"after", true).is_err());
        assert_eq!(fs::read(path.join("keep")).unwrap(), b"mine");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        let saved = dir.path().join("saved");
        fs::rename(&path, &saved).unwrap();
        write(&path, b"after", true).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"after");
        assert_eq!(fs::read(saved.join("keep")).unwrap(), b"mine");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_new_hook_is_executable_and_an_existing_mode_is_preserved() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let hook = dir.path().join("post-checkout");
        let mode = || fs::metadata(&hook).unwrap().permissions().mode() & 0o777;
        write(&hook, b"before", true).unwrap();
        assert_eq!(mode(), 0o755);
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o700)).unwrap();
        write(&hook, b"after", true).unwrap();
        assert_eq!(mode(), 0o700);
    }
}
