//! How versions get from one repository to another: in one file, or through a folder that
//! both can reach.
//!
//! What travels is content, not commits. Every repository keeps its own single line of
//! commits, and nothing here merges two lines. The ID of a file depends on its content
//! alone, so it is the same everywhere, and a version that arrives is added to the line as
//! a commit of its own that says where it comes from.
//!
//! A folder that takes versions holds only files that are named by the ID of what they
//! hold and that are never written again:
//!
//! - `pushes`: one record for each time that versions were sent. It names the versions and
//!   the packs that came with them. It is written last, so what was stopped before leaves
//!   files that nobody reads.
//! - `packs`: the chunks, in the form of the packs of a repository. A chunk may be stored
//!   as its difference from others, and those may lie in the packs of another record, or
//!   for a bundle that leaves out what its receiver has, with the receiver. Whoever takes
//!   a chunk in finds what it builds on first, and reads it whole before any commit names
//!   it.
//! - `manifests`: the lists of files and of their chunks.
//! - `forgotten`: records of contents that were taken out for good.
//!
//! Two people who send at the same time write different files, or the same file with the
//! same bytes. A bundle is such a folder in one file.

use crate::{
    Error, LockState, Paint, Repo, Result, bad,
    format::*,
    json,
    model::{Commit, Tree, load_tree, save_tree, tree_id},
    pack::{FAR, NEAR, Store},
    pages,
    repo::utc,
    report::files,
    rows::group,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs::{self, File},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
};

const PUSHES: &str = "pushes";
const MANIFESTS: &str = "manifests";
const PACKS: &str = "packs";
const GONE: &str = "forgotten";
const TMP: &str = "tmp";
/// The first name in a bundle.
const BUNDLE: &str = "dvn-bundle-1";
/// The file in a repository that lists its remotes.
const REMOTES: &str = "remotes";
const SENT: u8 = b'U';
const TOMB: u8 = b'X';
/// The note of a commit that names the commit it was made from elsewhere, and the one that
/// says when that was.
const FROM: &str = "from";
const MADE: &str = "made";
/// The note of the commit that ends what was taken in.
const TOOK: &str = "took";

fn list(v: &mut Vec<u8>, ids: &[Id]) {
    v.extend((ids.len() as u64).to_le_bytes());
    ids.iter().for_each(|id| v.extend(id))
}
fn listed(r: &mut Reader) -> Result<Vec<Id>> {
    let mut all = Vec::new();
    for _ in 0..r.u64()? {
        all.push(r.id()?)
    }
    Ok(all)
}

