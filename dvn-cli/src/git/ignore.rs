//! Git ignores the data files in the working tree and the history in .dvn.
//! Keep separate blocks so turning off integration can remove only the former
//! from this clone's info/exclude.
use super::{
    ask_if_available, asked, failed,
    files::{bare, data, has_lock, insert, lines, others, read, warn, write},
};
use crate::answer::Mark;
use dvn_core::{Error, Repo, Result};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

/// Starts the lines of `.gitignore` that dvn adds.
const HEADER: &str = "# Data files, tracked by dvn";

/// Starts the line of `info/exclude` for the history.
const SHELTERED: &str = "# The history of dvn, which Git leaves alone";

// Without a closing line, git off cannot distinguish an appended user
// rule from the last generated rule. Only local data rules get removed.
const END: &str = "# End of data files tracked by dvn";

#[derive(Clone, Copy)]
enum Block {
    History,
    Local,
    Shared,
}

/// A pattern for exactly this file, seen from the folder of `.gitignore`.
fn pattern(prefix: &str, path: &str) -> String {
    let mut out = String::with_capacity(1 + prefix.len() + path.len());
    out.push('/');
    for c in prefix.chars().chain(path.chars()) {
        // Paths of dvn have no other character with a meaning, and none ends in a space.
        if "[*?\\".contains(c) {
            out.push('\\')
        }
        out.push(c)
    }
    out
}

/// Ask for the prefix and the clone's exclude file together. During setup
/// the same call also finds the folder that .dvn/.git will point to.
fn paths(root: &Path, extra: &[&str]) -> Result<Option<Vec<String>>> {
    let base = ["rev-parse", "--show-prefix", "--git-path", "info/exclude"];
    let Some(bytes) = ask_if_available(root, &[&base[..], extra].concat())? else {
        return Ok(None);
    };
    Ok(Some(
        String::from_utf8_lossy(&bytes)
            .lines()
            .map(str::to_owned)
            .collect(),
    ))
}

fn excluded(root: &Path) -> Result<Option<(PathBuf, String)>> {
    let Some(paths) = paths(root, &[])? else {
        return Ok(None);
    };
    Ok(match paths.as_slice() {
        [prefix, path] => Some((root.join(path), prefix.clone())),
        _ => None,
    })
}

pub(super) fn exclude_history(root: &Path, shelter: &str) -> Result<Option<String>> {
    let Some(paths) = paths(root, &["--git-path", shelter])? else {
        return Ok(None);
    };
    let [prefix, path, folder] = paths.as_slice() else {
        return Err(failed("git: rev-parse gave no paths"));
    };
    list_in(&root.join(path), prefix, Block::History, [".dvn/"])?;
    Ok(Some(folder.clone()))
}

/// Update the versioned rules and report which paths were added.
pub(super) fn add_shared(root: &Path, files: &BTreeSet<String>) -> Result<Vec<String>> {
    list_in(
        &root.join(".gitignore"),
        "",
        Block::Shared,
        files.iter().map(String::as_str),
    )
}

/// Keep the files ignored in this clone even on branches whose
/// .gitignore does not mention them.
pub(super) fn add_local(root: &Path, files: &BTreeSet<String>) -> Result<bool> {
    let Some((path, prefix)) = excluded(root)? else {
        return Ok(false);
    };
    let added = list_in(
        &path,
        &prefix,
        Block::Local,
        files.iter().map(String::as_str),
    )?;
    Ok(!added.is_empty())
}

/// Protect the files named by a lock brought in by Git.
pub fn keep_out(repo: &Repo) -> Result<()> {
    if has_lock(repo) {
        add_local(repo.root(), &data(repo))?;
    }
    Ok(())
}

/// Stop excluding files that dvn no longer tracks.
pub fn include(repo: &Repo, files: &[String]) -> Result<()> {
    if !has_lock(repo) {
        return Ok(());
    }
    let Some((path, prefix)) = excluded(repo.root())? else {
        return Ok(());
    };
    let names: BTreeSet<_> = files
        .iter()
        .map(|file| pattern(&prefix, file).into_bytes())
        .collect();
    remove_data_rules(&path, |line, _| names.contains(line))?;
    Ok(())
}

/// Leave history protection and other folders' rules in place.
pub(super) fn drop_excluded(root: &Path) -> Result<Mark> {
    let Some((path, prefix)) = excluded(root)? else {
        return Ok(Mark::Unchanged);
    };
    let start = pattern(&prefix, "");
    let mut shared = None;
    remove_data_rules(&path, |line, closed| {
        let Some(relative) = line.strip_prefix(start.as_bytes()) else {
            return false;
        };
        // An older writer left the block open. Only remove a rule
        // corroborated by the shared block in this working tree.
        closed
            || shared
                .get_or_insert_with(|| shared_rules(root))
                .contains(relative)
    })
}

