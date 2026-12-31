use super::IGNORE;
use crate::{Repo, Result, lock, paths};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::{collections::BTreeMap, fs, path::Path};

/// The rules of the `.dvnignore` files, each read when a file below it is asked about.
pub struct Ignores<'a> {
    root: &'a Path,
    rules: BTreeMap<String, Option<Gitignore>>,
}

impl<'a> Ignores<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self {
            root,
            rules: BTreeMap::new(),
        }
    }
    /// Whether the rules leave out this file or folder. The rules of a folder come before
    /// those of the folders above it, as in Git.
    pub fn ignored(&mut self, p: &str, folder: bool) -> bool {
        // A walk never enters an excluded directory. Explicit paths must
        // observe the same boundary before considering child negations.
        for (end, _) in p.match_indices('/') {
            if self.matches(&p[..end], true) {
                return true;
            }
        }
        self.matches(p, folder)
    }
    fn matches(&mut self, p: &str, folder: bool) -> bool {
        let full = self.root.join(p);
        let mut dir = p;
        loop {
            dir = dir.rsplit_once('/').map_or("", |(dir, _)| dir);
            let root = self.root;
            let rules = self.rules.entry(dir.to_string()).or_insert_with(|| {
                let at = root.join(dir);
                let file = at.join(IGNORE);
                let there = fs::symlink_metadata(&file).is_ok_and(|m| m.is_file());
                there.then(|| {
                    let mut builder = GitignoreBuilder::new(&at);
                    // A line that is no pattern is passed over, as Git does.
                    let _ = builder.add(&file);
                    builder.build().unwrap_or_else(|_| Gitignore::empty())
                })
            });
            if let Some(rules) = rules {
                let found = rules.matched(&full, folder);
                if found.is_ignore() {
                    return true;
                }
                if found.is_whitelist() {
                    return false;
                }
            }
            if dir.is_empty() {
                return false;
            }
        }
    }
}

/// Whether a folder is one that dvn never looks into: its own, that of Git, or another
/// repository.
fn foreign(path: &Path, name: &str, folder: bool) -> bool {
    let own = name.eq_ignore_ascii_case(".dvn") || name.eq_ignore_ascii_case(".git");
    let top = |name: &str| path.join(name).try_exists().unwrap_or(true);
    own || folder && (top(".dvn") || top(".git"))
}

impl Repo {
    /// The files that are not in the index and that no `.dvnignore` leaves out. A folder
    /// without a tracked file is named once, with `/` at its end.
    pub fn untracked(&self) -> Result<Vec<String>> {
        self.worktree()?;
        let mut out = Vec::new();
        let mut ignores = Ignores::new(&self.root);
        self.walk("", &mut ignores, Some(&mut out))?;
        Ok(out)
    }
    /// Look through a folder. With a list, every untracked file goes there. Without one,
    /// this only says whether there is a file at all.
    fn walk(
        &self,
        dir: &str,
        ignores: &mut Ignores,
        mut out: Option<&mut Vec<String>>,
    ) -> Result<bool> {
        let mut entries = Vec::new();
        for item in fs::read_dir(self.root.join(dir))? {
            let item = item?;
            if let Some(name) = item.file_name().to_str() {
                entries.push((name.to_string(), item.path(), item.metadata()?))
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut any = false;
        for (name, path, meta) in entries {
            let folder = meta.is_dir();
            let p = format!("{dir}{name}");
            if paths::link(&meta) || !(folder || meta.is_file()) || foreign(&path, &name, folder) {
                continue;
            }
            if dir.is_empty() && lock::is_lock(&name) {
                continue;
            }
            if !folder {
                if self.state.tracked.contains_key(&p) || ignores.ignored(&p, false) {
                    continue;
                }
                match out.as_deref_mut() {
                    Some(out) => out.push(p),
                    None => return Ok(true),
                }
                any = true;
                continue;
            }
            if ignores.ignored(&p, true) {
                continue;
            }
            let below = format!("{p}/");
            let tracked = self.state.tracked.range(below.clone()..).next();
            let tracked = tracked.is_some_and(|(k, _)| k.starts_with(&below));
            match out.as_deref_mut() {
                Some(out) if tracked => any |= self.walk(&below, ignores, Some(out))?,
                Some(out) => {
                    if self.walk(&below, ignores, None)? {
                        out.push(below);
                        any = true
                    }
                }
                None => {
                    if self.walk(&below, ignores, None)? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(any)
    }
}