/// One version that travels.
#[derive(Clone)]
struct One {
    tree: Id,
    message: String,
    notes: BTreeMap<String, String>,
}
impl One {
    /// What tells it from every other version: the commit that it was first, or without one
    /// its files.
    fn key(&self) -> Id {
        self.first().unwrap_or(self.tree)
    }
    /// The commit that it was first.
    fn first(&self) -> Option<Id> {
        self.notes.get(FROM).and_then(|text| parse(text).ok())
    }
}
/// What was sent at one time.
#[derive(Clone, Default)]
struct Unit {
    profile: u32,
    compact: bool,
    packs: Vec<Id>,
    versions: Vec<One>,
    /// The contents that are whole in the folder with this.
    files: Vec<Id>,
    /// For a bundle that leaves out what the receiver has: the versions that it must have.
    since: Vec<String>,
    /// The records of forgotten contents that were there when this was written.
    knew: Vec<Id>,
    /// Earlier records whose contents this one made whole again.
    repairs: Vec<Id>,
}
impl Unit {
    fn encode(&self) -> Result<Vec<u8>> {
        let mut v = 1u64.to_le_bytes().to_vec();
        v.extend(self.profile.to_le_bytes());
        v.push(self.compact.into());
        list(&mut v, &self.packs);
        v.extend((self.versions.len() as u64).to_le_bytes());
        for one in &self.versions {
            v.extend(one.tree);
            string(&mut v, &one.message)?;
            v.extend((one.notes.len() as u64).to_le_bytes());
            for (name, text) in &one.notes {
                string(&mut v, name)?;
                string(&mut v, text)?;
            }
        }
        list(&mut v, &self.files);
        v.extend((self.since.len() as u64).to_le_bytes());
        for label in &self.since {
            string(&mut v, label)?
        }
        list(&mut v, &self.knew);
        list(&mut v, &self.repairs);
        Ok(v)
    }
    fn decode(raw: &[u8]) -> Result<Self> {
        let mut r = Reader(raw);
        if r.u64()? != 1 {
            return Err(Error::unsupported(
                "this was written by a newer dvn, and this one cannot read it",
            )
            .named("newer-format"));
        }
        let profile = r.u32()?;
        let compact = r.take(1)?[0] != 0;
        let packs = listed(&mut r)?;
        let mut versions = Vec::new();
        for _ in 0..r.u64()? {
            let (tree, message) = (r.id()?, r.string()?);
            let mut notes = BTreeMap::new();
            for _ in 0..r.u64()? {
                notes.insert(r.string()?, r.string()?);
            }
            versions.push(One {
                tree,
                message,
                notes,
            })
        }
        let files = listed(&mut r)?;
        let mut since = Vec::new();
        for _ in 0..r.u64()? {
            since.push(r.string()?)
        }
        let (knew, repairs) = (listed(&mut r)?, listed(&mut r)?);
        r.end()?;
        Ok(Self {
            profile,
            compact,
            packs,
            versions,
            files,
            since,
            knew,
            repairs,
        })
    }
}
/// Contents that were taken out of a folder for good, and the records that were there then.
struct Tomb {
    files: Vec<Id>,
    seen: Vec<Id>,
}
impl Tomb {
    fn encode(&self) -> Vec<u8> {
        let mut v = Vec::new();
        list(&mut v, &self.files);
        list(&mut v, &self.seen);
        v
    }
    fn decode(raw: &[u8]) -> Result<Self> {
        let mut r = Reader(raw);
        let (files, seen) = (listed(&mut r)?, listed(&mut r)?);
        r.end()?;
        Ok(Self { files, seen })
    }
}
/// The records of one kind in a folder, by their ID. A file with another name is not one
/// of them: a service that keeps the folder the same on several machines may leave its own
/// there. One that cannot be read counts as not there yet, and `broken` says how many.
fn records(dir: &Path, kind: u8, broken: &mut u64) -> Result<Vec<(Id, Vec<u8>)>> {
    let mut all = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(all),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let name = entry?.file_name();
        let Some(id) = name.to_str().and_then(|name| parse(name).ok()) else {
            continue;
        };
        match get(dir, kind, id) {
            Ok(raw) => all.push((id, raw)),
            Err(_) => *broken += 1,
        }
    }
    all.sort();
    Ok(all)
}
/// What a folder holds.
struct Folder {
    units: Vec<(Id, Unit)>,
    tombs: Vec<(Id, Tomb)>,
    /// The contents that were taken out of it for good.
    gone: BTreeSet<Id>,
    /// Records that cannot be read, or not yet.
    broken: u64,
    /// Those of them that say what was taken out for good.
    hidden: u64,
}
impl Folder {
    fn open(dir: &Path) -> Result<Self> {
        let mut broken = 0;
        let mut units = Vec::new();
        for (id, raw) in records(&dir.join(PUSHES), SENT, &mut broken)? {
            units.push((id, Unit::decode(&raw)?))
        }
        let mut tombs = Vec::new();
        let mut hidden = 0;
        for (id, raw) in records(&dir.join(GONE), TOMB, &mut hidden)? {
            tombs.push((id, Tomb::decode(&raw)?))
        }
        let gone = tombs
            .iter()
            .flat_map(|(_, tomb)| tomb.files.iter().copied());
        Ok(Self {
            gone: gone.collect(),
            units,
            tombs,
            broken: broken + hidden,
            hidden,
        })
    }
    /// The records whose contents may have lost chunks: they were written beside a
    /// forgetting that did not see them, and nothing has made them whole since.
    fn doubtful(&self) -> Vec<Id> {
        let mut all = Vec::new();
        for (id, unit) in &self.units {
            let unseen = self.tombs.iter().filter(|(tomb, t)| {
                !t.seen.contains(id) && !unit.knew.contains(tomb) && !t.files.is_empty()
            });
            let open = unseen.into_iter().any(|(tomb, _)| {
                !self
                    .units
                    .iter()
                    .any(|(_, other)| other.repairs.contains(id) && other.knew.contains(tomb))
            });
            if open {
                all.push(*id)
            }
        }
        all
    }
}
/// The packs of every record, as far as they can be read.
fn stores(dir: &Path, folder: &Folder, repo: &Repo) -> Vec<Option<Store>> {
    let packs = dir.join(PACKS);
    let load = |unit: &Unit| {
        let store = Store::load(&packs, &unit.packs, repo.profile, repo.compact).ok()?;
        Some(store.with_dense(repo.dense).limited(repo.limits))
    };
    folder.units.iter().map(|(_, unit)| load(unit)).collect()
}
/// Finds out which chunks can be read: from the packs of a folder, with all that they
/// build on, there or here.
struct Finder<'a> {
    sources: &'a [Option<Store>],
    here: Option<&'a Store>,
    known: HashMap<Id, bool>,
    /// The sources that something was found in.
    used: BTreeSet<usize>,
}
impl<'a> Finder<'a> {
    fn new(sources: &'a [Option<Store>], here: Option<&'a Store>) -> Self {
        Self {
            sources,
            here,
            known: HashMap::new(),
            used: BTreeSet::new(),
        }
    }
    fn has(&mut self, id: Id) -> bool {
        self.reach(id, FAR)
    }
    fn reach(&mut self, id: Id, deeper: u8) -> bool {
        if let Some(known) = self.known.get(&id) {
            return *known;
        }
        let mut found = self
            .here
            .is_some_and(|here| here.contains(&id).unwrap_or(false));
        for n in 0..self.sources.len() {
            if found {
                break;
            }
            let bases = self.sources[n]
                .as_ref()
                .and_then(|s| s.bases(&id).ok().flatten());
            let Some(bases) = bases else {
                continue;
            };
            if bases.is_empty()
                || deeper != 0 && bases.iter().all(|base| self.reach(*base, deeper - 1))
            {
                self.used.insert(n);
                found = true
            }
        }
        // What is deeper than a reader goes may still be found from higher up.
        if found || deeper == FAR {
            self.known.insert(id, found);
        }
        found
    }
}
/// How many chunks lie between this one and one that stands alone in these packs, if
/// they are at most `most`. None if it cannot be read from them so.
fn depth(sources: &[Option<Store>], id: Id, most: u8, known: &mut HashMap<Id, u8>) -> Option<u8> {
    if let Some(depth) = known.get(&id) {
        return (*depth <= most).then_some(*depth);
    }
    let mut best: Option<u8> = None;
    for source in sources.iter().flatten() {
        let Some(bases) = source.bases(&id).ok().flatten() else {
            continue;
        };
        let mut found = Some(0);
        for base in bases {
            let below = match most {
                0 => None,
                _ => depth(sources, base, most - 1, known),
            };
            found = found.zip(below).map(|(found, below)| found.max(below + 1))
        }
        best = match (best, found) {
            (Some(best), Some(found)) => Some(best.min(found)),
            (best, found) => best.or(found),
        }
    }
    // Every way of at most `most` steps was tried, so one that was found is the shortest.
    if let Some(depth) = best {
        known.insert(id, depth);
    }
    best
}
/// Put a record that was read and checked elsewhere into this folder.
fn carry(from: &Path, to: &crate::format::Records, id: Id, kinds: &[u8]) -> Result<()> {
    let raw = read_small(&from.join(hex(&id)))?;
    let kind = *raw.get(5).ok_or_else(|| bad("a record is cut short"))?;
    if !kinds.contains(&kind) {
        return Err(bad("a record is of another kind than its place says"));
    }
    to.put(kind, unframe(&raw, kind, Some(id))?)?;
    Ok(())
}