/// Find the consecutive rooted rules after a header. The next line
/// may be a closing marker or the start of unrelated user rules.
fn last_block(all: &[&[u8]], header: &str) -> Option<std::ops::Range<usize>> {
    let start = all
        .iter()
        .rposition(|line| bare(line) == header.as_bytes())?
        + 1;
    let count = all[start..]
        .iter()
        .take_while(|line| line.starts_with(b"/"))
        .count();
    Some(start..start + count)
}

fn data_blocks(all: &[&[u8]]) -> Vec<std::ops::Range<usize>> {
    let mut blocks = Vec::new();
    let mut end = all.len();
    while let Some(block) = last_block(&all[..end], HEADER) {
        end = block.start - 1;
        blocks.push(block);
    }
    blocks
}

fn closed(all: &[&[u8]], end: usize) -> bool {
    all.get(end)
        .is_some_and(|line| bare(line) == END.as_bytes())
}

fn shared_rules(root: &Path) -> BTreeSet<Vec<u8>> {
    let Ok(Some(bytes)) = read(&root.join(".gitignore")) else {
        return BTreeSet::new();
    };
    let all = lines(&bytes);
    data_blocks(&all)
        .into_iter()
        .flatten()
        .map(|i| bare(all[i])[1..].to_vec())
        .collect()
}

fn remove_data_rules(path: &Path, mut remove: impl FnMut(&[u8], bool) -> bool) -> Result<Mark> {
    let old = read(path)?.unwrap_or_default();
    let mut left = lines(&old);
    for block in data_blocks(&left) {
        let bounded = closed(&left, block.end);
        for line in &mut left[block] {
            if remove(bare(line), bounded) {
                *line = b"";
            }
        }
    }
    match left.concat() {
        left if left == old => Ok(Mark::Unchanged),
        left => write(path, &left, false).map(|()| Mark::Written),
    }
}

/// Extend the last matching block, preserving the rest of the file byte for byte.
/// A rule already present anywhere in the file need not be added again.
fn list_in<'a>(
    path: &Path,
    prefix: &str,
    block: Block,
    files: impl IntoIterator<Item = &'a str>,
) -> Result<Vec<String>> {
    let old = read(path)?.unwrap_or_default();
    let all = lines(&old);
    let known: BTreeSet<&[u8]> = all.iter().map(|line| bare(line)).collect();
    let mut new = Vec::new();
    let mut added = Vec::new();
    for file in files {
        let rule = pattern(prefix, file);
        if !known.contains(rule.as_bytes()) {
            added.push(rule);
            new.push(file.to_owned());
        }
    }
    if new.is_empty() {
        return Ok(new);
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    write(path, &append_rules(&old, block, added), false)?;
    Ok(new)
}

fn append_rules(old: &[u8], block: Block, mut added: Vec<String>) -> Vec<u8> {
    let header = match block {
        Block::History => SHELTERED,
        Block::Local | Block::Shared => HEADER,
    };
    let all = lines(old);
    // Closing a legacy block here would claim any user additions.
    let last = last_block(&all, header)
        .filter(|range| !matches!(block, Block::Local) || closed(&all, range.end));
    let at = match last {
        Some(range) => range.end,
        None => {
            added.insert(0, header.into());
            if all.last().is_some_and(|line| !bare(line).is_empty()) {
                added.insert(0, String::new())
            }
            if matches!(block, Block::Local) {
                added.push(END.into());
            }
            all.len()
        }
    };
    insert(old, at, &added)
}

/// A later negation or a nested .gitignore can override a generated
/// rule. Respect it and report what Git could still add.
pub(super) fn check_ignored(root: &Path, files: &BTreeSet<String>, json: bool) {
    if files.is_empty() {
        return;
    }
    let out = match others(root) {
        Ok(out) => out,
        Err(e) => return warn(&e, json),
    };
    let exposed = out
        .split(|&b| b == 0)
        .filter_map(|name| str::from_utf8(name).ok())
        .find(|&name| files.contains(name));
    if let Some(path) = exposed {
        let error = Error::invalid(format!(
            "Git can still add {path}. Check the ignore rules before staging files in Git"
        ))
        .named("not-ignored")
        .about(path);
        warn(&error, json);
    }
}

/// After a successful command, report failures as warnings.
pub fn keep_ignored(repo: &Repo, json: bool) -> Vec<String> {
    if !has_lock(repo) {
        return Vec::new();
    }
    let root = repo.root();
    let files = data(repo);
    let done = add_shared(root, &files).and_then(|new| {
        if add_local(root, &files)? || !new.is_empty() {
            check_ignored(root, &files, json);
        }
        Ok(new)
    });
    done.unwrap_or_else(|mut e| {
        e.message = format!("Git may not ignore all data files yet: {}", e.message);
        warn(&e, json);
        Vec::new()
    })
}

/// Check against the index first. If Git converted line endings at
/// checkout, ask Git what that checkout looks like. Guessing from the
/// working bytes alone would also stage a user's own line-ending edit.
pub(super) fn can_stage(repo: &Repo, new: bool) -> Result<bool> {
    let root = repo.root();
    let path = root.join(".gitignore");
    let Some(now) = read(&path)? else {
        return Ok(false);
    };
    if new {
        // Git status omits the mode of an untracked file. Git add records
        // the owner's execute bit unless core.filemode is disabled.
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if fs::symlink_metadata(&path)?.mode() & 0o100 != 0 {
                let mode = asked(root, &["config", "--bool", "--get", "core.filemode"]);
                if !mode.is_ok_and(|value| value.trim_ascii() == b"false") {
                    return Ok(false);
                }
            }
        }
        return Ok(only_ours(repo, &[], &now));
    }
    let had = asked(root, &["show", ":./.gitignore"])?;
    if only_ours(repo, &had, &now) {
        return Ok(true);
    }
    if !now.windows(2).any(|w| w == b"\r\n") {
        return Ok(false);
    }
    let converted = asked(root, &["cat-file", "--filters", ":./.gitignore"]);
    Ok(converted.is_ok_and(|bytes| bytes != had && only_ours(repo, &bytes, &now)))
}

