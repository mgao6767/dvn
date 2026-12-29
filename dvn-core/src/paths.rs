use crate::{Error, Result};
use std::{
    collections::BTreeMap,
    fs, io,
    ops::Bound::{Included, Unbounded},
    path::{Component, Path, PathBuf},
};

pub fn component(s: &str) -> Result<()> {
    let stem = s
        .split('.')
        .next()
        .unwrap()
        .trim_end_matches(' ')
        .to_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|p| {
        stem.strip_prefix(p).is_some_and(|tail| {
            tail.len() == 1 && tail.as_bytes()[0].is_ascii_digit()
                || matches!(tail, "¹" | "²" | "³")
        })
    });
    if s.is_empty()
        || s.len() > 255
        || s.ends_with([' ', '.'])
        || s.eq_ignore_ascii_case(".dvn")
        || device
        || s.chars()
            .any(|c| c.is_control() || "<>:\"/\\|?*".contains(c))
    {
        return Err(
            Error::invalid(format!("no system-independent file name: {s:?}"))
                .named("unsupported-path"),
        );
    }
    Ok(())
}
pub fn key(s: &str) -> Result<()> {
    if s.len() > 4096 {
        return Err(Error::invalid("the path is longer than 4096 bytes").named("unsupported-path"));
    }
    for c in s.split('/') {
        component(c)?;
    }
    Ok(())
}
/// Refuse a path into the folder of a Git repository. A hook or a setting there is a program
/// that Git runs, and the list of files to write can come from somebody else.
///
/// This is no part of `key`, so that a history which has such a file can still be read.
pub fn outside_git(path: &str) -> Result<()> {
    let git = |part: &str| {
        // macOS passes over these characters in names, and Windows has a short one.
        let hidden = |c: &char| {
            matches!(c, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{206a}'..='\u{206f}' | '\u{feff}')
        };
        let part: String = part.chars().filter(|c| !hidden(c)).collect();
        let part = part.to_ascii_lowercase();
        let short = part.strip_prefix("git~");
        part == ".git" || short.is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
    };
    match path.split('/').any(git) {
        false => Ok(()),
        true => Err(Error::invalid(format!(
            "{path} is in the folder of a Git repository, which dvn does not write to"
        ))
        .named("unsupported-path")
        .about(path)),
    }
}
pub fn names<'a>(paths: impl IntoIterator<Item = &'a String>) -> Result<()> {
    let mut prefixes = BTreeMap::new();
    for p in paths {
        key(p)?;
        let mut prefix = String::new();
        for c in p.split('/') {
            if !prefix.is_empty() {
                prefix.push('/')
            }
            prefix.push_str(c);
            let entry = (prefix.as_str() == p, prefix.clone());
            if let Some(prev) = prefixes.insert(prefix.to_lowercase(), entry.clone())
                && prev != entry
            {
                return Err(Error::conflict(format!(
                    "{p} is the same as another path on some systems"
                ))
                .named("unsupported-path")
                .about(p.clone()));
            }
        }
    }
    Ok(())
}
pub fn relative(root: &Path, cwd: &Path, input: &str) -> Result<String> {
    let name = relative_name(root, cwd, input)?;
    key(&name)?;
    Ok(name)
}

fn relative_name(root: &Path, cwd: &Path, input: &str) -> Result<String> {
    let p = Path::new(input);
    if p.is_absolute()
        || p.components()
            .any(|v| !matches!(v, Component::CurDir | Component::Normal(_)))
    {
        return Err(Error::invalid(format!(
            "{input}: expected a path below the current folder, without .."
        ))
        .named("unsupported-path"));
    }
    let full = cwd.join(p);
    let rel = full
        .strip_prefix(root)
        .map_err(|_| Error::invalid("path outside the repository").named("unsupported-path"))?;
    let mut parts = Vec::new();
    for c in rel.components() {
        if let Component::Normal(v) = c {
            parts.push(
                v.to_str().ok_or_else(|| {
                    Error::invalid("the path is not UTF-8").named("unsupported-path")
                })?,
            )
        }
    }
    Ok(parts.join("/"))
}

impl crate::Repo {
    /// A pathspec from the command line. Only an explicit reference to
    /// the top directory may stand for all paths.
    pub fn pathspec(&self, cwd: &Path, input: &str) -> Result<String> {
        let name = relative_name(&self.root, cwd, input)?;
        if input.is_empty() {
            return Err(Error::invalid("an empty path names no file").named("unsupported-path"));
        }
        if !name.is_empty() {
            key(&name.replace(['*', '?'], "x"))?;
        }
        Ok(name)
    }
}

