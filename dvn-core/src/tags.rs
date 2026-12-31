//! A tag stores one commit ID. A forced push can replace it.
use crate::repo::{Journal, Transaction};
use crate::{Error, Repo, Result, bad, format::*, paths, repo::utc};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::ErrorKind,
    path::PathBuf,
};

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
pub(crate) fn check(name: &str) -> Result<()> {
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
pub(crate) struct Update {
    pub name: String,
    pub old: Option<Id>,
    pub new: Id,
}

impl Update {
    /// A retry can find the intended value already installed. Even a forced
    /// replacement is only authorized against the original tag.
    fn pending(&self, repo: &Repo, existing: Option<&str>) -> Result<bool> {
        if existing.is_none_or(|name| name == self.name) {
            let have = existing.map(|name| repo.read_tag(name)).transpose()?;
            if have == Some(self.new) {
                return Ok(false);
            }
            if have == self.old {
                return Ok(true);
            }
        }
        Err(bad(format!(
            "the tag {} changed during the update",
            self.name
        )))
    }
}

/// Branches and tags share one case-insensitive namespace. Check the
/// proposed batch before transfer and again against the state we publish.
pub(crate) fn check_names<'a, 'b>(
    branches: impl Iterator<Item = &'a str>,
    tags: impl Iterator<Item = &'b str>,
) -> Result<()> {
    let mut tags = tags.peekable();
    if tags.peek().is_none() {
        return Ok(());
    }
    let mut taken: BTreeSet<_> = branches.map(str::to_ascii_lowercase).collect();
    for name in tags {
        check(name)?;
        if !taken.insert(name.to_ascii_lowercase()) {
            return Err(Error::conflict(format!("{name} is already taken")).named("name-taken"));
        }
    }
    Ok(())
}

pub(crate) fn by_name(tags: &[(String, Id)]) -> Result<BTreeMap<String, &(String, Id)>> {
    let mut names = BTreeMap::new();
    for tag in tags {
        check(&tag.0)?;
        if names.insert(tag.0.to_ascii_lowercase(), tag).is_some() {
            return Err(bad(format!("duplicate tag {}", tag.0)));
        }
    }
    Ok(names)
}

/// The list of the tags, for a reader that cannot list a folder: a web server gives out
/// files by their names and says nothing of what a folder holds.
pub(crate) const LIST: &str = "info/tags";
/// The bytes of the list: a line `ID NAME` for each tag, in the byte order of the names.
fn listing(tags: &[(String, Id)]) -> Vec<u8> {
    // read_tag_refs preserves the byte order of tag_names.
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
        // An automatic refresh follows publication. Keep the last complete
        // list until all tags are readable, including during tag deletion.
        let Ok(tags) = self.read_tag_refs() else {
            return Ok(());
        };
        // Ordinary state updates also finish interrupted tag changes. If
        // nothing changed, avoid opening every tagged commit on every write.
        if let Some(bytes) = self.changed_listing(&tags)?
            && self.check_tag_targets(&tags).is_ok()
        {
            self.write_tag_list(&bytes)?;
        }
        Ok(())
    }
    fn changed_listing(&self, tags: &[(String, Id)]) -> Result<Option<Vec<u8>>> {
        let path = self.db.join(LIST);
        let want = listing(tags);
        let have = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
            Ok(_) => read_small(&path)?,
        };
        Ok((have != want).then_some(want))
    }
    fn write_tag_list(&self, want: &[u8]) -> Result<()> {
        let path = self.db.join(LIST);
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
        install_bytes(&tmp, &path, want, true)?;
        sync_dir(&info)
    }
    /// What `dvn update-server-info` does, as in Git: write what a web server needs
    /// beside the repository itself to give it out, which is the list of the tags. dvn
    /// keeps the list by itself, so this is for a repository whose tags a dvn from
    /// before the list has changed.
    /// Returns how many tags the list has.
    pub fn update_server_info(&mut self) -> Result<u64> {
        self.mutation()?;
        let tags = self.tag_refs()?;
        if let Some(bytes) = self.changed_listing(&tags)? {
            self.write_tag_list(&bytes)?;
        }
        Ok(tags.len() as u64)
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
        let name = name.strip_prefix("refs/tags/").unwrap_or(name);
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
        for (name, id) in self.read_tag_refs()? {
            all.entry(id).or_default().push(name)
        }
        Ok(all)
    }
    /// All tags, by name.
    pub fn tags(&self) -> Result<Vec<Tag>> {
        self.read_tag_refs()?
            .into_iter()
            .map(|(name, id)| self.tag_of(name, id))
            .collect()
    }
    /// Give a commit a name, which then works wherever a revision does. A tag that exists is
    /// not moved.
    pub fn tag(&mut self, name: &str, rev: &str) -> Result<Tag> {
        self.mutation()?;
        check(name)?;
        // Older repositories may have one. Keep it visible and removable.
        if name.contains("..") {
            return Err(
                Error::invalid(format!("{name:?} looks like a revision range")).named("bad-name"),
            );
        }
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
        if self.git.merges.contains_key(&id) {
            self.store_merges()?;
        }
        let tag = self.tag_of(name.to_string(), id)?;
        self.write_tag(name, id, false)?;
        self.note_tags()?;
        Ok(tag)
    }
    /// Never publish a partial set of names when a tag cannot be read.
    pub(crate) fn tag_refs(&self) -> Result<Vec<(String, Id)>> {
        let refs = self.read_tag_refs()?;
        self.check_tag_targets(&refs)?;
        Ok(refs)
    }
    fn read_tag_refs(&self) -> Result<Vec<(String, Id)>> {
        self.tag_names()?
            .into_iter()
            .map(|name| {
                let id = self.read_tag(&name)?;
                Ok((name, id))
            })
            .collect()
    }
    fn check_tag_targets(&self, tags: &[(String, Id)]) -> Result<()> {
        let mut checked = BTreeSet::new();
        for (name, id) in tags {
            if checked.insert(*id) {
                self.commit_obj(*id).map_err(|e| {
                    e.told(|why| format!("the tag {name} names an unreadable commit: {why}"))
                })?;
            }
        }
        Ok(())
    }
    // Keep the spelling of an existing tag, also on case-sensitive systems.
    fn write_tag(&self, name: &str, id: Id, replace: bool) -> Result<()> {
        check(name)?;
        let dir = self.tag_dir();
        if !dir.try_exists()? {
            fs::create_dir(&dir)?;
            sync_dir(&self.db)?
        }
        // An unfinished file must not be among the tags, where its name could be one.
        let tmp = self.db.join("tmp").join(unique());
        install_bytes(&tmp, &dir.join(name), hex(&id).as_bytes(), replace)?;
        sync_dir(&dir)?;
        stop("tag-listed");
        Ok(())
    }
    // HEAD commits the batch. The loose names are materialized under the writer
    // lock. A stop on either side of HEAD is unambiguous on the next open.
    pub(crate) fn publish_refs(
        &mut self,
        mut staged: crate::repo::StagedState,
        tags: Vec<Update>,
        point: &str,
    ) -> Result<Vec<String>> {
        if tags.is_empty() {
            self.publish_state(staged, None)?;
            return Ok(Vec::new());
        }
        let mut plan = self.state_id.to_vec();
        plan.extend(staged.id());
        for tag in &tags {
            string(&mut plan, &tag.name)?;
            opt(&mut plan, tag.old);
            plan.extend(tag.new);
        }
        self.check_tags(&tags, staged.state())?;
        let journal = staged.record_journal(self, Transaction::References, &frame(b'R', &plan)?)?;
        self.publish_state(staged, None)?;
        stop(point);
        self.finish_tags(journal, &tags)?;
        Ok(tags.into_iter().map(|tag| tag.name).collect())
    }
    pub(crate) fn recover_refs(&self) -> Result<()> {
        let raw = read_small(&Transaction::References.path(&self.db))?;
        let journal = Transaction::References.journal(&raw);
        let mut r = Reader(unframe(&raw, b'R', None)?);
        let old = r.id()?;
        let new = r.id()?;
        if old == self.state_id {
            return self.finish_tags(journal, &[]);
        }
        if new != self.state_id {
            return Err(bad("pending references belong to a different state"));
        }
        let mut tags = Vec::new();
        while !r.0.is_empty() {
            tags.push(Update {
                name: r.string()?,
                old: r.opt()?,
                new: r.id()?,
            });
        }
        self.check_tags(&tags, &self.state)?;
        self.finish_tags(journal, &tags)
    }
    fn check_tags(&self, tags: &[Update], state: &crate::model::State) -> Result<()> {
        check_names(
            state.branch_names(),
            tags.iter().map(|tag| tag.name.as_str()),
        )?;
        let names: BTreeMap<_, _> = self
            .tag_names()?
            .into_iter()
            .map(|name| (name.to_ascii_lowercase(), name))
            .collect();
        for tag in tags {
            let lower = tag.name.to_ascii_lowercase();
            tag.pending(self, names.get(&lower).map(String::as_str))?;
            self.commit_obj(tag.new)?;
        }
        Ok(())
    }
    fn finish_tags(&self, journal: Journal, tags: &[Update]) -> Result<()> {
        if !tags.is_empty() {
            let check_pending = journal.watch(self)?;
            let dir = self.tag_dir();
            for tag in tags {
                check_pending()?;
                let present = dir.join(&tag.name).try_exists()?;
                if tag.pending(self, present.then_some(tag.name.as_str()))? {
                    self.write_tag(&tag.name, tag.new, tag.old.is_some())?;
                }
            }
            check_pending()?;
            self.note_tags()?;
        }
        journal.retire(self)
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