/// What a bundle or a push took along.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Sent {
    /// The name of the remote, or the file.
    pub to: String,
    pub bundle: bool,
    pub versions: u64,
    /// Versions that the remote had.
    pub known: u64,
    /// Contents of files that went, and their chunks and the bytes of the packs.
    pub files: u64,
    pub chunks: u64,
    pub bytes: u64,
    /// Files of these versions whose content is not here, so they are not in them there.
    pub left: u64,
    /// Files that were forgotten in the remote, and stay out of it.
    pub kept: u64,
}
impl Sent {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let to = crate::visible(&self.to);
        let mut out = match (self.versions, self.bundle) {
            (0, _) if self.chunks == 0 => format!("nothing to send: {to} has every version\n"),
            (n, bundle) => format!(
                "{} {}, {}, {} bytes {} {to}\n",
                paint.strong(if bundle { "bundled:" } else { "pushed:" }),
                versions(n),
                files(self.files),
                group(self.bytes),
                if bundle { "in" } else { "to" },
            ),
        };
        if self.left != 0 {
            out += &format!("left out: {} whose content is not here\n", files(self.left))
        }
        if self.kept != 0 {
            out += &format!(
                "kept back: {} that {to} has forgotten. Forget here as well: dvn forget\n",
                files(self.kept)
            )
        }
        out
    }
    pub fn json(&self) -> String {
        let mut end = json::end();
        end.text("to", &self.to)
            .number("versions", self.versions)
            .number("known", self.known)
            .number("files", self.files)
            .number("chunks", self.chunks)
            .number("bytes", self.bytes)
            .number("left_out", self.left)
            .number("kept_back", self.kept);
        end.line() + "\n"
    }
}
/// What an import or a fetch brought.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Taken {
    /// The name of the remote, or the file.
    pub from: String,
    pub bundle: bool,
    pub versions: u64,
    /// Versions that were here.
    pub known: u64,
    /// Contents of files that came, and their chunks and the bytes of the packs.
    pub files: u64,
    pub chunks: u64,
    pub bytes: u64,
    /// Contents that were forgotten here, and did not come back.
    pub refused: u64,
    /// Versions that are not whole in the remote, or not yet.
    pub waiting: u64,
    /// The newest commit that was added, and whether Git says which files belong here.
    pub newest: Option<String>,
    pub locked: bool,
    /// Files that are not what the lock names, and whose content is here now.
    pub behind: u64,
}
impl Taken {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let from = crate::visible(&self.from);
        let mut out = match self.versions {
            0 => format!("nothing new in {from}\n"),
            n => format!(
                "{} {}, {}, {} bytes from {from}\n",
                paint.strong(if self.bundle { "imported:" } else { "fetched:" }),
                versions(n),
                files(self.files),
                group(self.bytes),
            ),
        };
        if self.refused != 0 {
            out += &format!(
                "stays forgotten: {} that dvn forget took out here\n",
                files(self.refused)
            )
        }
        if self.behind != 0 {
            out += &format!(
                "{} not what dvn.lock names, and can be now: dvn checkout --lock\n",
                match self.behind {
                    1 => "1 file is".to_string(),
                    n => format!("{} are", files(n)),
                }
            )
        }
        if let Some(newest) = self.newest.as_ref().filter(|_| !self.locked) {
            out += &format!(
                "the files of the newest come with: dvn checkout {}\n",
                &newest[..12]
            )
        }
        if self.waiting != 0 {
            let (n, are) = match self.waiting {
                1 => ("1 version".to_string(), "is"),
                n => (versions(n), "are"),
            };
            out += &format!(
                "waiting: {n} {are} not whole in {from}. If the folder is still being brought up to date, fetch again later. Otherwise whoever has them makes it whole with dvn push\n"
            )
        }
        out
    }
    pub fn json(&self) -> String {
        let mut end = json::end();
        end.text("from", &self.from)
            .number("versions", self.versions)
            .number("known", self.known)
            .number("files", self.files)
            .number("chunks", self.chunks)
            .number("bytes", self.bytes)
            .number("refused", self.refused)
            .number("waiting", self.waiting);
        if let Some(newest) = &self.newest {
            end.text("newest", newest);
        }
        if self.locked {
            end.number("behind_lock", self.behind);
        }
        end.line() + "\n"
    }
}
/// What forgetting took out of a remote.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Cleared {
    pub remote: String,
    /// Contents that the remote will not take again, and how many of them it had.
    pub files: u64,
    pub held: u64,
    pub bytes: u64,
}
impl Cleared {
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let remote = crate::visible(&self.remote);
        let head = paint.strong("forgotten there:");
        format!(
            "{head} {} in {remote}, {} bytes freed. Machines that the folder is copied to, and whoever fetched, still have the content\n",
            files(self.held),
            group(self.bytes)
        )
    }
    pub fn json(&self) -> String {
        let mut line = json::Object::new("remote");
        line.text("name", &self.remote)
            .number("files", self.files)
            .number("held", self.held)
            .number("bytes", self.bytes);
        line.line() + "\n"
    }
}
fn versions(n: u64) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} version{s}", group(n))
}

/// A version on its way out.
struct Out {
    key: Id,
    tree: Tree,
    one: One,
    /// Files of it whose content is not here, so they do not go with it.
    left: u64,
}
/// What `send` writes into a folder.
#[derive(Default)]
struct Load {
    out: Vec<Out>,
    /// Contents that the other side has.
    assumed: BTreeSet<Id>,
    since: Vec<String>,
    knew: Vec<Id>,
    repairs: Vec<Id>,
    /// Contents whose lists go again, and chunks that go whatever the other side has.
    refill: BTreeSet<Id>,
    also: Vec<Id>,
    /// The packs that the folder has already. Without them the other side is a reader
    /// that has what is assumed in its own repository.
    folder: Option<Vec<Option<Store>>>,
}