/// As in Git's ordinary pathspecs, a literal names a file or subtree,
/// and a wildcard can match a slash. Keep other valid filename bytes literal.
pub(crate) struct Pathspec<'a> {
    pub name: &'a str,
    scope: Scope,
}
enum Scope {
    File,
    Subtree(String),
    Pattern(globset::GlobMatcher),
}
/// Start at the slash. Names such as `a.csv` sort between `a` and `a/b`.
fn below<'a, T>(
    tree: &'a BTreeMap<String, T>,
    folder: &str,
) -> impl Iterator<Item = (&'a String, &'a T)> {
    tree.range::<str, _>((Included(folder), Unbounded))
        .take_while(move |(p, _)| p.starts_with(folder))
}
impl<'a> Pathspec<'a> {
    /// A row belongs to one historical file. A directory of the same
    /// name at a different revision cannot stand in for it.
    pub fn file(name: &'a str) -> Result<Self> {
        if name.is_empty() || name.contains(['*', '?']) {
            return Err(Error::invalid("with --key give one file after --"));
        }
        key(name)?;
        Ok(Self {
            name,
            scope: Scope::File,
        })
    }
    pub fn new(name: &'a str) -> Result<Self> {
        let scope = if name.contains(['*', '?']) {
            let pattern = globset::escape(name)
                .replace("[*]", "*")
                .replace("[?]", "?");
            Scope::Pattern(
                globset::Glob::new(&pattern)
                    .map_err(|_| Error::invalid(format!("invalid pathspec {name}")))?
                    .compile_matcher(),
            )
        } else {
            Scope::Subtree(format!("{name}/"))
        };
        Ok(Self { name, scope })
    }
    pub fn pattern(&self) -> bool {
        matches!(self.scope, Scope::Pattern(_))
    }
    pub fn matches(&self, path: &str) -> bool {
        match &self.scope {
            Scope::File => self.name == path,
            Scope::Pattern(glob) => glob.is_match(path),
            Scope::Subtree(folder) => {
                self.name.is_empty() || self.name == path || path.starts_with(folder)
            }
        }
    }
    /// Add the matching names in tree order. Only a pattern needs a scan.
    pub fn select<'t, T>(
        &self,
        tree: &'t BTreeMap<String, T>,
        names: &mut impl Extend<&'t String>,
    ) {
        if self.name.is_empty() {
            names.extend(tree.keys());
        } else if let Scope::Pattern(glob) = &self.scope {
            names.extend(tree.keys().filter(|p| glob.is_match(p)));
        } else {
            names.extend(tree.get_key_value(self.name).map(|(p, _)| p));
            if let Scope::Subtree(folder) = &self.scope {
                names.extend(below(tree, folder).map(|(p, _)| p));
            }
        }
    }
    pub fn in_tree(&self, tree: &crate::model::Tree) -> bool {
        match &self.scope {
            Scope::File => tree.contains_key(self.name),
            Scope::Pattern(glob) => tree.keys().any(|p| glob.is_match(p)),
            Scope::Subtree(folder) => {
                self.name.is_empty()
                    || tree.contains_key(self.name)
                    || below(tree, folder).next().is_some()
            }
        }
    }
    pub fn same(&self, a: &crate::model::Tree, b: &crate::model::Tree) -> bool {
        if self.name.is_empty() {
            return a == b;
        }
        let folder = match &self.scope {
            Scope::File => return a.get(self.name) == b.get(self.name),
            Scope::Subtree(folder) => folder,
            Scope::Pattern(_) => {
                return a
                    .iter()
                    .filter(|(p, _)| self.matches(p))
                    .eq(b.iter().filter(|(p, _)| self.matches(p)));
            }
        };
        if a.contains_key(self.name) || b.contains_key(self.name) {
            return a.get(self.name) == b.get(self.name);
        }
        below(a, folder).eq(below(b, folder))
    }
}
pub fn link(m: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    m.file_type().is_symlink()
}
// Listing the parent is always correct but makes large directories quadratic, so ask
// the filesystem about this one name first and list only when that is inconclusive.
fn spelled_exactly(parent: &Path, path: &Path, name: &str) -> Result<bool> {
    if let Some(exact) = lookup_spelling(path, name) {
        return Ok(exact);
    }
    for item in fs::read_dir(parent)? {
        if item?.file_name() == std::ffi::OsStr::new(name) {
            return Ok(true);
        }
    }
    Ok(false)
}
// A search for one entry reports its stored long name, whichever alias found it.
#[cfg(windows)]
fn lookup_spelling(path: &Path, name: &str) -> Option<bool> {
    use std::{ffi::c_void, os::windows::ffi::OsStrExt};
    #[repr(C)]
    struct FindData {
        attributes: u32,
        times: [u32; 6],
        size: [u32; 2],
        reserved: [u32; 2],
        name: [u16; 260],
        short_name: [u16; 14],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn FindFirstFileW(path: *const u16, data: *mut FindData) -> *mut c_void;
        fn FindClose(handle: *mut c_void) -> i32;
    }
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    if wide.len() > 248 {
        return None;
    }
    let mut data = std::mem::MaybeUninit::<FindData>::uninit();
    // SAFETY: path is NUL-terminated and data has the WIN32_FIND_DATAW layout.
    let handle = unsafe { FindFirstFileW(wide.as_ptr(), data.as_mut_ptr()) };
    if handle.addr() == usize::MAX {
        return None;
    }
    // SAFETY: the search succeeded, so its handle is live and the record is initialized.
    let data = unsafe {
        FindClose(handle);
        data.assume_init()
    };
    let stored = data.name.iter().take_while(|&&c| c != 0).copied();
    Some(stored.eq(name.encode_utf16()))
}
// If the name with its ASCII case swapped does not exist, this directory distinguishes
// case and the name that did resolve is the stored spelling.
#[cfg(unix)]
fn lookup_spelling(path: &Path, name: &str) -> Option<bool> {
    if !name.is_ascii() || name.contains('~') {
        return None;
    }
    let swapped: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() {
                c.to_ascii_uppercase()
            } else {
                c.to_ascii_lowercase()
            }
        })
        .collect();
    if swapped == name {
        return Some(true);
    }
    match fs::symlink_metadata(path.with_file_name(swapped)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(true),
        _ => None,
    }
}
// Check disk spelling as well as metadata to catch short-name and case aliases.
pub fn inspect(root: &Path, name: &str) -> Result<Option<fs::Metadata>> {
    key(name)?;
    let mut path = root.to_path_buf();
    let mut iter = name.split('/').peekable();
    while let Some(c) = iter.next() {
        let parent = path.clone();
        path.push(c);
        let m = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if link(&m)
            || (iter.peek().is_some() && !m.is_dir())
            || (iter.peek().is_none() && !m.is_file())
        {
            return Err(Error::conflict(format!("{name} is no ordinary file"))
                .named("not-a-file")
                .about(name));
        }
        if !spelled_exactly(&parent, &path, c)? {
            return Err(
                Error::conflict(format!("{name} is spelled differently on the disk"))
                    .named("unsupported-path")
                    .about(name),
            );
        }
        if iter.peek().is_none() {
            return Ok(Some(m));
        }
    }
    unreachable!()
}
/// Whether a folder between this one and the repository above it is the top of another
/// working tree of Git. What is in there is not the data of that repository.
pub fn elsewhere(cwd: &Path, root: &Path) -> bool {
    let between = cwd.ancestors().take_while(|dir| *dir != root);
    let top = |dir: &Path| dir.join(".git").exists() || dir.join(crate::Lock::NAME).is_file();
    between.into_iter().any(top)
}
/// What to say in a project that rdv made, which was the name of dvn up to 0.3.0. Its
/// history is in `.rdv`, in the same format, and is read once that folder is `.dvn`. It is
/// not read under the old name, so that no project has two names for one thing.
pub fn earlier(cwd: &Path) -> Option<Error> {
    let root = cwd.ancestors().find(|dir| dir.join(".rdv").is_dir())?;
    let text = format!(
        "the project in {} was made by rdv, the earlier name of dvn. Rename its folder .rdv \
         to .dvn, and its file rdv.lock to dvn.lock if it has one",
        root.display()
    );
    Some(Error::invalid(text).named("not-a-repository"))
}
/// Whether a folder is itself a repository, as a bare one is: it has no `.dvn`, it is one.
pub fn alone(dir: &Path) -> bool {
    dir.file_name().is_some_and(|name| name != ".dvn")
        && dir.join("FORMAT").is_file()
        && dir.join("HEAD").is_file()
        && dir.join("states").is_dir()
}
/// The nearest folder around this one that is itself a repository.
pub fn bare_repo(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| alone(dir))
        .map(Path::to_path_buf)
}
pub fn existing_repo(cwd: &Path) -> Result<Option<PathBuf>> {
    for dir in cwd.ancestors() {
        match fs::symlink_metadata(dir.join(".dvn")) {
            Ok(m) if m.is_dir() && !link(&m) => return Ok(Some(dir.to_path_buf())),
            Ok(_) => return Err(Error::conflict(".dvn is not an ordinary directory")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(None)
}
