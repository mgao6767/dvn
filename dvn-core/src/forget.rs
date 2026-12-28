//! Content that was taken out of the history on purpose: data whose licence ended, or that
//! a person asked to have removed.
//!
//! Commits keep their IDs, and they keep the name, the ID and the size of what was
//! forgotten. So the history still says what was there, and the ID still proves it of a
//! copy that turns up. Only the content goes: the list of its chunks, and every chunk that
//! no other content needs.
//!
//! `forgotten` lists the IDs. It is written before anything is removed, so a forgetting
//! that was stopped is one that `gc` finishes. Without the list the same history would be
//! damaged, and that is how a version of dvn from before takes it.
use crate::model::HEADS;
use crate::{
    Error, Repo, Result, bad,
    format::*,
    json::{self, Object},
    lock::not_held,
    model::{State, Tree, load_tree},
    paint::{Paint, Tone},
    rows::{self, group},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    path::Path,
};

fn label(path: &str) -> String {
    rows::show(path.as_bytes(), usize::MAX)
}

const NAME: &str = "forgotten";
const KIND: u8 = b'G';

/// The contents that were forgotten. A list that cannot be read is damage: what it names
/// could not be told from content that was lost.
pub(crate) fn load(db: &Path) -> Result<BTreeSet<Id>> {
    let path = db.join(NAME);
    if !path.is_file() {
        return Ok(BTreeSet::new());
    }
    parse(&read_small(&path)?)
}
/// The list from the bytes of its file.
pub(crate) fn parse(raw: &[u8]) -> Result<BTreeSet<Id>> {
    let mut r = Reader(unframe(raw, KIND, None)?);
    let mut all = BTreeSet::new();
    for _ in 0..r.u64()? {
        let id = r.id()?;
        if all.last().is_some_and(|last| *last >= id) {
            return Err(bad("the forgotten contents are not in order"));
        }
        all.insert(id);
    }
    r.end()?;
    Ok(all)
}
pub(crate) fn save(db: &Path, all: &BTreeSet<Id>) -> Result<()> {
    let mut v = (all.len() as u64).to_le_bytes().to_vec();
    for id in all {
        v.extend(id)
    }
    publish(&db.join(NAME), &frame(KIND, &v)?)
}

/// The versions of one file that are forgotten.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ForgottenFile {
    pub path: String,
    pub versions: u64,
    /// The bytes of these versions as files.
    pub bytes: u64,
}
/// What `forget` removes, or would remove.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Forgotten {
    /// Whether it is done. Otherwise this is only what would be forgotten.
    pub done: bool,
    pub files: Vec<ForgottenFile>,
    /// Other files that held the same content in some commit. It goes there too.
    pub also: Vec<String>,
    /// Files with an older version that stays, and where its content is still needed: a
    /// file of the last commit, a branch, the index or `dvn.lock`.
    pub stays: Vec<(String, String)>,
    /// Files of which a version that goes is named elsewhere, as by a branch of Git, and by
    /// what.
    pub named: Vec<(String, Vec<String>)>,
    /// Files that would be lost from the stash, with the revisions that hold them.
    pub stashed: Vec<(String, Vec<String>)>,
    /// Bytes that the repository takes less on the disk.
    pub freed: u64,
    /// The names that were given, for the command that does it.
    asked: Vec<String>,
}
impl Forgotten {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let mut out = String::new();
        if self.files.is_empty() {
            out.push_str("nothing to forget\n");
        }
        let head = match self.done {
            true => paint.head(Tone::Bad, "forgotten:"),
            false => paint.strong("would forget:"),
        };
        for file in &self.files {
            let versions = match file.versions {
                1 => "1 version".to_string(),
                n => format!("{} versions", group(n)),
            };
            let _ = writeln!(
                out,
                "{head} {versions} of {}, {} bytes",
                label(&file.path),
                group(file.bytes)
            );
        }
        for path in &self.also {
            let _ = writeln!(
                out,
                "  {} held the same content, which goes there too",
                label(path)
            );
        }
        for (path, holder) in &self.stays {
            let _ = writeln!(
                out,
                "  an older version of {} stays: it is the content of {} now",
                label(path),
                label(holder)
            );
        }
        for (path, by) in &self.stashed {
            let action = if self.done { "lost" } else { "would lose" };
            for name in by {
                let _ = writeln!(out, "  {name} {action} its copy of {}", label(path));
            }
        }
        for (path, by) in &self.named {
            let goes = match self.done {
                true => "is gone",
                false => "goes",
            };
            let mut names: Vec<String> = by.iter().take(4).map(|name| label(name)).collect();
            if by.len() > 4 {
                names.push(format!("{} more", group(by.len() as u64 - 4)))
            }
            let _ = writeln!(
                out,
                "  Git still names a version of {} that {goes}: {}",
                label(path),
                names.join(", ")
            );
        }
        match self.done {
            true => {
                let _ = writeln!(out, "freed: {} bytes on the disk", group(self.freed));
            }
            false if !self.files.is_empty() => {
                let names: Vec<String> = self.asked.iter().map(|p| crate::word(p)).collect();
                let _ = writeln!(
                    out,
                    "nothing is forgotten yet. HEAD, local branches, the index and dvn.lock keep their copies.\n  forget them for good: dvn forget --force -- {}",
                    names.join(" ")
                );
            }
            false => {}
        }
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        for file in &self.files {
            let mut line = Object::new("file");
            line.text("path", &file.path)
                .number("versions", file.versions)
                .number("bytes", file.bytes);
            let _ = writeln!(out, "{}", line.line());
        }
        for (path, holder) in &self.stays {
            let mut line = Object::new("stays");
            line.text("path", path).text("content_of", holder);
            let _ = writeln!(out, "{}", line.line());
        }
        for (kind, paths) in [("stashed", &self.stashed), ("named", &self.named)] {
            for (path, by) in paths {
                let mut line = Object::new(kind);
                line.text("path", path)
                    .raw("by", &json::list(by.iter().map(|name| json::quote(name))));
                let _ = writeln!(out, "{}", line.line());
            }
        }
        let mut end = json::end();
        end.flag("forgotten", self.done)
            .number("versions", self.files.iter().map(|f| f.versions).sum())
            .number("bytes", self.files.iter().map(|f| f.bytes).sum())
            .raw(
                "also",
                &json::list(self.also.iter().map(|p| json::quote(p))),
            )
            .number("freed", self.freed);
        out + &end.line() + "\n"
    }
}