impl Repo {
    /// The commits, the newest first.
    fn line(&self) -> Result<Vec<(Id, Commit)>> {
        let mut all = Vec::new();
        let mut tip = self.state.tip;
        while let Some(id) = tip {
            let commit = self.commit_obj(id)?;
            tip = commit.parent;
            all.push((id, commit))
        }
        Ok(all)
    }
    /// A commit as it travels: with the commit that it was first and the time of that one.
    /// What is not held here is not among its files. Returns how many those are as well.
    fn outgoing(&self, id: Id, commit: &Commit, missing: &BTreeSet<Id>) -> Result<Out> {
        let mut notes = commit.notes.clone();
        notes.remove(TOOK);
        let first = notes.get(FROM).and_then(|text| parse(text).ok());
        let key = first.unwrap_or_else(|| {
            notes.insert(FROM.into(), hex(&id));
            notes.insert(MADE.into(), utc(commit.time));
            id
        });
        let mut tree = load_tree(&self.db.join("manifests"), commit.tree)?;
        let all = tree.len();
        tree.retain(|_, file| !missing.contains(file) && !self.forgotten.contains(file));
        let left = (all - tree.len()) as u64;
        let one = One {
            tree: tree_id(&tree)?,
            message: commit.message.clone(),
            notes,
        };
        Ok(Out {
            key,
            tree,
            one,
            left,
        })
    }
    /// The versions that these names stand for, the oldest first, or without a name every
    /// commit after `since`.
    fn selected(&self, revs: &[String], since: Option<Id>) -> Result<Vec<Out>> {
        let mut all = Vec::new();
        let none = BTreeSet::new();
        if revs.is_empty() {
            for (id, commit) in self.line()? {
                if Some(id) == since {
                    break;
                }
                if !commit.notes.contains_key(TOOK) {
                    all.push(self.outgoing(id, &commit, &none)?)
                }
            }
            all.reverse();
        }
        for rev in revs {
            let version = self.version(rev)?;
            let named = match version.named {
                true => self.newest_with(tree_id(&version.tree)?)?,
                false => Some(self.resolve(rev)?),
            };
            let out = match named {
                Some(id) => self.outgoing(id, &self.commit_obj(id)?, &version.missing)?,
                // A lock whose files no single commit has.
                None => {
                    let mut tree = version.tree.clone();
                    tree.retain(|_, file| !version.missing.contains(file));
                    let one = One {
                        tree: tree_id(&tree)?,
                        message: format!("The data of {rev}"),
                        notes: BTreeMap::new(),
                    };
                    let left = (version.tree.len() - tree.len()) as u64;
                    let key = one.tree;
                    Out {
                        key,
                        tree,
                        one,
                        left,
                    }
                }
            };
            if !all.iter().any(|other: &Out| other.key == out.key) {
                all.push(out)
            }
        }
        Ok(all)
    }
    /// The chunks of these contents, each once and in the order of the files.
    fn chunks_of(
        &self,
        dir: &Path,
        files: impl IntoIterator<Item = Id>,
        mut page: impl FnMut(Id, Id),
        mut chunk: impl FnMut(Id, Id, u32) -> Result<()>,
    ) -> Result<()> {
        for file in files {
            pages::visit(
                dir,
                self.profile,
                file,
                None,
                |id| page(file, id),
                |id, len| chunk(file, id, len),
            )?;
        }
        Ok(())
    }
    /// Write versions into a folder: the packs first, then the lists, and last the record
    /// that names them. Until that one is there, the folder is as it was to every reader.
    fn send(&self, dir: &Path, load: Load) -> Result<Sent> {
        for name in [PUSHES, MANIFESTS, PACKS, TMP] {
            fs::create_dir_all(dir.join(name))?
        }
        let here = self.db.join("manifests");
        let mut wanted: BTreeSet<Id> = BTreeSet::new();
        for out in &load.out {
            wanted.extend(out.tree.values())
        }
        let whole: Vec<Id> = wanted.iter().copied().collect();
        wanted.retain(|file| !load.assumed.contains(file));
        // What the other side has of these chunks, as far as its contents are known here.
        let mut there = HashSet::new();
        if !wanted.is_empty() {
            let shared = self.held(load.assumed.clone())?;
            self.chunks_of(
                &here,
                shared,
                |_, _| (),
                |_, id, _| {
                    there.insert(id);
                    Ok(())
                },
            )?;
        }
        let mut chunks = Vec::new();
        let mut taken: HashSet<Id> = HashSet::new();
        let mut lists = Vec::new();
        let listed: BTreeSet<Id> = wanted.union(&load.refill).copied().collect();
        self.chunks_of(
            &here,
            listed.iter().copied(),
            |_, page| lists.push(page),
            |file, id, _| {
                if wanted.contains(&file) && !there.contains(&id) && taken.insert(id) {
                    chunks.push(id)
                }
                Ok(())
            },
        )?;
        chunks.extend(load.also.iter().filter(|id| taken.insert(**id)));
        // A chunk that builds on others goes as it is if they go too, or are there. In a
        // folder they must be found, and not deep: what is sent on top of them makes the
        // way longer for every reader.
        let depths = std::sync::Mutex::new(HashMap::new());
        let near = |id: &Id| match &load.folder {
            Some(sources) => depth(sources, *id, NEAR, &mut depths.lock().unwrap()).is_some(),
            None => true,
        };
        let packs = self.store()?.export(
            &chunks,
            &|id| taken.contains(id) || there.contains(id) && near(id),
            &[],
            &dir.join(PACKS),
            &dir.join(TMP),
        )?;
        drop((taken, there));
        let mut bytes = 0;
        for pack in &packs {
            bytes += fs::metadata(dir.join(PACKS).join(format!("{}.pack", hex(pack))))?.len()
        }
        stop("travel-packs");
        let to = Records::new(&dir.join(MANIFESTS));
        for file in &listed {
            carry(&here, &to, *file, b"F")?
        }
        for page in lists {
            carry(&here, &to, page, b"NL")?
        }
        to.flush()?;
        for out in &load.out {
            save_tree(&dir.join(MANIFESTS), &out.tree)?;
        }
        stop("travel-lists");
        let unit = Unit {
            profile: self.profile.number(),
            compact: self.compact,
            packs,
            versions: load.out.iter().map(|out| out.one.clone()).collect(),
            files: whole,
            since: load.since,
            knew: load.knew,
            repairs: load.repairs,
        };
        put(&dir.join(PUSHES), SENT, &unit.encode()?)?;
        stop("travel-record");
        Ok(Sent {
            to: String::new(),
            bundle: false,
            versions: load.out.len() as u64,
            known: 0,
            files: wanted.len() as u64,
            chunks: chunks.len() as u64,
            bytes,
            left: 0,
            kept: 0,
        })
    }
    /// Write versions into one file: these, or without a name every commit. With `since`,
    /// what that version has is left out, and without a name the commits up to it as well.
    /// The file is new: one that is there is not replaced.
    pub fn bundle(&self, revs: &[String], since: Option<&str>, output: &Path) -> Result<Sent> {
        let mut load = Load::default();
        let mut after = None;
        if let Some(rev) = since {
            let version = self.version(rev)?;
            after = match version.named {
                true => self.newest_with(tree_id(&version.tree)?)?,
                false => Some(self.resolve(rev)?),
            };
            let label = match (version.named, after) {
                (false, Some(id)) => {
                    let commit = self.commit_obj(id)?;
                    commit.notes.get(FROM).cloned().unwrap_or_else(|| hex(&id))
                }
                _ => rev.to_string(),
            };
            load.since.push(label);
            let files = version.tree.values().copied();
            load.assumed = files.filter(|id| !version.missing.contains(id)).collect();
            // Whoever has a version has those before it, as far as this bundle can know.
            // A chunk that is stored as its difference from an older one can then go as
            // it is, and the import says so if the older one is not there.
            let mut tip = after;
            while let Some(id) = tip {
                let commit = self.commit_obj(id)?;
                tip = commit.parent;
                let tree = load_tree(&self.db.join("manifests"), commit.tree)?;
                load.assumed.extend(tree.into_values())
            }
        }
        let out = self.selected(revs, after)?;
        let left = out.iter().map(|out| out.left).sum();
        if out.is_empty() {
            return Err(Error::invalid(match since {
                Some(rev) => format!("there is no commit after {rev} to put into a bundle"),
                None => "there is no commit to put into a bundle".into(),
            })
            .named("nothing-to-send"));
        }
        load.out = out;
        let name = output.file_name().and_then(|name| name.to_str());
        let name = name.ok_or_else(|| Error::invalid("the bundle needs the name of a file"))?;
        if output.try_exists()? {
            return Err(Error::conflict(format!(
                "{name} exists already, and dvn does not replace it"
            ))
            .named("destination-exists")
            .about(name));
        }
        let parent = match output.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_owned(),
            _ => PathBuf::from("."),
        };
        let parent = fs::canonicalize(parent)?;
        let dir = parent.join(format!("{name}.{}.tmp", unique()));
        fs::create_dir(&dir)?;
        // Written beside its place and moved there when it is whole. A file that came to
        // the place meanwhile is another's, and stays.
        let part = parent.join(format!("{name}.{}.part", unique()));
        let done = self.send(&dir, load).and_then(|sent| {
            pack_up(&dir, &part)?;
            rename_entry(&part, &parent.join(name), false).map_err(|e| match e.kind() {
                std::io::ErrorKind::AlreadyExists => Error::conflict(format!(
                    "{name} exists already, and dvn does not replace it"
                ))
                .named("destination-exists")
                .about(name),
                _ => e.into(),
            })?;
            Ok(sent)
        });
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_file(&part);
        let mut sent = done?;
        (sent.to, sent.bundle, sent.left) = (name.to_string(), true, left);
        sent.bytes = fs::metadata(output)?.len();
        Ok(sent)
    }
    /// Add the versions of a bundle to the line of commits. Every chunk is read and
    /// compared with its ID before the commits are there.
    pub fn import(&mut self, file: &Path) -> Result<Taken> {
        let name = file.file_name().and_then(|name| name.to_str());
        let name = name.unwrap_or("the bundle").to_string();
        self.import_as(file, &name)
    }
    /// The same for a bundle that arrives as a stream, under the name that messages use.
    /// It is written to a file first, so that nothing of it has to fit into memory.
    pub fn import_from(&mut self, name: &str, mut bytes: impl std::io::Read) -> Result<Taken> {
        self.mutation()?;
        let tmp = self.db.join("tmp");
        fs::create_dir_all(&tmp)?;
        let file = tmp.join(format!("{}.bundle", unique()));
        let written = File::create(&file)
            .and_then(|mut to| std::io::copy(&mut bytes, &mut to))
            .map_err(Error::from);
        let done = written.and_then(|_| self.import_as(&file, name));
        let _ = fs::remove_file(&file);
        done
    }
    fn import_as(&mut self, file: &Path, name: &str) -> Result<Taken> {
        self.mutation()?;
        let name = name.to_string();
        let dir = self.db.join("tmp").join(unique());
        fs::create_dir_all(&dir)?;
        let done = unpack(file, &dir, &name).and_then(|()| self.take(&dir, &name, true));
        let _ = fs::remove_dir_all(&dir);
        done
    }
    /// Add to the line of commits the versions in a folder that are not here.
    fn take(&mut self, dir: &Path, label: &str, bundle: bool) -> Result<Taken> {
        self.mutation()?;
        let folder = Folder::open(dir)?;
        if bundle && folder.broken != 0 {
            return Err(bad(format!(
                "{label} is damaged: a record in it cannot be read"
            )));
        }
        let (number, compact) = (self.profile.number(), self.compact);
        if folder
            .units
            .iter()
            .any(|(_, unit)| (unit.profile, unit.compact) != (number, compact))
        {
            return Err(Error::unsupported(format!(
                "{label} comes from a repository that cuts or stores its files in another way than this one. Both must be made with the same dvn init --profile and --storage"
            ))
            .named("other-format"));
        }
        let there = dir.join(MANIFESTS);
        let here = self.db.join("manifests");
        // What is here: every commit, the commit that each was first, and the files of each.
        let (mut keys, mut trees): (BTreeSet<Id>, BTreeSet<Id>) =
            (BTreeSet::new(), BTreeSet::new());
        for (id, commit) in self.line()? {
            keys.insert(id);
            keys.extend(commit.notes.get(FROM).and_then(|text| parse(text).ok()));
            trees.insert(commit.tree);
        }
        let mut taken = Taken {
            from: label.to_string(),
            bundle,
            versions: 0,
            known: 0,
            files: 0,
            chunks: 0,
            bytes: 0,
            refused: 0,
            waiting: folder.broken,
            newest: None,
            locked: self.locked()?.is_some(),
            behind: 0,
        };
        let mut new: Vec<&One> = Vec::new();
        // A version may be there twice, sent by two people.
        let mut met = BTreeSet::new();
        for one in folder.units.iter().flat_map(|(_, unit)| &unit.versions) {
            if !met.insert(one.key()) {
                continue;
            }
            let known = match one.first() {
                Some(first) => keys.contains(&first),
                None => trees.contains(&one.tree),
            };
            match known {
                true => taken.known += 1,
                false => new.push(one),
            }
        }
        // The oldest first. Those of one second stay in the order in which they were sent.
        new.sort_by(|a, b| a.notes.get(MADE).cmp(&b.notes.get(MADE)));
        if new.is_empty() {
            return Ok(taken);
        }
        // The files of each version, without those that the folder has forgotten and that
        // are not here. None is a version whose list cannot be read.
        let mut lists: Vec<Option<Tree>> = Vec::new();
        let mut named = BTreeSet::new();
        for one in &new {
            let tree = load_tree(&there, one.tree).ok();
            if let Some(tree) = &tree {
                named.extend(tree.values().copied())
            }
            lists.push(tree)
        }
        let held = self.held(named.clone())?;
        let mut refused: BTreeSet<Id> = BTreeSet::new();
        for tree in lists.iter_mut().flatten() {
            refused.extend(tree.values().filter(|file| self.forgotten.contains(*file)));
            tree.retain(|_, file| {
                held.contains(file) || self.forgotten.contains(file) || !folder.gone.contains(file)
            })
        }
        taken.refused = refused.len() as u64;
        // Which contents can come whole: every chunk is here, or a record there has it.
        let mut store = self.store()?;
        let sources = stores(dir, &folder, self);
        let mut finder = Finder::new(&sources, Some(&store));
        let mut whole: BTreeMap<Id, bool> = BTreeMap::new();
        let mut parts: HashMap<Id, (Vec<Id>, Vec<Id>)> = HashMap::new();
        for tree in lists.iter().flatten() {
            for file in tree.values() {
                if held.contains(file) || self.forgotten.contains(file) || whole.contains_key(file)
                {
                    continue;
                }
                let (mut pages, mut chunks, mut lacking) = (Vec::new(), Vec::new(), false);
                let read = pages::visit(
                    &there,
                    self.profile,
                    *file,
                    None,
                    |page| pages.push(page),
                    |id, _| {
                        if !store.contains(&id)? {
                            lacking |= !finder.has(id);
                            chunks.push(id)
                        }
                        Ok(())
                    },
                );
                whole.insert(*file, read.is_ok() && !lacking);
                parts.insert(*file, (pages, chunks));
            }
        }
        let mut ready: Vec<(&One, Tree)> = Vec::new();
        for (one, tree) in new.iter().zip(lists) {
            let fits = tree.as_ref().is_some_and(|tree| {
                tree.values()
                    .all(|file| whole.get(file).copied().unwrap_or(true))
            });
            match (fits, tree) {
                (true, Some(tree)) => ready.push((*one, tree)),
                _ => taken.waiting += 1,
            }
        }
        if bundle && taken.waiting != 0 {
            let since: Vec<&String> = folder
                .units
                .iter()
                .flat_map(|(_, unit)| &unit.since)
                .collect();
            return Err(match since.first() {
                Some(rev) => {
                    let short = match parse(rev) {
                        Ok(_) => format!("the commit {}", &rev[..12]),
                        Err(_) => crate::visible(rev),
                    };
                    Error::invalid(format!(
                        "{label} was made with --since and leaves out what {short} and the commits before it have, and part of that is not here. Ask for a bundle of every commit"
                    ))
                    .named("incomplete-bundle")
                    .next("what to ask for, where the bundle was made", "dvn bundle --output FILE")
                }
                None => bad(format!(
                    "{label} is damaged: it does not hold all of its versions"
                )),
            });
        }
        if ready.is_empty() {
            return Ok(taken);
        }
        // The chunks, then the lists, then the commits. What is stopped on the way leaves
        // files that nothing names, and `dvn gc` removes them.
        let mut wanted: HashSet<Id> = HashSet::new();
        let mut coming = BTreeSet::new();
        for (_, tree) in &ready {
            for file in tree.values() {
                if let Some((_, chunks)) = parts.get(file)
                    && coming.insert(*file)
                {
                    wanted.extend(chunks)
                }
            }
        }
        let used = finder.used;
        let from: Vec<Store> = sources
            .into_iter()
            .enumerate()
            .filter_map(|(n, store)| store.filter(|_| used.contains(&n)))
            .collect();
        let (packs, chunks) = store.adopt(
            &from,
            &|id| wanted.contains(id),
            &self.db.join("packs"),
            &self.db.join("tmp"),
        )?;
        drop(from);
        if chunks.len() != wanted.len() {
            return Err(bad(format!("{label} changed while it was read")));
        }
        for pack in &packs {
            let path = self.db.join("packs").join(format!("{}.pack", hex(pack)));
            taken.bytes += fs::metadata(path)?.len()
        }
        stop("take-packs");
        let to = Records::new(&here);
        for file in &coming {
            carry(&there, &to, *file, b"F")?;
            for page in &parts[file].0 {
                carry(&there, &to, *page, b"NL")?
            }
        }
        to.flush()?;
        let before = match self.state.tip {
            Some(id) => self.commit_obj(id)?.tree,
            None => save_tree(&here, &Tree::new())?,
        };
        let mut tip = self.state.tip;
        for (one, tree) in &ready {
            let tree = save_tree(&here, tree)?;
            tip = Some(self.commit_as(tip, tree, &one.message, one.notes.clone())?)
        }
        taken.newest = tip.map(|id| hex(&id));
        // The files of the last commit are what the working files are compared with, so
        // the line ends with those that it had.
        let mut notes = self.own_notes();
        notes.insert(TOOK.into(), label.to_string());
        let message = format!("Took {} from {label}", versions(ready.len() as u64));
        tip = Some(self.commit_as(tip, before, &message, notes)?);
        stop("take-commits");
        let mut state = self.state.clone();
        state.tip = tip;
        state.packs.extend_from_slice(&packs);
        let key = self.stage_state(&mut state)?;
        self.switch(key, state)?;
        taken.versions = ready.len() as u64;
        taken.files = coming.len() as u64;
        taken.chunks = chunks.len() as u64;
        if taken.locked {
            // What the lock names may have come just now. Sizes and times are trusted.
            let named = self.needed()?.tree()?;
            let behind = self.lock_status(false)?.into_iter().filter(|file| {
                let waits = matches!(file.state, LockState::Other | LockState::Missing);
                waits && file.held && named.contains_key(&file.path)
            });
            taken.behind = behind.count() as u64;
        }
        Ok(taken)
    }

    /// The folders that versions are sent to and taken from, by name.
    pub fn remotes(&self) -> Result<BTreeMap<String, PathBuf>> {
        let path = self.db.join(REMOTES);
        let mut all = BTreeMap::new();
        if !path.is_file() {
            return Ok(all);
        }
        let text = String::from_utf8(read_small(&path)?)
            .map_err(|_| bad("the list of remotes is not text"))?;
        for line in text.lines() {
            let (name, folder) = line
                .split_once('\t')
                .ok_or_else(|| bad("the list of remotes has a line without a folder"))?;
            all.insert(name.to_string(), PathBuf::from(folder));
        }
        Ok(all)
    }
    fn save_remotes(&self, all: &BTreeMap<String, PathBuf>) -> Result<()> {
        let mut text = String::new();
        for (name, folder) in all {
            let folder = folder
                .to_str()
                .ok_or_else(|| Error::invalid("the path of a remote must be text"))?;
            if folder.contains(['\n', '\r']) {
                return Err(Error::invalid(
                    "the path of a remote cannot hold a line break",
                ));
            }
            text += &format!("{name}\t{folder}\n")
        }
        publish(&self.db.join(REMOTES), text.as_bytes())
    }
    /// Give a folder a name. It is made if it is not there. Its path must be absolute.
    pub fn remote_add(&mut self, name: &str, folder: &Path) -> Result<()> {
        self.mutation()?;
        let fine = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if name.is_empty() || name.len() > 64 || !name.chars().all(fine) {
            return Err(Error::invalid(
                "the name of a remote is made of letters, digits, - and _, at most 64",
            )
            .named("bad-name"));
        }
        let mut all = self.remotes()?;
        if all.contains_key(name) {
            return Err(Error::invalid(format!("there is a remote {name} already"))
                .named("name-taken")
                .next("see where it is", "dvn remote"));
        }
        if !folder.is_absolute() {
            return Err(Error::invalid("the path of a remote must be absolute"));
        }
        fs::create_dir_all(folder)?;
        let (real, root) = (fs::canonicalize(folder)?, fs::canonicalize(&self.root)?);
        if real.starts_with(&root) {
            return Err(Error::invalid(
                "a remote cannot lie in the folder of the repository: its files would be taken for data",
            )
            .named("unsupported-path"));
        }
        all.insert(name.to_string(), folder.to_owned());
        self.save_remotes(&all)
    }
    /// Take the name of a folder away. The folder stays as it is.
    pub fn remote_remove(&mut self, name: &str) -> Result<()> {
        self.mutation()?;
        let mut all = self.remotes()?;
        if all.remove(name).is_none() {
            return Err(self.no_remote(name, &all));
        }
        self.save_remotes(&all)
    }
    fn no_remote(&self, name: &str, all: &BTreeMap<String, PathBuf>) -> Error {
        let e = Error::invalid(format!("there is no remote {name}")).named("unknown-remote");
        match all.is_empty() {
            true => e.next(
                "name a folder that others can reach",
                "dvn remote add NAME FOLDER",
            ),
            false => e.next("list the remotes", "dvn remote"),
        }
    }
    /// The remote with this name, or the only one.
    fn remote(&self, name: Option<&str>) -> Result<(String, PathBuf)> {
        let mut all = self.remotes()?;
        let name = match name {
            Some(name) => name.to_string(),
            None if all.len() == 1 => all.keys().next().unwrap().clone(),
            None if all.is_empty() => {
                return Err(Error::invalid("this repository has no remote")
                    .named("no-remote")
                    .next(
                        "name a folder that others can reach",
                        "dvn remote add NAME FOLDER",
                    ));
            }
            None => {
                let names: Vec<&str> = all.keys().map(String::as_str).collect();
                return Err(
                    Error::invalid(format!("say which remote: {}", names.join(", ")))
                        .named("which-remote"),
                );
            }
        };
        match all.remove(&name) {
            Some(folder) => Ok((name, folder)),
            None => Err(self.no_remote(&name, &all)),
        }
    }
    /// The folder of a remote as the system names it, which moving files needs.
    fn reach(name: &str, folder: &Path) -> Result<PathBuf> {
        fs::canonicalize(folder)
            .ok()
            .filter(|real| real.is_dir())
            .ok_or_else(|| {
                Error::invalid(format!(
                    "the folder of {name} is not there: {}",
                    folder.display()
                ))
                .named("remote-unreachable")
            })
    }
    /// Send to a remote every commit that it does not have. Chunks of contents that it has
    /// are not sent again.
    pub fn push(&self, name: Option<&str>) -> Result<Sent> {
        let (name, dir) = self.remote(name)?;
        let dir = Self::reach(&name, &dir)?;
        let folder = Folder::open(&dir)?;
        let number = self.profile.number();
        if folder
            .units
            .iter()
            .any(|(_, unit)| (unit.profile, unit.compact) != (number, self.compact))
        {
            return Err(Error::unsupported(format!(
                "{name} has versions of a repository that cuts or stores its files in another way than this one. Both must be made with the same dvn init --profile and --storage"
            ))
            .named("other-format"));
        }
        if folder.hidden != 0 {
            return Err(Error::invalid(format!(
                "{name} has a list of contents that were taken out of it for good, and the list cannot be read. Nothing is sent until it can be, so that none of them goes back. If the folder is still being brought up to date, push again later"
            ))
            .named("incomplete-remote"));
        }
        // A record counts if what it names is there: its packs, the lists of its versions
        // and those of their files. The versions of another one are sent again, which
        // makes it whole if they are here.
        let sources = stores(&dir, &folder, self);
        let there = dir.join(MANIFESTS);
        let whole = |(unit, store): (&Unit, &Option<Store>)| {
            let lists = |one: &One| load_tree(&there, one.tree).is_ok();
            let list = |file: &Id| {
                let read =
                    || pages::visit(&there, self.profile, *file, None, |_| (), |_, _| Ok(()));
                folder.gone.contains(file) || read().is_ok()
            };
            store.is_some() && unit.versions.iter().all(lists) && unit.files.iter().all(list)
        };
        let mut keys = BTreeSet::new();
        let mut load = Load::default();
        for ((_, unit), store) in folder.units.iter().zip(&sources) {
            if !whole((unit, store)) {
                continue;
            }
            keys.extend(unit.versions.iter().map(One::key));
            load.assumed.extend(
                unit.files
                    .iter()
                    .filter(|file| !folder.gone.contains(*file)),
            );
        }
        let all = self.selected(&[], None)?;
        let (mut known, mut left) = (0, 0);
        let mut kept = BTreeSet::new();
        for mut out in all {
            if keys.contains(&out.key) {
                known += 1;
                continue;
            }
            left += out.left;
            // What the remote has forgotten does not go back to it.
            let before = out.tree.len();
            out.tree.retain(|_, file| {
                let gone = folder.gone.contains(file);
                if gone {
                    kept.insert(*file);
                }
                !gone
            });
            if out.tree.len() != before {
                out.one.tree = tree_id(&out.tree)?
            }
            load.out.push(out)
        }
        load.knew = folder.tombs.iter().map(|(id, _)| *id).collect();
        // Make whole again what a forgetting may have cut into, as far as it is here.
        let doubtful = folder.doubtful();
        if !doubtful.is_empty() {
            let mut finder = Finder::new(&sources, None);
            for (id, unit) in folder.units.iter().filter(|(id, _)| doubtful.contains(id)) {
                let mut named = BTreeSet::new();
                let mut read = true;
                for one in &unit.versions {
                    match load_tree(&there, one.tree) {
                        Ok(tree) => named.extend(tree.into_values()),
                        Err(_) => read = false,
                    }
                }
                named.retain(|file| !folder.gone.contains(file));
                if !read || self.held(named.clone())? != named {
                    continue;
                }
                let mut lacking = Vec::new();
                self.chunks_of(
                    &self.db.join("manifests"),
                    named.iter().copied(),
                    |_, _| (),
                    |_, id, _| {
                        if !finder.has(id) {
                            lacking.push(id)
                        }
                        Ok(())
                    },
                )?;
                load.also.extend(lacking);
                load.refill.extend(named);
                load.repairs.push(*id);
            }
        }
        if load.out.is_empty() && load.repairs.is_empty() {
            return Ok(Sent {
                to: name,
                bundle: false,
                versions: 0,
                known,
                files: 0,
                chunks: 0,
                bytes: 0,
                left,
                kept: kept.len() as u64,
            });
        }
        load.folder = Some(sources);
        let mut sent = self.send(&dir, load)?;
        (sent.to, sent.known, sent.left, sent.kept) = (name, known, left, kept.len() as u64);
        Ok(sent)
    }
    /// Take from a remote every version that is not here.
    pub fn fetch(&mut self, name: Option<&str>) -> Result<Taken> {
        self.mutation()?;
        let (name, dir) = self.remote(name)?;
        let dir = Self::reach(&name, &dir)?;
        self.take(&dir, &name, false)
    }
    /// Take from the remotes what the lock names and no commit holds. Returns whether all
    /// of it is here then.
    pub fn fetch_for_lock(&mut self) -> Result<bool> {
        if self.locked()?.is_none() {
            return Ok(true);
        }
        for name in self.remotes()?.into_keys() {
            if self.lock_version()?.missing.is_empty() {
                break;
            }
            // Another remote may have it, and the files of the lock say what is missing.
            let _ = self.fetch(Some(&name));
        }
        Ok(self.lock_version()?.missing.is_empty())
    }
    /// Take out of a remote the contents that were forgotten here, and let it never take
    /// them again. Nobody may send to the remote meanwhile.
    ///
    /// A record whose packs hold such a content is written again without it, and then the
    /// old one is removed. A chunk that another content of the remote has stays.
    pub fn forget_remote(&self, name: Option<&str>) -> Result<Cleared> {
        let (name, dir) = self.remote(name)?;
        let dir = Self::reach(&name, &dir)?;
        let mut folder = Folder::open(&dir)?;
        let mut cleared = Cleared {
            remote: name.clone(),
            files: self.forgotten.len() as u64,
            held: 0,
            bytes: 0,
        };
        if self.forgotten.is_empty() {
            return Ok(cleared);
        }
        let partial = || {
            Error::invalid(format!(
                "{name} is not whole, so what its other files need cannot be told. If the folder is still being brought up to date, forget there again later"
            ))
            .named("incomplete-remote")
        };
        if folder.broken != 0 {
            return Err(partial());
        }
        for name in [PUSHES, MANIFESTS, PACKS, TMP, GONE] {
            fs::create_dir_all(dir.join(name))?
        }
        // First the remote says that it takes them no more.
        let new: Vec<Id> = self.forgotten.difference(&folder.gone).copied().collect();
        if !new.is_empty() {
            let tomb = Tomb {
                files: new,
                seen: folder.units.iter().map(|(id, _)| *id).collect(),
            };
            let id = put(&dir.join(GONE), TOMB, &tomb.encode())?;
            folder.gone.extend(tomb.files.iter().copied());
            folder.tombs.push((id, tomb));
        }
        stop("forget-remote-listed");
        let there = dir.join(MANIFESTS);
        let mut alive = BTreeSet::new();
        for (_, unit) in &folder.units {
            alive.extend(
                unit.files
                    .iter()
                    .filter(|file| !folder.gone.contains(*file)),
            )
        }
        let (mut chunks, mut lists) = (HashSet::new(), HashSet::new());
        self.chunks_of(
            &there,
            alive.iter().copied(),
            |_, page| {
                lists.insert(page);
            },
            |_, id, _| {
                chunks.insert(id);
                Ok(())
            },
        )
        .map_err(|_| partial())?;
        let doubtful = folder.doubtful();
        let packs = dir.join(PACKS);
        let sources = stores(&dir, &folder, self);
        let sources: Vec<&Store> = sources.iter().flatten().collect();
        if sources.len() != folder.units.len() {
            return Err(partial());
        }
        let dead = |id: &Id| !chunks.contains(id);
        let mut kept: Vec<Unit> = Vec::new();
        let mut old: Vec<(Id, Unit)> = Vec::new();
        let mut had: BTreeSet<Id> = BTreeSet::new();
        for ((id, unit), store) in folder.units.iter().zip(&sources) {
            let all = store.keys()?;
            let stay: Vec<Id> = all.iter().filter(|id| !dead(id)).copied().collect();
            let named = unit.files.iter().any(|file| folder.gone.contains(file));
            if stay.len() == all.len() && !named && !store.builds_on(&dead)? {
                kept.push(unit.clone());
                continue;
            }
            // What built on a chunk that goes is read once more, from all the packs, and
            // written standing alone. Nothing is removed before all of this is written.
            let mut next = unit.clone();
            let wrote = store.export(&stay, &|id| !dead(id), &sources, &packs, &dir.join(TMP));
            next.packs = match wrote {
                Err(_) if doubtful.contains(id) => {
                    return Err(Error::invalid(format!(
                        "a version in {name} lacks chunks that were taken out while it was sent, so its record cannot be written again. Whoever has that version makes it whole with dvn push {name}. Then forget there again"
                    ))
                    .named("incomplete-remote"));
                }
                wrote => wrote?,
            };
            next.files.retain(|file| !folder.gone.contains(file));
            // The new record is as sure of each forgetting as the old one was: what may
            // have lost chunks to one stays in doubt until a push makes it whole.
            let sure = |(tomb, t): &&(Id, Tomb)| {
                unit.knew.contains(tomb)
                    || t.seen.contains(id)
                    || t.files.is_empty()
                    || folder
                        .units
                        .iter()
                        .any(|(_, other)| other.repairs.contains(id) && other.knew.contains(tomb))
            };
            next.knew = folder
                .tombs
                .iter()
                .filter(sure)
                .map(|(tomb, _)| *tomb)
                .collect();
            let gone = unit.files.iter().filter(|file| folder.gone.contains(*file));
            had.extend(gone.copied());
            put(&dir.join(PUSHES), SENT, &next.encode()?)?;
            stop("forget-remote-written");
            kept.push(next);
            old.push((*id, unit.clone()));
        }
        drop(sources);
        cleared.held = had.len() as u64;
        let size = |path: &Path| fs::metadata(path).map_or(0, |m| m.len());
        for (id, unit) in old {
            let record = dir.join(PUSHES).join(hex(&id));
            fs::remove_file(&record)?;
            for pack in unit.packs {
                if kept.iter().any(|unit| unit.packs.contains(&pack)) {
                    continue;
                }
                for ext in ["pack", "idx"] {
                    let path = packs.join(format!("{}.{ext}", hex(&pack)));
                    cleared.bytes += size(&path);
                    match fs::remove_file(&path) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                        _ => {}
                    }
                }
            }
        }
        // The lists of what is gone say which chunks it had, and go as well.
        for file in &folder.gone {
            if alive.contains(file) || !there.join(hex(file)).is_file() {
                continue;
            }
            let mut pages = Vec::new();
            let _ = pages::visit(
                &there,
                self.profile,
                *file,
                None,
                |page| pages.push(page),
                |_, _| Ok(()),
            );
            pages.retain(|page| !lists.contains(page));
            pages.push(*file);
            for page in pages {
                let path = there.join(hex(&page));
                cleared.bytes += size(&path);
                let _ = fs::remove_file(path);
            }
        }
        Ok(cleared)
    }
}