/// Stage only a change that the writer could have made to the index copy.
/// Several dvn add calls can introduce the rules in any order.
fn only_ours(repo: &Repo, had: &[u8], now: &[u8]) -> bool {
    let mut possible: BTreeSet<_> = data(repo).iter().map(|path| pattern("", path)).collect();
    for line in lines(had) {
        if let Ok(rule) = str::from_utf8(bare(line)) {
            possible.remove(rule);
        }
    }
    let added: Vec<_> = lines(now)
        .into_iter()
        .filter_map(|line| possible.take(str::from_utf8(bare(line)).ok()?))
        .collect();
    if added.is_empty() {
        return false;
    }
    append_rules(had, Block::Shared, added) == now
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_staging_accepts_only_the_generated_block_and_its_separator() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        Repo::init(root).unwrap();
        let mut repo = Repo::open(root, true).unwrap();
        for name in ["a", "b"] {
            fs::write(root.join(name), name).unwrap();
        }
        repo.track(&["a".into(), "b".into()], true).unwrap();

        let old = b"*.log\n";
        let check = |text: &str| only_ours(&repo, old, text.as_bytes());
        let partial = format!("*.log\n\n{HEADER}\n/b\n");
        assert!(check(&partial));
        assert!(!check(&partial.replace('\n', "\r\n")));
        assert!(check(&format!("{partial}/a\n")));
        assert!(!check(&format!("{partial}/b\n")));
        assert!(!check(&format!("{partial}\n")));
        assert!(!check(&partial.replace("/b\n", "/b\r\n")));
        assert!(!check(partial.trim_end()));
        assert!(!check(&format!("*.log\n/a\n\n{HEADER}\n/b\n")));
    }

    #[test]
    fn history_and_data_rules_share_one_file_without_crossing_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("info/exclude");
        let history = |prefix| list_in(&path, prefix, Block::History, [".dvn/"]).unwrap();
        let data = |prefix| list_in(&path, prefix, Block::Local, ["file[1].csv"]).unwrap();
        history("one/");
        data("one/");
        history("two/");
        data("two/");
        assert!(history("one/").is_empty());
        assert!(data("two/").is_empty());
        let expected = format!(
            "{SHELTERED}\n/one/.dvn/\n/two/.dvn/\n\n{HEADER}\n/one/file\\[1].csv\n/two/file\\[1].csv\n{END}\n"
        );
        assert_eq!(fs::read(&path).unwrap(), expected.as_bytes());
    }

    #[test]
    fn existing_user_rules_keep_their_bytes_and_position() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".gitignore");
        fs::write(&path, b"# \xff\r\n/keep\r\n/exists").unwrap();
        let added = list_in(&path, "", Block::Shared, ["exists", "new"]).unwrap();
        assert_eq!(added, ["new"]);
        let mut expected = b"# \xff\r\n/keep\r\n/exists\r\n\r\n".to_vec();
        expected.extend(format!("{HEADER}\r\n/new\r\n").as_bytes());
        assert_eq!(fs::read(&path).unwrap(), expected);
        expected.extend(b"# user\r\n*.txt");
        fs::write(&path, &expected).unwrap();
        list_in(&path, "", Block::Shared, ["also"]).unwrap();
        remove_data_rules(&path, |line, _| line == b"/also").unwrap();
        assert_eq!(fs::read(&path).unwrap(), expected);
    }
}