impl Repo {
    /// In addition to HEAD, the next version and the tips of other local branches
    /// keep their content. A remote tracking branch can have missing files.
    fn other_tips(&self, mut visit: impl FnMut(&str, &Tree)) -> Result<()> {
        visit(crate::index::INDEX, &self.state.staged);
        for (name, &id) in &self.state.refs {
            if let Some(branch) = name.strip_prefix(HEADS)
                && Some(id) != self.state.tip
            {
                visit(branch, &self.tree(Some(id))?);
            }
        }
        Ok(())
    }
    /// A commit that holds a content again ends its being forgotten. The commit comes
    /// first, so this is also what puts things right after one that was stopped in between.
    pub(crate) fn reconcile(&mut self) -> Result<()> {
        if self.forgotten.is_empty() {
            return Ok(());
        }
        let before = self.forgotten.len();
        let mut back = BTreeSet::new();
        let mut held = |_: &str, tree: &Tree| {
            back.extend(
                tree.values()
                    .filter(|id| self.forgotten.contains(*id))
                    .copied(),
            );
        };
        held("HEAD", &self.tree(self.state.tip)?);
        self.other_tips(held)?;
        for id in back {
            self.forgotten.remove(&id);
        }
        if self.forgotten.len() != before && self.writable {
            save(&self.db, &self.forgotten)?
        }
        Ok(())
    }
    /// A branch names only a commit whose files are all here: what a branch names counts
    /// as held, so a name for a commit with forgotten content would say that it is back.
    pub(crate) fn whole_at(&self, commit: Id) -> Result<()> {
        if self.forgotten.is_empty() {
            return Ok(());
        }
        for (path, id) in self.tree(Some(commit))? {
            if self.forgotten.contains(&id) {
                return Err(self.lacking(Some(id), &path, &hex(&commit)));
            }
        }
        Ok(())
    }
    /// A change of names cannot bring bytes back. Once the state is published,
    /// reconcile treats the index and the tips of local branches as whole.
    pub(crate) fn check_tips(&self, state: &State) -> Result<()> {
        if self.forgotten.is_empty() {
            return Ok(());
        }
        for (path, &file) in &state.staged {
            if self.forgotten.contains(&file) {
                return Err(self.lacking(Some(file), path, "the proposed index"));
            }
        }
        if let Some(tip) = state.tip
            && state.tip != self.state.tip
        {
            self.whole_at(tip)?;
        }
        for (name, &tip) in &state.refs {
            if name.starts_with(HEADS)
                && Some(tip) != state.tip
                && self.state.refs.get(name) != Some(&tip)
            {
                self.whole_at(tip)?;
            }
        }
        Ok(())
    }
    /// The error for a content that is not here: it was forgotten, or it never came.
    pub(crate) fn lacking(&self, id: Option<Id>, path: &str, from: &str) -> Error {
        if !id.is_some_and(|id| self.forgotten.contains(&id)) {
            return not_held(path, from);
        }
        let from = match from.len() == 64 && from.bytes().all(|b| b.is_ascii_hexdigit()) {
            true => &from[..12],
            false => from,
        };
        Error::invalid(format!(
            "{path} in {from} was forgotten with dvn forget, and its content is not in the history any more"
        ))
        .named("forgotten")
        .about(path)
    }
    /// Take out of the history every version of these files, or of the files in these
    /// folders, except what HEAD, local branches, the index or `dvn.lock` hold.
    /// The working files are left alone.
    ///
    /// Without `really` nothing changes, and the answer is what would be forgotten.
    pub fn forget(&mut self, selected: &[String], really: bool) -> Result<Forgotten> {
        self.forget_beside(selected, really, &[])
    }
    /// The same, and the answer says which of these locks name a version that goes. Each
    /// comes with the name of what has it, such as a branch of Git. They keep nothing: this
    /// is for data that must not stay.
    pub fn forget_beside(
        &mut self,
        selected: &[String],
        really: bool,
        beside: &[(String, crate::Lock)],
    ) -> Result<Forgotten> {
        if really {
            self.mutation()?
        }
        let last = self.tree(self.state.tip)?;
        let mut keep: BTreeMap<Id, Vec<String>> = BTreeMap::new();
        for (path, &id) in &last {
            keep.entry(id).or_default().push(path.clone());
        }
        self.other_tips(|name, tree| {
            for (path, &id) in tree {
                let holder = match name {
                    crate::index::INDEX => format!("staged {path}"),
                    _ => format!("{name}:{path}"),
                };
                keep.entry(id).or_default().push(holder);
            }
        })?;
        if let Some(lock) = self.locked()? {
            for id in lock.tree()?.into_values() {
                keep.entry(id)
                    .or_default()
                    .push(crate::Lock::NAME.to_string());
            }
        }
        let under = |path: &str, name: &str| {
            let rest = path.strip_prefix(name);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let manifests = self.db.join("manifests");
        // Every tree once, the newest first.
        let trees = || -> Result<Vec<Id>> {
            let (mut all, mut seen) = (Vec::new(), BTreeSet::new());
            self.walk_kept(
                true,
                |id| self.commit_obj(id),
                |_, commit| {
                    if seen.insert(commit.tree) {
                        all.push(commit.tree)
                    }
                },
            )?;
            Ok(all)
        };
        let trees = trees()?;
        let mut found: BTreeMap<String, BTreeSet<Id>> = BTreeMap::new();
        let mut known = vec![false; selected.len()];
        let mut stays = BTreeSet::new();
        for tree in &trees {
            for (path, id) in load_tree(&manifests, *tree)? {
                let mut chosen = false;
                for (name, known) in selected.iter().zip(&mut known) {
                    if under(&path, name) {
                        (chosen, *known) = (true, true)
                    }
                }
                if !chosen || self.forgotten.contains(&id) {
                    continue;
                }
                if let Some(holders) = keep.get(&id) {
                    if last.get(&path) != Some(&id) {
                        stays.extend(holders.iter().map(|h| (path.clone(), h.clone())));
                    }
                } else {
                    found.entry(path).or_default().insert(id);
                }
            }
        }
        if let Some(at) = known.iter().position(|known| !known) {
            let name = &selected[at];
            return Err(Error::invalid(format!("no commit has a file {name}"))
                .named("unknown-path")
                .about(name.clone())
                .next(
                    "list the commits of a file",
                    format!("dvn log -- {}", crate::word(name)),
                ));
        }
        let gone: BTreeSet<Id> = found.values().flatten().copied().collect();
        let mut also = BTreeSet::new();
        if !gone.is_empty() {
            for tree in &trees {
                for (path, id) in load_tree(&manifests, *tree)? {
                    if gone.contains(&id) && !found.get(&path).is_some_and(|ids| ids.contains(&id))
                    {
                        also.insert(path);
                    }
                }
            }
        }
        let mut files = Vec::with_capacity(found.len());
        for (path, ids) in found {
            let mut bytes = 0;
            for id in &ids {
                bytes += self.file_size(*id)?
            }
            files.push(ForgottenFile {
                path,
                versions: ids.len() as u64,
                bytes,
            })
        }
        let mut named: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, lock) in beside {
            // A lock that makes no sense names nothing.
            for (path, id) in lock.tree().unwrap_or_default() {
                if gone.contains(&id) {
                    named.entry(path).or_default().push(name.clone())
                }
            }
        }
        // The working copy, the index and any untracked files have separate
        // commits in a stash. Forget can remove a version held only there.
        let mut stashed: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if !gone.is_empty() {
            for (n, &id) in self.state.stash.iter().enumerate() {
                let commit = self.commit_obj(id)?;
                for (i, rev) in std::iter::once(id).chain(commit.merged).enumerate() {
                    let mut name = format!("stash@{{{n}}}");
                    if i != 0 {
                        let _ = write!(name, "^{}", i + 1);
                    }
                    for (path, file) in self.tree(Some(rev))? {
                        if gone.contains(&file) {
                            stashed.entry(path).or_default().push(name.clone());
                        }
                    }
                }
            }
        }
        let mut answer = Forgotten {
            done: false,
            stashed: stashed.into_iter().collect(),
            named: named.into_iter().collect(),
            files,
            also: also.into_iter().collect(),
            stays: stays.into_iter().collect(),
            freed: 0,
            asked: selected.to_vec(),
        };
        if !really {
            return Ok(answer);
        }
        if !gone.is_empty() {
            crate::identity::remember(self, &gone)?;
            self.forgotten.extend(gone);
            save(&self.db, &self.forgotten)?;
            stop("forget-listed");
        }
        // Also with nothing new: an earlier forgetting may have been stopped here.
        if !self.forgotten.is_empty() {
            let removed = self.gc(false)?;
            answer.freed = removed.bytes + removed.packed_bytes;
        }
        answer.done = true;
        Ok(answer)
    }
}