/// Put the files of a folder into one file, in an order and with headers that depend on
/// nothing but them.
fn pack_up(dir: &Path, output: &Path) -> Result<()> {
    let file = File::create_new(output)?;
    let mut tar = tar::Builder::new(BufWriter::with_capacity(1 << 20, file));
    let mut add = |name: &str, from: Option<&Path>| -> Result<()> {
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_entry_type(tar::EntryType::Regular);
        match from {
            Some(path) => {
                let file = File::open(path)?;
                header.set_size(file.metadata()?.len());
                tar.append_data(&mut header, name, BufReader::with_capacity(1 << 20, file))?
            }
            None => {
                header.set_size(0);
                tar.append_data(&mut header, name, std::io::empty())?
            }
        }
        Ok(())
    };
    add(BUNDLE, None)?;
    for part in [PUSHES, MANIFESTS, PACKS] {
        let mut names = Vec::new();
        for entry in fs::read_dir(dir.join(part))? {
            let name = entry?.file_name();
            names.extend(
                name.to_str()
                    .filter(|name| member(part, name))
                    .map(String::from),
            )
        }
        names.sort();
        for name in names {
            add(&format!("{part}/{name}"), Some(&dir.join(part).join(&name)))?
        }
    }
    drop(add);
    let mut file = tar.into_inner()?.into_inner().map_err(|e| e.into_error())?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}
