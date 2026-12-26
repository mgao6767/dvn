//! Names for commits. A tag is a file with the ID of its commit, and it is never moved.
use crate::{Error, Repo, Result, bad, format::*, paths, repo::utc};
use std::{collections::BTreeMap, fs, io::ErrorKind, path::PathBuf};

/// A name for a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tag {
    pub name: String,
    /// The ID of the commit in full, with its time in UTC and its message.
    pub commit: String,
    pub time: String,
    pub message: String,
}
/// Whether a tag may have this name. It must not look like another revision, and it must
/// be a file name on every system.
fn check(name: &str) -> Result<()> {
    let wrong = |why: &str| Err(Error::invalid(format!("{name:?} cannot be a tag: {why}")));
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    let lower = name.to_ascii_lowercase();
    if !(1..=100).contains(&name.len())
        || !name.bytes().all(plain)
        || !name.as_bytes()[0].is_ascii_alphanumeric()
    {
        return wrong("use 1 to 100 of A-Z a-z 0-9 . _ - and start with a letter or a digit");
    }
    if name.ends_with('.') || lower.ends_with(".lock") {
        return wrong("it ends in . or .lock");
    }
    if lower == "head" {
        return wrong("that is the last commit");
    }
    if lower == "git" {
        return wrong("git: stands before revisions of Git");
    }
    if name.len() >= 8 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return wrong("it could be the ID of a commit");
    }
    match paths::component(name) {
        Ok(()) => Ok(()),
        Err(_) => wrong("Windows uses this name for a device"),
    }
}
/// The list of the tags, for a reader that cannot list a folder: a web server gives out
/// files by their names and says nothing of what a folder holds.
pub(crate) const LIST: &str = "info/tags";
/// The bytes of the list: a line `ID NAME` for each tag, in the byte order of the names.
pub(crate) fn listing(tags: &[(String, Id)]) -> Vec<u8> {
    let mut tags: Vec<&(String, Id)> = tags.iter().collect();
    tags.sort();
    let mut out = String::new();
    for (name, id) in tags {
        out += &format!("{} {name}\n", hex(id))
    }
    out.into_bytes()
}
/// The tags that a list names. Each line is as `listing` writes it, or the list is damaged.
pub(crate) fn listed(raw: &[u8]) -> Result<Vec<(String, Id)>> {
    let wrong = || bad("the list of tags is not as dvn writes it");
    let text = std::str::from_utf8(raw).map_err(|_| wrong())?;
    let mut all: Vec<(String, Id)> = Vec::new();
    for line in text.split_inclusive('\n') {
        let (id, name) = line
            .strip_suffix('\n')
            .and_then(|line| line.split_once(' '))
            .ok_or_else(wrong)?;
        if id.len() != 64
            || check(name).is_err()
            || all.last().is_some_and(|(last, _)| last.as_str() >= name)
        {
            return Err(wrong());
        }
        all.push((name.to_string(), parse(id).map_err(|_| wrong())?))
    }
    Ok(all)
}
impl Repo {
    /// Make the list of the tags say what the folder of the tags holds. It is written
    /// only if it says something else, and a repository without tags has none.
    pub(crate) fn note_tags(&self) -> Result<()> {
        let path = self.db.join(LIST);
        let want = listing(&self.tag_list());
        let have = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
            Ok(_) => read_small(&path)?,
        };
        if have == want {
            return Ok(());
        }
        let info = self.db.join("info");
        if want.is_empty() {
            fs::remove_file(&path)?;
            return sync_dir(&info);
        }
        if !info.try_exists()? {
            fs::create_dir(&info)?;
            sync_dir(&self.db)?
        }
        // Whole under another name first, so that a reader finds the old list or the new.
        let tmp = self.db.join("tmp").join(unique());
        let written = synced_new(&tmp, &want).and_then(|()| Ok(rename_entry(&tmp, &path, true)?));
        if let Err(e) = written {
            let _ = fs::remove_file(tmp);
            return Err(e);
        }
        sync_dir(&info)
    }
    /// What `dvn update-server-info` does, as in Git: write what a web server needs
    /// beside the repository itself to give it out, which is the list of the tags. dvn
    /// keeps the list by itself, so this is for a repository whose tags a dvn from
    /// before the list has changed.
    /// Returns how many tags the list has.
    pub fn update_server_info(&mut self) -> Result<u64> {
        self.mutation()?;
        self.note_tags()?;
        Ok(self.tag_list().len() as u64)
    }
    fn tag_dir(&self) -> PathBuf {
        self.db.join("tags")
    }
    /// The names of all tags in their order.
    pub(crate) fn tag_names(&self) -> Result<Vec<String>> {
        let dir = self.tag_dir();
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
            Ok(m) if !m.is_dir() || paths::link(&m) => {
                return Err(bad("unexpected repository entry tags"));
            }
            Ok(_) => {}
        }
        let mut names = Vec::new();
        for item in fs::read_dir(dir)? {
            let name = item?.file_name();
            names.extend(name.to_str().filter(|n| check(n).is_ok()).map(String::from))
        }
        names.sort();
        Ok(names)
    }
    fn read_tag(&self, name: &str) -> Result<Id> {
        let read = || {
            let raw = read_small(&self.tag_dir().join(name))?;
            parse(std::str::from_utf8(&raw).map_err(|_| bad("no ID"))?)
        };
        read().map_err(|_| {
            bad(format!("the tag {name} cannot be read"))
                .next("delete it", format!("dvn tag --delete {name}"))
        })
    }
    fn tag_of(&self, name: String, id: Id) -> Result<Tag> {
        let commit = self.commit_obj(id)?;
        Ok(Tag {
            name,
            commit: hex(&id),
            time: utc(commit.time),
            message: commit.message,
        })
    }
    /// The commit that a tag names, if there is this tag.
    pub(crate) fn tagged(&self, name: &str) -> Result<Option<Id>> {
        if check(name).is_err() || !self.tag_names()?.iter().any(|n| n == name) {
            return Ok(None);
        }
        let id = self.read_tag(name)?;
        if self.commit_obj(id).is_ok() {
            return Ok(Some(id));
        }
        Err(
            bad(format!("the tag {name} names a commit that is not here"))
                .next("delete it", format!("dvn tag --delete {name}")),
        )
    }
    /// The commits that tags name, without the tags that cannot be read.
    pub(crate) fn tag_commits(&self) -> Vec<Id> {
        let names = self.tag_names().unwrap_or_default();
        names
            .iter()
            .filter_map(|name| self.read_tag(name).ok())
            .collect()
    }
    /// The names of every commit that has a tag.
    pub(crate) fn tags_by_commit(&self) -> Result<BTreeMap<Id, Vec<String>>> {
        let mut all: BTreeMap<Id, Vec<String>> = BTreeMap::new();
        for name in self.tag_names()? {
            all.entry(self.read_tag(&name)?).or_default().push(name)
        }
        Ok(all)
    }
    /// All tags, by name.
    pub fn tags(&self) -> Result<Vec<Tag>> {
        let names = self.tag_names()?.into_iter();
        let tag = |name: String| {
            let id = self.read_tag(&name)?;
            self.tag_of(name, id)
        };
        names.map(tag).collect()
    }
    /// Give a commit a name, which then works wherever a revision does. A tag that exists is
    /// not moved.
    pub fn tag(&mut self, name: &str, rev: &str) -> Result<Tag> {
        self.mutation()?;
        check(name)?;
        let id = self.resolve(rev)?;
        let exists = |old: &str| {
            Error::conflict(format!("there is a tag {old} already"))
                .named("tag-exists")
                .next("list the tags", "dvn tag")
        };
        let mut names = self.tag_names()?.into_iter();
        if let Some(old) = names.find(|old| old.eq_ignore_ascii_case(name)) {
            return Err(exists(&old));
        }
        // One name for two things would have to be guessed at. With a lock the branches
        // are those of Git, and dvn has none of its own.
        if self.locked()?.is_none() {
            self.free_of_branches(name)?
        }
        let tag = self.tag_of(name.to_string(), id)?;
        self.write_tag(name, id)?;
        Ok(tag)
    }
    /// Every tag that can be read, with its commit.
    pub(crate) fn tag_list(&self) -> Vec<(String, Id)> {
        let names = self.tag_names().unwrap_or_default().into_iter();
        names
            .filter_map(|name| Some((self.read_tag(&name).ok()?, name)))
            .map(|(id, name)| (name, id))
            .collect()
    }
    /// Write a tag whose name is free and whose commit is here.
    pub(crate) fn write_tag(&self, name: &str, id: Id) -> Result<()> {
        check(name)?;
        let dir = self.tag_dir();
        if !dir.try_exists()? {
            fs::create_dir(&dir)?;
            sync_dir(&self.db)?
        }
        // An unfinished file must not be among the tags, where its name could be one.
        let tmp = self.db.join("tmp").join(unique());
        let written = synced_new(&tmp, hex(&id).as_bytes())
            .and_then(|()| Ok(rename_entry(&tmp, &dir.join(name), false)?));
        if let Err(e) = written {
            let _ = fs::remove_file(tmp);
            return Err(e);
        }
        sync_dir(&dir)?;
        stop("tag-listed");
        self.note_tags()
    }
    /// Remove a tag, and say what it named. The commit stays.
    pub fn untag(&mut self, name: &str) -> Result<Tag> {
        self.mutation()?;
        if !self.tag_names()?.iter().any(|n| n == name) {
            return Err(Error::invalid(format!("there is no tag {name}"))
                .named("unknown-revision")
                .next("list the tags", "dvn tag"));
        }
        // A damaged tag can be removed as well.
        let id = self.read_tag(name).ok();
        let tag = id.and_then(|id| self.tag_of(name.to_string(), id).ok());
        fs::remove_file(self.tag_dir().join(name))?;
        sync_dir(&self.tag_dir())?;
        stop("tag-listed");
        self.note_tags()?;
        Ok(tag.unwrap_or_else(|| Tag {
            name: name.to_string(),
            commit: id.map(|id| hex(&id)).unwrap_or_default(),
            time: String::new(),
            message: String::new(),
        }))
    }
}