/// Whether a file of this name belongs into this part of a bundle.
fn member(part: &str, name: &str) -> bool {
    let id = |name: &str| name.len() == 64 && parse(name).is_ok();
    match part {
        PACKS => name
            .strip_suffix(".pack")
            .or(name.strip_suffix(".idx"))
            .is_some_and(id),
        _ => id(name),
    }
}
/// Write the files of a bundle into a new folder. Nothing but the names that a bundle has
/// is written, and each only once.
fn unpack(file: &Path, dir: &Path, label: &str) -> Result<()> {
    let not_one =
        || Error::invalid(format!("{label} is not a bundle of dvn")).named("not-a-bundle");
    let source = File::open(file).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            Error::invalid(format!("there is no file {label}")).named("no-such-file")
        }
        _ => e.into(),
    })?;
    if let Some(free) = crate::space::available(dir)
        && free < source.metadata()?.len()
    {
        return Err(Error::unsupported(format!(
            "reading {label} needs {} bytes beside the repository, and {free} are free",
            source.metadata()?.len()
        )));
    }
    let mut tar = tar::Archive::new(BufReader::with_capacity(1 << 20, source));
    let mut first = true;
    for entry in tar.entries().map_err(|_| not_one())? {
        let mut entry = entry.map_err(|_| not_one())?;
        let name = entry.path_bytes().into_owned();
        let name = String::from_utf8(name).map_err(|_| not_one())?;
        if entry.header().entry_type() != tar::EntryType::Regular {
            return Err(not_one());
        }
        if std::mem::take(&mut first) {
            match name.as_str() {
                BUNDLE => continue,
                name if name.starts_with("dvn-bundle-") => {
                    return Err(Error::unsupported(format!(
                        "{label} was written by a newer dvn, and this one cannot read it"
                    ))
                    .named("newer-format"));
                }
                _ => return Err(not_one()),
            }
        }
        let fits = name
            .split_once('/')
            .filter(|(part, name)| [PUSHES, MANIFESTS, PACKS].contains(part) && member(part, name));
        let Some((part, name)) = fits else {
            return Err(not_one());
        };
        fs::create_dir_all(dir.join(part))?;
        let mut to = File::create_new(dir.join(part).join(name))?;
        std::io::copy(&mut entry, &mut to)?;
    }
    match first {
        true => Err(not_one()),
        false => Ok(()),
    }
}
