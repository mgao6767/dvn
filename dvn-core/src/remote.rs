//! Other repositories: their names and addresses, and how commits get from one to another.
//!
//! A remote is a repository like this one, in a folder of this machine. Nothing of it is
//! special: a fetch reads it as any reader does, and a push writes it as its own writer.
//!
//! What travels is every record that the commits of a branch need and that the receiver
//! lacks: the chunks first, into new packs that nothing names yet, then the lists of files
//! and the commits, and last the state of the receiver, which names the packs and moves
//! the branches in one step. Whatever stops before that step leaves files that nobody
//! reads, and `gc` removes them.
use crate::{
    Error, FileState, Head, MergeOptions, Merged, Repo, Result, bad,
    format::*,
    history::{Cache, Trees},
    http::Reached,
    json::{self, Object},
    model::*,
    names,
    pack::{Check, Repairs, Store},
    pages::{self, Level, Profile},
    paint::{Paint, Tone},
    repo::OpenOptions,
    rows::group,
    tags::{self, Update},
    web::Web,
    wire::{Far, Session},
};
use std::{
    collections::BTreeSet,
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

mod locked;

/// The remote that a clone comes from.
pub const ORIGIN: &str = "origin";
/// How long to wait for another repository while a program uses it.
pub(crate) const WAIT: Duration = Duration::from_secs(30);
/// Chunks whose IDs are held in memory at a time while they are taken over.
const BATCH: usize = 1 << 20;

fn elsewhere(address: &str) -> Error {
    Error::unsupported(format!(
        "{address} is no address that dvn reaches. A repository is in a folder, given by its path or by file:// and the path, on another machine, given as ssh://HOST/PATH or HOST:PATH, or at a web server, given as https://HOST/PATH"
    ))
}
/// `%20` and the like in an address.
pub(crate) fn unescaped(text: &str) -> Result<String> {
    let wrong = || {
        Error::invalid(format!(
            "{text} is no address: it has a % without two digits"
        ))
    };
    let (bytes, mut out, mut at) = (text.as_bytes(), Vec::new(), 0);
    while at < bytes.len() {
        if bytes[at] != b'%' {
            out.push(bytes[at]);
            at += 1;
            continue;
        }
        let digits = text.get(at + 1..at + 3).ok_or_else(wrong)?;
        out.push(u8::from_str_radix(digits, 16).map_err(|_| wrong())?);
        at += 3
    }
    String::from_utf8(out).map_err(|_| wrong())
}
/// A repository on another machine: who and where for `ssh`, and the path there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ssh {
    /// `HOST` or `USER@HOST`.
    pub host: String,
    pub port: Option<u16>,
    /// From the root, from `~/`, or from where `ssh` arrives, which is the home.
    pub path: String,
}
/// Where an address leads.
pub(crate) enum Where {
    Folder(PathBuf),
    Ssh(Ssh),
    /// A web server gives its files out, to read: `https://HOST/PATH`.
    Web(String),
}
/// The machine of an address, which `ssh` gets as one argument: never an option.
fn machine(name: &str, address: &str) -> Result<String> {
    let fine = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '@');
    if name.is_empty() || name.starts_with('-') || !name.chars().all(fine) {
        return Err(Error::invalid(format!(
            "{address} does not name a machine: HOST or USER@HOST, of letters, digits and . - _"
        )));
    }
    Ok(name.to_string())
}
/// What an address names: a folder, by a path or `file://` and a path, a repository on
/// another machine, as `ssh://[USER@]HOST[:PORT]/PATH` or `[USER@]HOST:PATH`, or one
/// that a web server gives out, as `https://HOST/PATH`.
pub(crate) fn place(address: &str) -> Result<Where> {
    if address.starts_with("https://") || address.starts_with("http://") {
        crate::web::address(address)?;
        return Ok(Where::Web(address.to_string()));
    }
    if let Some(rest) = address.strip_prefix("file://") {
        let rest = rest.strip_prefix("localhost").unwrap_or(rest);
        if !rest.starts_with('/') {
            return Err(elsewhere(address));
        }
        let rest = unescaped(rest)?;
        // On Windows the drive follows the slash: file:///C:/data.
        let drive = rest.as_bytes().get(1).is_some_and(u8::is_ascii_alphabetic)
            && rest.as_bytes().get(2) == Some(&b':');
        return Ok(Where::Folder(PathBuf::from(match cfg!(windows) && drive {
            true => &rest[1..],
            false => &rest[..],
        })));
    }
    let no_path = || Error::invalid(format!("{address} names no path on the other machine"));
    if let Some(rest) = address.strip_prefix("ssh://") {
        let (at, path) = rest.split_once('/').ok_or_else(no_path)?;
        let (name, port) = match at.rsplit_once(':') {
            Some((name, port)) => {
                let port = port.parse::<u16>().map_err(|_| {
                    Error::invalid(format!("{address} has a port that is no number"))
                })?;
                (name, Some(port))
            }
            None => (at, None),
        };
        let path = unescaped(path)?;
        if path.is_empty() {
            return Err(no_path());
        }
        // ssh://HOST/~/data is below the home, and everything else starts at the root.
        let path = match path.starts_with('~') {
            true => path,
            false => format!("/{path}"),
        };
        return Ok(Where::Ssh(Ssh {
            host: machine(name, address)?,
            port,
            path,
        }));
    }
    if address.contains("://") {
        return Err(elsewhere(address));
    }
    // `HOST:PATH` and `USER@HOST:PATH`, and not `C:\PATH`.
    if let Some((before, path)) = address.split_once(':')
        && before.len() > 1
        && !before.contains(['/', '\\'])
    {
        if path.is_empty() {
            return Err(no_path());
        }
        return Ok(Where::Ssh(Ssh {
            host: machine(before, address)?,
            port: None,
            path: path.to_string(),
        }));
    }
    Ok(Where::Folder(PathBuf::from(address)))
}
/// A path without `.` and `..`, by its text alone: no link is followed.
fn tidy(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            // Above the root there is nothing.
            Component::ParentDir if out.has_root() => {}
            part => out.push(part),
        }
    }
    out
}
/// An address as it is kept: a path in full, so that it means the same in every folder.
fn kept(address: &str, cwd: &Path) -> Result<String> {
    names::address(address)?;
    let path = match place(address)? {
        Where::Folder(path) if !address.starts_with("file://") => path,
        _ => return Ok(address.to_string()),
    };
    let full = tidy(&std::path::absolute(cwd.join(path))?);
    let text = full.to_str().map(String::from);
    text.ok_or_else(|| Error::invalid("the path of a remote has to be Unicode"))
}
/// The working folder and the folder of the repository at a path, and whether the
/// repository is a folder by itself.
pub(crate) fn locate(path: &str) -> Result<(PathBuf, PathBuf, bool)> {
    let folder = PathBuf::from(path);
    let inner = folder.join(".dvn");
    if inner.is_dir() {
        return Ok((folder, inner, false));
    }
    if folder.join("FORMAT").is_file() {
        return Ok(match (folder.file_name(), folder.parent()) {
            (Some(name), Some(parent)) if name == ".dvn" => (parent.to_path_buf(), folder, false),
            _ => (folder.clone(), folder, true),
        });
    }
    Err(Error::invalid(format!("{path} holds no repository of dvn"))
        .named("not-a-repository")
        .about(path))
}
/// What a repository says of itself to one that exchanges commits with it.
#[derive(Clone, Debug)]
pub(crate) struct Info {
    pub profile: Profile,
    pub compact: bool,
    pub bare: bool,
    /// Whether Git says which data is in place there.
    pub follows_git: bool,
    /// The branch that `HEAD` names.
    pub head: Option<String>,
    pub heads: Vec<(String, Id)>,
    pub tags: Vec<(String, Id)>,
}
impl Default for Info {
    fn default() -> Self {
        Self {
            profile: Profile::Gear,
            compact: true,
            bare: false,
            follows_git: false,
            head: None,
            heads: Vec::new(),
            tags: Vec::new(),
        }
    }
}
/// Begin with the tips we can advertise. A fast-forward normally meets
/// one of them without a walk of the local history. A loose commit below
/// a tip may also be the remains of a stopped transfer: check reachability
/// before treating its files as held.
pub(crate) struct Have<'a> {
    repo: &'a Repo,
    pub tips: Vec<Id>,
    known: BTreeSet<Id>,
    complete: bool,
}
impl<'a> Have<'a> {
    fn new(repo: &'a Repo) -> Self {
        let tips = repo.starts();
        Self {
            repo,
            known: tips.iter().copied().collect(),
            complete: tips.is_empty(),
            tips,
        }
    }
    pub fn contains(&mut self, id: &Id) -> Result<bool> {
        if self.known.contains(id) {
            return Ok(true);
        }
        if self.complete || !self.repo.db.join("commits").join(hex(id)).try_exists()? {
            return Ok(false);
        }
        self.known.extend(self.repo.before(&self.tips)?);
        self.complete = true;
        Ok(self.known.contains(id))
    }
}
/// A repository that commits are read from, wherever it is. What the receiving side
/// asks for is then in two folders, as records under their IDs.
pub(crate) trait Source {
    /// The folder of the commits.
    fn commits(&self) -> &Path;
    /// The folder of the trees, the files and their pages.
    fn manifests(&self) -> &Path;
    /// Have the commits that lead to the requested tips, back to our own.
    fn history(&mut self, tips: &[Id], have: &mut Have<'_>) -> Result<()>;
    fn trees(&mut self, ids: &[Id]) -> Result<()>;
    /// Have the record of each file there, and with true its pages as well.
    fn files(&mut self, ids: &[(Id, bool)]) -> Result<()>;
    /// Whether the content of a file that was asked for is forgotten at the source.
    fn forgotten(&self, id: &Id) -> bool;
    /// Bring these chunks, none of which is in `store`, into new packs of it.
    fn chunks(
        &mut self,
        store: &mut Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)>;
}
impl<S: Source + ?Sized> Source for &mut S {
    fn commits(&self) -> &Path {
        (**self).commits()
    }
    fn manifests(&self) -> &Path {
        (**self).manifests()
    }
    fn history(&mut self, tips: &[Id], have: &mut Have<'_>) -> Result<()> {
        (**self).history(tips, have)
    }
    fn trees(&mut self, ids: &[Id]) -> Result<()> {
        (**self).trees(ids)
    }
    fn files(&mut self, ids: &[(Id, bool)]) -> Result<()> {
        (**self).files(ids)
    }
    fn forgotten(&self, id: &Id) -> bool {
        (**self).forgotten(id)
    }
    fn chunks(
        &mut self,
        store: &mut Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        (**self).chunks(store, wanted, dir, tmp)
    }
}
/// A repository in a folder of this machine: all of it is there already.
pub(crate) struct Local<'a> {
    repo: &'a Repo,
    commits: PathBuf,
    manifests: PathBuf,
    store: Store,
}
impl<'a> Local<'a> {
    pub(crate) fn new(repo: &'a Repo) -> Result<Self> {
        Ok(Self {
            repo,
            commits: repo.db.join("commits"),
            manifests: repo.db.join("manifests"),
            store: repo.store()?,
        })
    }
}
impl Source for Local<'_> {
    fn commits(&self) -> &Path {
        &self.commits
    }
    fn manifests(&self) -> &Path {
        &self.manifests
    }
    fn history(&mut self, _: &[Id], _: &mut Have<'_>) -> Result<()> {
        Ok(())
    }
    fn trees(&mut self, _: &[Id]) -> Result<()> {
        Ok(())
    }
    fn files(&mut self, _: &[(Id, bool)]) -> Result<()> {
        Ok(())
    }
    fn forgotten(&self, id: &Id) -> bool {
        self.repo.forgotten.contains(id)
    }
    fn chunks(
        &mut self,
        store: &mut Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        store.adopt(&self.store, wanted, dir, tmp)
    }
}
/// The other repository of a fetch or a push.
enum Other {
    Near(Box<Repo>),
    Far(Box<Session>),
    Web(Box<Web>),
}
impl Other {
    fn reach(address: &str, writable: bool, limits: crate::Limits) -> Result<Self> {
        let path = match place(address)? {
            Where::Ssh(ssh) => return Ok(Self::Far(Box::new(Session::open(&ssh, writable)?))),
            // A dvn that the server starts for each request, or the files alone.
            Where::Web(address) => {
                return Ok(match crate::http::reach(&address, writable)? {
                    Reached::Dvn(session) => Self::Far(session),
                    Reached::Files(client) => {
                        Self::Web(Box::new(Web::open(client, &address, limits)?))
                    }
                });
            }
            Where::Folder(path) => path,
        };
        let path = path.to_str().ok_or_else(|| elsewhere(address))?;
        let (root, db, alone) = locate(path)?;
        let options = OpenOptions {
            writable,
            limits,
            wait: Some(WAIT),
            ..OpenOptions::default()
        };
        let repo = Repo::open_at(root, db, false, alone, &options).map_err(|e| {
            match e.name == "repository-busy" {
                true => {
                    Error::conflict(format!("another program uses the repository at {address}"))
                        .named("repository-busy")
                }
                false => e,
            }
        })?;
        Ok(Self::Near(Box::new(repo)))
    }
    fn info(&self) -> Info {
        match self {
            Self::Near(repo) => repo.info(),
            Self::Far(session) => session.info.clone(),
            Self::Web(web) => web.info.clone(),
        }
    }
    fn source(&mut self) -> Result<Box<dyn Source + '_>> {
        Ok(match self {
            Self::Near(repo) => Box::new(Local::new(repo)?),
            Self::Far(session) => Box::new(Far::new(&mut session.pipe)?),
            Self::Web(web) => Box::new(&mut **web),
        })
    }
    fn send(&mut self, repo: &Repo, ask: &PushAsk) -> Result<Accepted> {
        match self {
            Self::Near(other) => other.accept_push(&mut Local::new(repo)?, ask),
            Self::Far(session) => session.push(repo, ask),
            Self::Web(_) => {
                Err(Error::unsupported("a web server takes no push").named("read-only"))
            }
        }
    }
    /// Let go of it in good order.
    fn end(self) {
        if let Self::Far(session) = self {
            session.end()
        }
    }
}
/// What a push asks of the repository that it goes to.
#[derive(Clone, Debug)]
pub(crate) struct PushAsk {
    pub branch: String,
    /// The commit that the branch is to name. None removes the branch.
    pub tip: Option<Id>,
    pub force: bool,
    pub tags: Vec<(String, Id)>,
}
/// What the repository that was pushed to did.
#[derive(Clone, Debug, Default)]
pub(crate) struct Accepted {
    pub copied: Copied,
    /// The tags that it wrote.
    pub tags: Vec<String>,
}
fn plural(n: u64, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{} {one}s", group(n)),
    }
}

/// How a name was moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NameChange {
    /// It was not there before.
    New,
    /// The new commit comes after the old one.
    Forward,
    /// The new commit does not come after the old one.
    Forced,
    /// It was where it is.
    Same,
    /// It is gone.
    Deleted,
}
impl NameChange {
    pub fn name(self) -> &'static str {
        match self {
            NameChange::New => "new",
            NameChange::Forward => "forward",
            NameChange::Forced => "forced",
            NameChange::Same => "same",
            NameChange::Deleted => "deleted",
        }
    }
}
/// A branch of a remote as it is known here, and how a fetch moved it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RemoteBranch {
    /// `REMOTE/BRANCH`.
    pub name: String,
    pub old: Option<String>,
    pub new: Option<String>,
    pub how: NameChange,
}
/// A fetch can index the commits and trees it checked while transferring them.
struct Received {
    copied: Copied,
    commits: Vec<(Id, Commit)>,
    trees: Trees,
}

/// What was copied from one repository to another.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Copied {
    pub commits: u64,
    pub chunks: u64,
    /// The bytes of the chunks as they are stored.
    pub bytes: u64,
    /// Files whose content the sender has forgotten, so that it is forgotten at the
    /// receiver as well.
    pub forgotten: u64,
    /// Files whose content the receiver has forgotten. It did not come back.
    pub kept_out: u64,
    packs: Vec<Id>,
}
impl Copied {
    /// What was copied, without the names of the packs that it went into.
    pub(crate) fn counts(&self) -> Self {
        Self {
            packs: Vec::new(),
            ..self.clone()
        }
    }
    pub(crate) fn counted([commits, chunks, bytes, forgotten, kept_out]: [u64; 5]) -> Self {
        Self {
            commits,
            chunks,
            bytes,
            forgotten,
            kept_out,
            packs: Vec::new(),
        }
    }
    fn told(&self) -> String {
        format!(
            "{}, {}, {} bytes",
            plural(self.commits, "commit"),
            plural(self.chunks, "chunk"),
            group(self.bytes)
        )
    }
    fn notes(&self, out: &mut String, there: &str, paint: Paint) {
        if self.kept_out != 0 {
            let line = format!(
                "stays forgotten: {} whose content dvn forget took out {there}",
                plural(self.kept_out, "file")
            );
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        if self.forgotten != 0 {
            let line = format!(
                "came without content: {} that dvn forget took out where it comes from",
                plural(self.forgotten, "file")
            );
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
    }
    fn fields(&self, end: &mut Object) {
        end.number("commits", self.commits)
            .number("chunks", self.chunks)
            .number("bytes", self.bytes)
            .number("forgotten", self.forgotten)
            .number("kept_out", self.kept_out);
    }
}
/// What a fetch brought.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Fetched {
    /// The data ID when fetching the files of dvn.lock.
    pub data: Option<String>,
    pub remote: String,
    pub address: String,
    /// The branches of the remote that are new here, moved or gone.
    pub branches: Vec<RemoteBranch>,
    /// The tags that came with them.
    pub tags: Vec<String>,
    pub copied: Copied,
}
impl Fetched {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let remote = paint.strong(&self.remote);
        if self.branches.is_empty() && self.tags.is_empty() {
            return format!("{} nothing new at {remote}\n", paint.strong("up to date:"));
        }
        let mut out = format!(
            "{} {remote}: {}\n",
            paint.head(Tone::Good, "fetched"),
            self.copied.told()
        );
        for moved in &self.branches {
            let name = paint.strong(&moved.name);
            let id = |id: &Option<String>| id.as_deref().map(|id| paint.id(id)).unwrap_or_default();
            let _ = match moved.how {
                NameChange::New => writeln!(
                    out,
                    "  {}      {name}  {}",
                    paint.tone(Tone::Good, "new"),
                    id(&moved.new)
                ),
                NameChange::Deleted => writeln!(
                    out,
                    "  {}  {name}  it is gone there",
                    paint.tone(Tone::Bad, "removed")
                ),
                how => writeln!(
                    out,
                    "  {}  {name}  {} -> {}",
                    paint.tone(
                        match how {
                            NameChange::Forced => Tone::Care,
                            _ => Tone::Good,
                        },
                        match how {
                            NameChange::Forced => "forced ",
                            _ => "forward",
                        }
                    ),
                    id(&moved.old),
                    id(&moved.new)
                ),
            };
        }
        for tag in &self.tags {
            let _ = writeln!(out, "  {}      {tag}", paint.tone(Tone::Good, "tag"));
        }
        self.copied.notes(&mut out, "here", paint);
        if self.data.is_some() {
            let _ = writeln!(
                out,
                "  {}",
                paint.soft("put the files in place: dvn checkout --lock")
            );
        }
        out
    }
    fn lines(&self, out: &mut String) {
        for moved in &self.branches {
            let mut line = Object::new("branch");
            line.text("name", &moved.name)
                .maybe("old", moved.old.as_deref())
                .maybe("new", moved.new.as_deref())
                .text("change", moved.how.name());
            let _ = writeln!(out, "{}", line.line());
        }
        for tag in &self.tags {
            let _ = writeln!(out, "{}", Object::new("tag").text("name", tag).line());
        }
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        self.lines(&mut out);
        let mut end = json::end();
        end.text("remote", &self.remote)
            .text("address", &self.address)
            .number("branches", self.branches.len() as u64)
            .number("tags", self.tags.len() as u64);
        if let Some(data) = &self.data {
            end.text("data", data);
        }
        self.copied.fields(&mut end);
        let _ = writeln!(out, "{}", end.line());
        out
    }
}
/// What `push` is to do beside sending a branch.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct PushOptions {
    /// Let the branch follow the one that it is pushed to.
    pub upstream: bool,
    /// NameChange the branch there even if that drops commits, and replace tags.
    pub force: bool,
    /// Send every tag as well.
    pub tags: bool,
    /// Remove the branch there.
    pub delete: bool,
}
impl PushOptions {
    pub fn new(upstream: bool, force: bool, tags: bool, delete: bool) -> Self {
        Self {
            upstream,
            force,
            tags,
            delete,
        }
    }
}
/// What a push did.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pushed {
    /// The data ID of the lock when following Git.
    pub data: Option<String>,
    pub remote: String,
    pub address: String,
    pub branch: String,
    /// The commit of the branch there before and now.
    pub old: Option<String>,
    pub new: Option<String>,
    pub how: NameChange,
    /// The tags that were sent.
    pub tags: Vec<String>,
    pub copied: Copied,
    /// Whether the branch follows the one there since now.
    pub follows: bool,
}
impl Pushed {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let (remote, branch) = (paint.strong(&self.remote), paint.strong(&self.branch));
        let id = |id: &Option<String>| id.as_deref().map(|id| paint.id(id)).unwrap_or_default();
        let (old, new) = (id(&self.old), id(&self.new));
        let sent = self.copied.told();
        let mut out = match self.how {
            NameChange::Same => format!(
                "{} {remote} has {branch} at {new} already\n",
                paint.strong("up to date:")
            ),
            NameChange::New => format!(
                "{} {branch} to {remote}, where it is new, at {new}: {sent}\n",
                paint.head(Tone::Good, "pushed")
            ),
            NameChange::Forward => format!(
                "{} {branch} to {remote}, {old} -> {new}: {sent}\n",
                paint.head(Tone::Good, "pushed")
            ),
            NameChange::Forced => format!(
                "{} {branch} to {remote} by force, {old} -> {new}: {sent}\n  {}\n",
                paint.head(Tone::Care, "pushed"),
                paint.soft("The commits that only led to the old one are without a name there, and its gc removes them")
            ),
            NameChange::Deleted => format!(
                "{} {branch} at {remote}. It was at {old}\n",
                paint.head(Tone::Good, "deleted")
            ),
        };
        for tag in &self.tags {
            let _ = writeln!(out, "  {}  {tag}", paint.tone(Tone::Good, "tag"));
        }
        if self.follows {
            let line = format!(
                "{} follows {}/{} from now on",
                self.branch, self.remote, self.branch
            );
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        self.copied.notes(&mut out, "there", paint);
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        for tag in &self.tags {
            let _ = writeln!(out, "{}", Object::new("tag").text("name", tag).line());
        }
        let mut end = json::end();
        end.text("remote", &self.remote)
            .text("address", &self.address)
            .text("branch", &self.branch)
            .maybe("old", self.old.as_deref())
            .maybe("new", self.new.as_deref())
            .text("change", self.how.name())
            .number("tags", self.tags.len() as u64)
            .flag("follows", self.follows);
        if let Some(data) = &self.data {
            end.text("data", data);
        }
        self.copied.fields(&mut end);
        let _ = writeln!(out, "{}", end.line());
        out
    }
}
/// A fetch and the merge that followed it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pulled {
    pub fetched: Fetched,
    /// The branch of the remote that was merged, as `REMOTE/BRANCH`.
    pub from: String,
    pub merged: Merged,
}
impl Pulled {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        format!(
            "{}{}",
            self.fetched.painted(paint),
            self.merged.painted(paint)
        )
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        self.fetched.lines(&mut out);
        out.push_str(&self.merged.json_with(|end| {
            end.text("remote", &self.fetched.remote)
                .text("upstream", &self.from);
            self.fetched.copied.fields(end)
        }));
        out
    }
}
/// A new repository that was made from another one.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Cloned {
    /// The folder of the clone.
    pub path: String,
    pub bare: bool,
    pub fetched: Fetched,
    pub head: Head,
    /// The working files that were put in place.
    pub files: Vec<(String, FileState)>,
}
impl Cloned {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let kind = match self.bare {
            true => " as a bare repository",
            false => "",
        };
        let mut out = format!(
            "{} {} into {}{kind}: {}\n",
            paint.head(Tone::Good, "cloned"),
            self.fetched.address,
            self.path,
            self.fetched.copied.told()
        );
        let line = match (&self.head.branch, &self.head.commit, self.bare) {
            (Some(branch), Some(id), false) => format!(
                "on {branch} at {}, which follows {ORIGIN}/{branch}: {} in place",
                &id[..id.len().min(12)],
                crate::report::files(self.files.len() as u64)
            ),
            (Some(branch), Some(id), true) => {
                format!("{branch} is at {}", &id[..id.len().min(12)])
            }
            (Some(branch), None, _) if self.fetched.branches.is_empty() => {
                format!("it has no commit yet. The first one here goes to {branch}")
            }
            (Some(branch), None, _) => {
                format!("it has no branch {branch}, so no files are in place: dvn branch -a")
            }
            (None, _, _) => String::new(),
        };
        let _ = writeln!(out, "  {}", paint.soft(&line));
        self.fetched.copied.notes(&mut out, "here", paint);
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        self.fetched.lines(&mut out);
        let mut end = json::end();
        end.text("path", &self.path)
            .flag("bare", self.bare)
            .text("remote", &self.fetched.remote)
            .text("address", &self.fetched.address)
            .maybe("branch", self.head.branch.as_deref())
            .maybe("head", self.head.commit.as_deref())
            .number("files", self.files.len() as u64);
        self.fetched.copied.fields(&mut end);
        let _ = writeln!(out, "{}", end.line());
        out
    }
}
/// The branch of a remote that the branch of `HEAD` follows, and how far the two are
/// apart.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Upstream {
    /// `REMOTE/BRANCH`.
    pub name: String,
    /// Commits here that the branch of the remote did not have when it was last seen.
    pub ahead: u64,
    /// Commits that it had then and that are not in the branch here.
    pub behind: u64,
}

impl Repo {
    /// The remotes with their addresses, by name.
    pub fn remotes(&self) -> Vec<(String, String)> {
        let all = self.state.settings.remotes.iter();
        all.map(|(name, address)| (name.clone(), address.clone()))
            .collect()
    }
    fn no_remote(&self, name: &str) -> Error {
        let e = Error::invalid(format!("there is no remote {name}")).named("unknown-remote");
        match self.state.settings.remotes.is_empty() {
            true => e.next("name a repository", format!("dvn remote add {name} PATH")),
            false => e.next("list the remotes", "dvn remote -v"),
        }
    }
    /// The remote of this name with its address. Without a name: the one that the branch
    /// of `HEAD` follows, or `origin`, or the only one.
    fn remote(&self, name: Option<&str>) -> Result<(String, String)> {
        let all = &self.state.settings.remotes;
        let follows = || {
            if self.lock().is_some() {
                return None;
            }
            let branch = self.state.head.as_ref()?;
            Some(self.state.settings.upstreams.get(branch)?.0.as_str())
        };
        let only = || match all.len() {
            1 => all.keys().next().map(String::as_str),
            _ => None,
        };
        let name = name
            .or_else(follows)
            .or_else(|| all.contains_key(ORIGIN).then_some(ORIGIN))
            .or_else(only);
        let Some(name) = name else {
            return Err(match all.is_empty() {
                true => Error::invalid("this repository knows no other one")
                    .named("unknown-remote")
                    .next("name one", "dvn remote add origin PATH"),
                false => Error::invalid("name the remote")
                    .named("unknown-remote")
                    .next("list the remotes", "dvn remote -v"),
            });
        };
        match all.get(name) {
            Some(address) => Ok((name.to_string(), address.clone())),
            None => Err(self.no_remote(name)),
        }
    }
    /// Give a repository a name. A path is kept in full, as seen from `cwd`.
    pub fn remote_add(&mut self, name: &str, address: &str, cwd: &Path) -> Result<()> {
        self.mutation()?;
        names::remote(name)?;
        if self.state.settings.remotes.contains_key(name) {
            return Err(Error::conflict(format!("there is a remote {name} already"))
                .named("remote-exists")
                .next(
                    "change its address",
                    format!("dvn remote set-url {name} PATH"),
                ));
        }
        // `origin/main` would then name two things.
        let start = format!("{name}/");
        let heads = self.state.refs.keys().filter_map(|k| k.strip_prefix(HEADS));
        if let Some(branch) = heads
            .chain(self.state.head.as_deref())
            .find(|b| b.starts_with(&start))
        {
            return Err(Error::conflict(format!(
                "the branch {branch} starts with {start}, which the branches of the remote {name} would as well"
            ))
            .named("branch-exists"));
        }
        let address = kept(address, cwd)?;
        self.set(|state| {
            state.settings.remotes.insert(name.to_string(), address);
        })?;
        Ok(())
    }
    /// Change the address of a remote.
    pub fn remote_set_url(&mut self, name: &str, address: &str, cwd: &Path) -> Result<()> {
        self.mutation()?;
        if !self.state.settings.remotes.contains_key(name) {
            return Err(self.no_remote(name));
        }
        let address = kept(address, cwd)?;
        self.set(|state| {
            state.settings.remotes.insert(name.to_string(), address);
        })?;
        Ok(())
    }
    /// Forget a remote: its name, what is known of its branches, and which branches
    /// follow it. The repository that it names stays as it is.
    pub fn remote_remove(&mut self, name: &str) -> Result<()> {
        self.mutation()?;
        if !self.state.settings.remotes.contains_key(name) {
            return Err(self.no_remote(name));
        }
        let start = format!("{REMOTES}{name}/");
        self.set(|state| {
            state.settings.remotes.remove(name);
            state
                .settings
                .upstreams
                .retain(|_, (remote, _)| remote != name);
            state.refs.retain(|full, _| !full.starts_with(&start));
        })?;
        Ok(())
    }
    /// Give a remote another name, with all that is known of it.
    pub fn remote_rename(&mut self, old: &str, new: &str) -> Result<()> {
        self.mutation()?;
        names::remote(new)?;
        let settings = &self.state.settings;
        if !settings.remotes.contains_key(old) {
            return Err(self.no_remote(old));
        }
        if settings.remotes.contains_key(new) {
            return Err(
                Error::conflict(format!("there is a remote {new} already")).named("remote-exists")
            );
        }
        let start = format!("{REMOTES}{old}/");
        self.set(|state| {
            let settings = &mut state.settings;
            if let Some(address) = settings.remotes.remove(old) {
                settings.remotes.insert(new.to_string(), address);
            }
            for (remote, _) in settings.upstreams.values_mut() {
                if remote == old {
                    *remote = new.to_string()
                }
            }
            let moved: Vec<String> = state
                .refs
                .keys()
                .filter(|k| k.starts_with(&start))
                .cloned()
                .collect();
            for full in moved {
                if let Some(id) = state.refs.remove(&full) {
                    state
                        .refs
                        .insert(format!("{REMOTES}{new}/{}", &full[start.len()..]), id);
                }
            }
        })?;
        Ok(())
    }
    /// Every setting with its value, under the names that Git has for them.
    pub fn config_list(&self) -> Vec<(String, String)> {
        let settings = &self.state.settings;
        let mut all = Vec::new();
        if settings.bare {
            all.push(("core.bare".to_string(), "true".to_string()))
        }
        for (key, value) in [
            ("user.name", &settings.name),
            ("user.email", &settings.email),
        ] {
            if !value.is_empty() {
                all.push((key.to_string(), value.clone()))
            }
        }
        for (name, address) in &settings.remotes {
            all.push((format!("remote.{name}.url"), address.clone()))
        }
        for (branch, (remote, theirs)) in &settings.upstreams {
            all.push((format!("branch.{branch}.remote"), remote.clone()));
            all.push((format!("branch.{branch}.merge"), format!("{HEADS}{theirs}")))
        }
        all
    }
    /// Let a branch, or the one that `HEAD` names, follow `REMOTE/BRANCH`, as
    /// `git branch -u` does, or with no upstream follow nothing any more. Returns the
    /// branch.
    pub fn set_upstream(&mut self, branch: Option<&str>, upstream: Option<&str>) -> Result<String> {
        self.mutation()?;
        self.leads()?;
        let branch = match branch {
            Some(branch) => branch.to_string(),
            None => self.state.head.clone().ok_or_else(|| {
                Error::invalid("HEAD is on no branch: name the branch that is to follow")
                    .named("no-upstream")
            })?,
        };
        if self.state.branch(&branch).is_none() {
            return Err(self.no_branch(&branch));
        }
        let Some(upstream) = upstream else {
            if !self.state.settings.upstreams.contains_key(&branch) {
                return Err(
                    Error::invalid(format!("the branch {branch} follows no branch"))
                        .named("no-upstream"),
                );
            }
            self.set(|state| _ = state.settings.upstreams.remove(&branch))?;
            return Ok(branch);
        };
        let (remote, theirs) = upstream.split_once('/').ok_or_else(|| {
            Error::invalid(format!(
                "{upstream} names no branch of a remote. Expected REMOTE/BRANCH, such as origin/main"
            ))
        })?;
        self.remote(Some(remote))?;
        // As in Git: only a branch that was seen there.
        if !self
            .state
            .refs
            .contains_key(&format!("{REMOTES}{upstream}"))
        {
            return Err(Error::invalid(format!(
                "{upstream} is not known here: no fetch or push has seen the branch {theirs} of {remote}"
            ))
            .named("unknown-revision")
            .next("see what the remote has", format!("dvn fetch {}", crate::word(remote)))
            .next("list its branches", "dvn branch -a"));
        }
        let follows = (remote.to_string(), theirs.to_string());
        self.set(|state| _ = state.settings.upstreams.insert(branch.clone(), follows))?;
        Ok(branch)
    }
    /// The value of a setting, if it is set.
    pub fn config_get(&self, key: &str) -> Option<String> {
        let all = self.config_list().into_iter();
        all.rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }
    /// Set who makes the commits of this repository: `user.name` or `user.email`. None
    /// takes the setting away.
    pub fn config_set(&mut self, key: &str, value: Option<&str>) -> Result<()> {
        self.mutation()?;
        let value = value.unwrap_or("").trim();
        if !Settings::line(value) {
            return Err(Error::invalid(format!(
                "{key} takes one line of at most 200 characters"
            )));
        }
        let name = match key {
            "user.name" => true,
            "user.email" => false,
            _ => {
                return Err(Error::invalid(format!(
                    "{key} cannot be set here. dvn config sets user.name and user.email, and dvn remote and dvn push -u set the rest"
                ))
                .named("unknown-key"));
            }
        };
        self.set(|state| match name {
            true => state.settings.name = value.to_string(),
            false => state.settings.email = value.to_string(),
        })?;
        Ok(())
    }
    /// Who makes the commits here, as far as it is set in this repository.
    pub fn author(&self) -> (Option<String>, Option<String>) {
        let some = |text: &String| (!text.is_empty()).then(|| text.clone());
        (
            some(&self.state.settings.name),
            some(&self.state.settings.email),
        )
    }
    pub(crate) fn upstream_of(&self, branch: &str) -> Option<(String, Id)> {
        let (remote, theirs) = self.state.settings.upstreams.get(branch)?;
        let name = format!("{remote}/{theirs}");
        let id = self.state.refs.get(&format!("{REMOTES}{name}"))?;
        Some((name, *id))
    }
    /// The branch of a remote that the branch of `HEAD` follows, if it was seen yet.
    pub fn upstream(&self) -> Result<Option<Upstream>> {
        let Some((name, theirs)) = self.state.head.as_deref().and_then(|b| self.upstream_of(b))
        else {
            return Ok(None);
        };
        let (ahead, behind) = match self.state.tip {
            Some(ours) if ours == theirs => (0, 0),
            Some(ours) => crate::history::History::ahead_behind(self, ours, theirs)?,
            None => (0, self.before(&[theirs])?.len()),
        };
        Ok(Some(Upstream {
            name,
            ahead: ahead as u64,
            behind: behind as u64,
        }))
    }
    /// What this repository says of itself to another one.
    pub(crate) fn info(&self) -> Info {
        let heads = self.state.refs.iter();
        let heads =
            heads.filter_map(|(name, id)| Some((name.strip_prefix(HEADS)?.to_string(), *id)));
        Info {
            profile: self.profile,
            compact: self.compact,
            bare: self.bare(),
            follows_git: self.leads().is_err(),
            head: self.state.head.clone(),
            heads: heads.collect(),
            tags: self.tag_list(),
        }
    }
    /// Reach the repository that an address names, to exchange commits with it.
    fn reach(&self, address: &str, writable: bool) -> Result<Other> {
        // Before it is opened: this program holds the lock of its own repository.
        if let Where::Folder(path) = place(address)?
            && let Some(path) = path.to_str()
            && let Ok((_, db, _)) = locate(path)
            && db.canonicalize()? == self.db.canonicalize()?
        {
            return Err(Error::invalid(format!(
                "{address} is this repository itself"
            )));
        }
        let other = Other::reach(address, writable, self.limits)?;
        let info = other.info();
        if (info.profile, info.compact) != (self.profile, self.compact) {
            return Err(Error::invalid(format!(
                "the repository at {address} was made with another --profile or --storage than this one, and the two cannot exchange commits"
            ))
            .named("other-format"));
        }
        Ok(other)
    }
    /// Whether the content of a file is here in full.
    fn whole(&self, store: &Store, file: Id) -> bool {
        let dir = self.db.join("manifests");
        let here = |chunk: Id, _| match store.contains(&chunk)? {
            true => Ok(()),
            false => Err(bad("a chunk is not here")),
        };
        pages::visit(&dir, self.profile, file, None, |_| {}, here).is_ok()
    }
    /// Bring what a batch of incoming files lacks. Every chunk must then be
    /// here, at the length the file says. Sealing checked the incoming packs.
    /// Read reused chunks once before a branch can point to the new commits.
    fn take_chunks(
        &self,
        source: &mut dyn Source,
        store: &mut Store,
        batch: &mut Vec<(Id, u32)>,
        used: &mut [Vec<u64>],
        copied: &mut Copied,
    ) -> Result<()> {
        let mut wanted = Vec::new();
        for (id, _) in batch.iter() {
            if !store.contains(id)? {
                wanted.push(*id);
            }
        }
        if !wanted.is_empty() {
            let (packs, tmp) = (self.db.join("packs"), self.db.join("tmp"));
            let (new, chunks, bytes) = source.chunks(store, &wanted, &packs, &tmp)?;
            copied.packs.extend(new);
            copied.chunks += chunks;
            copied.bytes += bytes;
        }
        let (recent, limits) = store.shared(self.shares().both());
        crate::parallel::ordered(
            limits,
            |check: &Check| check.cost(store),
            |check| check.run(store, &recent),
            |()| Ok(()),
            |push| {
                for (id, len) in batch.drain(..) {
                    if let Some(check) = store.first_use(id, len, used)? {
                        push(check)?;
                    }
                }
                Ok(())
            },
        )
    }
    /// Copy into this repository what the commits `tips` of a source need and what is
    /// not here. Nothing of it has a name here afterwards: the caller adds the new packs
    /// to the state and moves the names, in one step.
    ///
    /// Content that was forgotten here stays out, unless a commit of `whole` has it:
    /// those are the commits that a branch here is about to name, and what a branch
    /// names is never forgotten. Content that the source has forgotten is forgotten here
    /// from now on, if it is not here.
    fn receive(&mut self, source: &mut dyn Source, tips: &[Id], whole: &[Id]) -> Result<Received> {
        self.mutation()?;
        let mut have = Have::new(self);
        source.history(tips, &mut have)?;
        let (theirs, their_commits) = (
            source.manifests().to_path_buf(),
            source.commits().to_path_buf(),
        );
        // The commits that are not here, each before those that it follows.
        let (mut new, mut seen, mut edge) = (Vec::new(), BTreeSet::new(), BTreeSet::new());
        let mut open: Vec<Id> = tips.to_vec();
        let (mut merges, mut notes) = (false, false);
        while let Some(id) = open.pop() {
            if have.contains(&id)? {
                edge.insert(id);
                continue;
            }
            if !seen.insert(id) {
                continue;
            }
            let commit = Commit::load(&their_commits, id)?;
            merges |= !commit.merged.is_empty();
            notes |= !commit.notes.is_empty();
            open.extend(commit.parents());
            new.push((id, commit))
        }
        drop(seen);
        // What a commit here has is here, unless it was forgotten.
        let mut held = BTreeSet::new();
        for id in edge {
            held.extend(self.tree(Some(id))?.into_values())
        }
        let mut trees = Vec::new();
        let mut listed = BTreeSet::new();
        for (_, commit) in new.iter().rev() {
            if listed.insert(commit.tree) {
                trees.push(commit.tree)
            }
        }
        source.trees(&trees)?;
        // The files of the oldest commits first: later ones build on their chunks.
        let mut files = Vec::new();
        let mut loaded = Trees::default();
        for tree in &trees {
            let paths = load_tree(&theirs, *tree)?;
            for &file in paths.values() {
                if listed.insert(file) {
                    files.push(file)
                }
            }
            loaded.remember(self, *tree, paths);
        }
        let mut hold = BTreeSet::new();
        for id in whole {
            hold.extend(match have.contains(id)? {
                true => self.tree(Some(*id))?.into_values(),
                false => load_tree(&theirs, Commit::load(&their_commits, *id)?.tree)?.into_values(),
            })
        }
        files.extend(hold.iter().filter(|file| listed.insert(**file)));
        drop(listed);
        // What is needed of each file: nothing, its record, or all of it.
        let mut asked = Vec::new();
        for file in &files {
            let must = hold.contains(file);
            if self.forgotten.contains(file) && !must {
                asked.push((*file, false))
            } else if !held.contains(file) || self.forgotten.contains(file) {
                asked.push((*file, true))
            }
        }
        source.files(&asked)?;
        let mut copied = Copied::default();
        let mut kept_out = 0;
        let records = Records::new(&self.db.join("manifests"));
        let mut store = self.store()?;
        let mut newly = BTreeSet::new();
        let mut used = vec![Vec::new(); self.state.packs.len()];
        let mut batch = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (file, all) in asked {
            if !all {
                // Its record says how long it was, and that stays known.
                carry(&theirs, &records, file, b"F")?;
                kept_out += 1;
                continue;
            }
            if source.forgotten(&file) {
                if hold.contains(&file) {
                    return Err(bad(
                        "the last commit of a branch names content that was forgotten",
                    ));
                }
                if !self.whole(&store, file) {
                    carry(&theirs, &records, file, b"F")?;
                    newly.insert(file);
                }
                continue;
            }
            let mut lists = Vec::new();
            pages::visit(
                &theirs,
                self.profile,
                file,
                None,
                |page| lists.push(page),
                |chunk, len| {
                    if seen.insert((chunk, len)) {
                        batch.push((chunk, len));
                        if batch.len() >= BATCH {
                            seen.clear();
                            self.take_chunks(
                                source,
                                &mut store,
                                &mut batch,
                                &mut used,
                                &mut copied,
                            )?;
                        }
                    }
                    Ok(())
                },
            )?;
            for page in lists {
                carry(&theirs, &records, page, b"LN")?
            }
            carry(&theirs, &records, file, b"F")?;
        }
        drop(seen);
        if !batch.is_empty() {
            self.take_chunks(source, &mut store, &mut batch, &mut used, &mut copied)?;
        }
        drop(store);
        stop("receive-chunks");
        for tree in trees {
            carry(&theirs, &records, tree, b"T")?
        }
        records.flush()?;
        // The header says what the commits need before the first of them is there.
        if merges {
            self.raise(Level::Merges)?
        } else if notes {
            self.raise(Level::Notes)?
        }
        let commits = Records::new(&self.db.join("commits"));
        for (id, commit) in &new {
            // Publish the record we checked, without opening it at the
            // source a second time.
            let (kind, data) = commit.record()?;
            if commits.put(kind, &data)? != *id {
                return Err(bad("commit ID differs after transfer"));
            }
        }
        commits.flush()?;
        stop("receive-records");
        copied.commits = new.len() as u64;
        copied.kept_out = kept_out;
        copied.forgotten = newly.len() as u64;
        if !newly.is_empty() {
            self.forgotten.extend(newly);
            crate::forget::save(&self.db, &self.forgotten)?
        }
        Ok(Received {
            copied,
            commits: new,
            trees: loaded,
        })
    }
    /// Take from another repository what its branches lead to. With `mirror` its branches
    /// become the branches here, as in a bare clone, and otherwise they are noted under
    /// the name of the remote.
    fn take(
        &mut self,
        remote: &str,
        address: &str,
        info: &Info,
        source: &mut dyn Source,
        prune: bool,
        mirror: bool,
    ) -> Result<Fetched> {
        let heads = &info.heads;
        let tips: Vec<Id> = heads.iter().map(|(_, id)| *id).collect();
        let Received {
            copied,
            commits,
            trees,
        } = self.receive(source, &tips, &[])?;
        let prefix = match mirror {
            true => HEADS.to_string(),
            false => format!("{REMOTES}{remote}/"),
        };
        let short = |branch: &str| match mirror {
            true => branch.to_string(),
            false => format!("{remote}/{branch}"),
        };
        let mut state = self.state.clone();
        state.packs.extend(&copied.packs);
        let mut branches = Vec::new();
        for (branch, id) in heads {
            names::branch(branch)?;
            let old = state.refs.insert(format!("{prefix}{branch}"), *id);
            let how = match old {
                None => NameChange::New,
                Some(old) if old == *id => continue,
                Some(old) => match crate::history::History::is_ancestor(self, old, *id)? {
                    true => NameChange::Forward,
                    false => NameChange::Forced,
                },
            };
            branches.push(RemoteBranch {
                name: short(branch),
                old: old.map(|old| hex(&old)),
                new: Some(hex(id)),
                how,
            })
        }
        if prune && !mirror {
            let live: BTreeSet<_> = heads.iter().map(|(name, _)| name.as_str()).collect();
            let gone: Vec<String> = state
                .refs
                .keys()
                .filter(|full| {
                    full.strip_prefix(&prefix[..])
                        .is_some_and(|branch| !live.contains(branch))
                })
                .cloned()
                .collect();
            for full in gone {
                let old = state.refs.remove(&full);
                branches.push(RemoteBranch {
                    name: short(&full[prefix.len()..]),
                    old: old.map(|old| hex(&old)),
                    new: None,
                    how: NameChange::Deleted,
                })
            }
        }
        if mirror {
            state.tip = state.head.as_ref().and_then(|branch| state.branch(branch))
        }
        let data = self.fetched_lock(&tips)?;
        // Discard known names before walking the history. An ordinary no-op
        // fetch with tags needs no ancestry walk.
        let mut updates = Vec::new();
        if !info.tags.is_empty() {
            let mut taken: BTreeSet<_> = self
                .tag_names()?
                .into_iter()
                .map(|name| name.to_ascii_lowercase())
                .collect();
            taken.extend(
                state
                    .refs
                    .keys()
                    .filter_map(|name| name.strip_prefix(HEADS))
                    .chain(state.head.as_deref())
                    .map(str::to_ascii_lowercase),
            );
            for (key, (name, id)) in tags::by_name(&info.tags)? {
                if !taken.contains(&key) {
                    updates.push(Update {
                        name: name.clone(),
                        old: None,
                        new: *id,
                    });
                }
            }
            if !updates.is_empty() {
                let reach: BTreeSet<_> = self.before(&tips)?.into_iter().collect();
                updates.retain(|tag| reach.contains(&tag.new));
            }
        }
        let tags = if !updates.is_empty()
            || state.packs != self.state.packs
            || state.refs != self.state.refs
        {
            let key = self.stage_state(&mut state)?;
            if self.lock().is_some() {
                stop("fetch-lock");
                self.lock_stands()?;
            }
            self.publish_refs(key, state, updates, "fetch-tags")?
        } else {
            Vec::new()
        };
        Cache::fetched(self, &commits, trees);
        Ok(Fetched {
            data,
            remote: remote.to_string(),
            address: address.to_string(),
            branches,
            tags,
            copied,
        })
    }
    /// Repair from working files and ask a named remote for the remaining chunks.
    /// No commit or branch is brought along. This also works in a bare repository.
    pub fn repair_from(&mut self, remote: &str) -> Result<crate::Verified> {
        let (_, address) = self.remote(Some(remote))?;
        self.repair_with(Some(&address))
    }
    pub(crate) fn remote_repairs(
        &self,
        address: &str,
        store: &Store,
        chunks: Vec<(Id, u32)>,
        repairs: &mut Repairs,
    ) -> Result<()> {
        let mut other = self.reach(address, false)?;
        let tmp = self.db.join("tmp");
        // A normal fetch skips chunks in the index, including damaged ones.
        // Hide just those chunks and keep incoming packs apart from the ones in use.
        let dir = tempfile::Builder::new()
            .prefix(&format!("repair-{}", unique()))
            .rand_bytes(0)
            .tempdir_in(&tmp)?;
        let wanted: Vec<_> = chunks.iter().map(|&(key, _)| key).collect();
        let mut incoming = repairs.receiving(store, dir.path(), &wanted);
        other
            .source()?
            .chunks(&mut incoming, &wanted, dir.path(), &tmp)?;
        other.end();
        stop("repair-received");
        for (key, len) in chunks {
            repairs.take(store, &tmp, &incoming, key, len)?;
        }
        Ok(())
    }
    /// Bring what the branches of a remote lead to, and note where they are. No working
    /// file and no branch of this repository changes.
    pub fn fetch(&mut self, remote: Option<&str>, prune: bool) -> Result<Fetched> {
        self.fetch_from(remote, prune, None)
    }
    fn fetch_from(
        &mut self,
        remote: Option<&str>,
        prune: bool,
        want: Option<&str>,
    ) -> Result<Fetched> {
        self.mutation()?;
        self.locked()?;
        let (remote, address) = self.remote(remote)?;
        let mut other = self.reach(&address, false)?;
        let info = other.info();
        // A tracking ref can outlive its branch. Only this advertisement
        // tells a pull what it may merge, even if no commits are new.
        if let Some(branch) = want
            && !info.heads.iter().any(|(name, _)| name == branch)
        {
            other.end();
            return Err(Error::invalid(format!("{remote} has no branch {branch}"))
                .named("unknown-revision")
                .next("list its branches", "dvn branch -a"));
        }
        let fetched = {
            let mut source = other.source()?;
            self.take(&remote, &address, &info, &mut *source, prune, false)?
        };
        other.end();
        Ok(fetched)
    }
    /// The remote and its branch that a push or a pull without names means: what the
    /// branch of `HEAD` follows.
    fn followed(&self, remote: Option<&str>, verb: &str) -> Result<(String, String, String)> {
        let Some(branch) = self.state.head.clone() else {
            return Err(
                Error::invalid("HEAD names no branch, so name the remote and the branch")
                    .named("no-upstream")
                    .next("for example", format!("dvn {verb} origin main")),
            );
        };
        match self.state.settings.upstreams.get(&branch) {
            Some((there, theirs)) if remote.is_none_or(|remote| remote == there) => {
                Ok((there.clone(), branch, theirs.clone()))
            }
            _ => {
                let remote = remote.unwrap_or(ORIGIN);
                let flag = match verb {
                    "push" => "-u ",
                    _ => "",
                };
                Err(
                    Error::invalid(format!("the branch {branch} follows no branch of {remote}"))
                        .named("no-upstream")
                        .next("name both", format!("dvn {verb} {flag}{remote} {branch}")),
                )
            }
        }
    }
    /// Take a branch that another repository pushes: copy what its commit needs, and
    /// move the branch here to it. This is the receiving half of a push, and it runs in
    /// the repository that is pushed to, on whichever machine that is.
    ///
    /// The one who pushes has looked at what is here and refuses most of this first, in
    /// better words. Nothing here relies on that.
    pub(crate) fn accept_push(
        &mut self,
        source: &mut dyn Source,
        ask: &PushAsk,
    ) -> Result<Accepted> {
        self.mutation()?;
        if self.leads().is_err() {
            return Err(Error::invalid(
                "this repository follows Git, whose branches say which data is in place here",
            )
            .named("follows-git"));
        }
        let branch = &ask.branch;
        names::branch(branch)?;
        let full = format!("{HEADS}{branch}");
        let old = self.state.branch(branch);
        let on_it = self.state.head.as_deref() == Some(&branch[..]);
        let in_use = || {
            Error::conflict(format!("{branch} is the branch that this repository is on"))
                .named("branch-in-use")
        };
        let Some(tip) = ask.tip else {
            if old.is_none() {
                return Err(Error::invalid(format!("there is no branch {branch} here"))
                    .named("unknown-revision"));
            }
            if on_it {
                return Err(in_use());
            }
            self.set(|state| {
                state.refs.remove(&full);
                state.settings.upstreams.remove(branch);
            })?;
            return Ok(Accepted::default());
        };
        if on_it && !self.bare() {
            return Err(in_use());
        }
        // The tags that come along, and those that they replace.
        let mut updates = Vec::new();
        if old.is_none() && !on_it {
            self.free(branch)?;
        }
        if !ask.tags.is_empty() {
            let here = self.tag_list();
            let by_name = tags::by_name(&here)?;
            for (key, (name, id)) in tags::by_name(&ask.tags)? {
                let (name, old) = match by_name.get(&key) {
                    Some((_, old)) if old == id => continue,
                    Some((old, _)) if !ask.force => {
                        return Err(Error::conflict(format!(
                            "there is a tag {old} here already, at another commit"
                        ))
                        .named("tag-exists"));
                    }
                    Some((old, id)) => (old, Some(*id)),
                    None => (name, None),
                };
                updates.push(Update {
                    name: name.clone(),
                    old,
                    new: *id,
                });
            }
        }
        let mut tips = vec![tip];
        tips.extend(updates.iter().map(|tag| tag.new));
        // What a branch names is whole, also where it was forgotten once.
        let copied = self.receive(source, &tips, &[tip])?.copied;
        if let Some(old) = old
            && !ask.force
            && old != tip
            && !crate::history::History::is_ancestor(self, old, tip)?
        {
            return Err(Error::conflict(format!(
                "the branch {branch} has commits here that the push would drop"
            ))
            .named("not-fast-forward")
            .next("bring them first", "dvn pull"));
        }
        let mut state = self.state.clone();
        state.packs.extend(&copied.packs);
        match on_it {
            true => state.set_tip(Some(tip)),
            false => _ = state.refs.insert(full, tip),
        }
        let written = if !updates.is_empty()
            || state.packs != self.state.packs
            || state.refs != self.state.refs
        {
            let key = self.stage_stored(&mut state)?;
            self.publish_refs(key, state, updates, "push-tags")?
        } else {
            Vec::new()
        };
        Ok(Accepted {
            copied: copied.counts(),
            tags: written,
        })
    }
    /// Send a branch to a remote: every commit that it leads to and that is not there,
    /// and then the branch there is moved to the commit that it has here.
    ///
    /// Without `force`, the branch there moves only forward. A branch that the other
    /// repository has its working files on is not moved at all.
    pub fn push(
        &mut self,
        remote: Option<&str>,
        branch: Option<&str>,
        options: PushOptions,
    ) -> Result<Pushed> {
        self.mutation()?;
        let locked = self
            .locked()?
            .map(|_| self.push_lock(branch, options))
            .transpose()?;
        let (remote, branch) = match (&locked, branch) {
            (Some((name, _)), _) => (self.remote(remote)?.0, name.clone()),
            (None, Some(branch)) => (self.remote(remote)?.0, branch.to_string()),
            (None, None) => {
                let (there, branch, theirs) = self.followed(remote, "push")?;
                if theirs != branch {
                    return Err(Error::invalid(format!(
                        "the branch {branch} follows {there}/{theirs}, which has another name"
                    ))
                    .named("no-upstream")
                    .next("say where it goes", format!("dvn push {there} {branch}")));
                }
                (there, branch)
            }
        };
        let (_, address) = self.remote(Some(&remote))?;
        names::branch(&branch)?;
        if !options.delete
            && locked.is_none()
            && self.state.head.as_deref() == Some(&branch[..])
            && self.state.tip.is_none()
        {
            return Err(Error::invalid(format!(
                "the branch {branch} has no commit yet, so there is nothing to push"
            ))
            .named("unknown-revision")
            .next(
                "make the first one",
                "dvn add PATH, then dvn commit -m MESSAGE",
            ));
        }
        let local = match (locked, options.delete) {
            (Some((_, tip)), _) => Some(tip),
            (None, true) => None,
            (None, false) => Some(
                self.state
                    .branch(&branch)
                    .ok_or_else(|| self.no_branch(&branch))?,
            ),
        };
        let mut other = self.reach(&address, true)?;
        let info = other.info();
        if info.follows_git {
            return Err(Error::invalid(format!(
                "the repository at {address} follows Git, whose branches say which data is in place there"
            ))
            .named("follows-git"));
        }
        if self.lock().is_some() && !info.bare {
            return Err(Error::invalid("send data history to a bare repository")
                .next("make one", "dvn init --bare PATH"));
        }
        let old = info.heads.iter().find(|(name, _)| *name == branch);
        let old = old.map(|(_, id)| *id);
        let on_it = info.head.as_deref() == Some(&branch[..]);
        let tracking = format!("{REMOTES}{remote}/{branch}");
        let mut pushed = Pushed {
            data: self.lock().map(crate::Lock::data_id).transpose()?,
            remote: remote.clone(),
            address: address.clone(),
            branch: branch.clone(),
            old: old.map(|old| hex(&old)),
            new: local.map(|new| hex(&new)),
            how: NameChange::Deleted,
            tags: Vec::new(),
            copied: Copied::default(),
            follows: false,
        };
        let mut ask = PushAsk {
            branch: branch.clone(),
            tip: local,
            force: options.force,
            tags: Vec::new(),
        };
        let Some(local) = local else {
            if old.is_none() {
                return Err(Error::invalid(format!("{remote} has no branch {branch}"))
                    .named("unknown-revision"));
            }
            if on_it {
                return Err(Error::conflict(format!(
                    "{branch} is the branch that the repository at {address} is on"
                ))
                .named("branch-in-use"));
            }
            other.send(self, &ask)?;
            other.end();
            self.set(|state| {
                state.refs.remove(&tracking);
                let follows =
                    |(there, theirs): &(String, String)| *there == remote && *theirs == branch;
                state.settings.upstreams.retain(|_, up| !follows(up));
            })?;
            return Ok(pushed);
        };
        if on_it && !info.bare {
            return Err(Error::conflict(format!(
                "the repository at {address} has its working files on {branch}, and a push would move the branch away from under them"
            ))
            .named("branch-in-use")
            .next("push to a repository without working files, made with", "dvn init --bare PATH")
            .next("or take the commits from there, in that repository", "dvn pull"));
        }
        pushed.how = match old {
            None => NameChange::New,
            Some(old) if old == local => NameChange::Same,
            Some(old) => {
                let forward = self.commit_obj(old).is_ok()
                    && crate::history::History::is_ancestor(self, old, local)?;
                match (forward, options.force) {
                    (true, _) => NameChange::Forward,
                    (false, true) => NameChange::Forced,
                    (false, false) => {
                        let r = crate::word(&remote);
                        if self.lock().is_some() {
                            return Err(Error::conflict(format!(
                                "{remote} has commits on {branch} that the push would drop"
                            ))
                            .named("not-fast-forward")
                            .next("bring the data history", format!("dvn fetch {r}"))
                            .next("merge the branches in Git", "git pull --no-rebase"));
                        }
                        return Err(Error::conflict(format!(
                            "{remote} has commits on {branch} that are not here, and the push would drop them"
                        ))
                        .named("not-fast-forward")
                        .next("bring them first", format!("dvn fetch {r}"))
                        .next("merge the fetched branch", format!("dvn merge {remote}/{branch}")));
                    }
                }
            }
        };
        if options.tags {
            let advertised = tags::by_name(&info.tags)?;
            for (name, id) in self.tag_list() {
                let there = advertised.get(&name.to_ascii_lowercase());
                match there {
                    Some((_, old)) if *old == id => continue,
                    Some((old, _)) if !options.force => {
                        return Err(Error::conflict(format!(
                            "{remote} has a tag {old} already, at another commit"
                        ))
                        .named("tag-exists")
                        .next(
                            "destroy it there and send this one",
                            format!(
                                "dvn push --tags --force {} {}",
                                crate::word(&remote),
                                crate::word(&branch)
                            ),
                        ));
                    }
                    _ => ask.tags.push((name, id)),
                }
            }
        }
        if self.lock().is_some() {
            self.lock_stands()?;
        }
        let done = other.send(self, &ask)?;
        other.end();
        pushed.copied = done.copied;
        pushed.tags = done.tags;
        stop("push-noted");
        let follow = options.upstream;
        pushed.follows = follow
            && self.state.settings.upstreams.get(&branch)
                != Some(&(remote.clone(), branch.clone()));
        self.set(|state| {
            state.refs.insert(tracking, local);
            if follow {
                state
                    .settings
                    .upstreams
                    .insert(branch.clone(), (remote, branch));
            }
        })?;
        Ok(pushed)
    }
    /// Resolve the implicit remote before fetching other remotes for pull --all.
    pub fn pull_target(
        &self,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> Result<(String, String)> {
        self.worktree()?;
        self.leads()?;
        self.not_merging()?;
        match branch {
            Some(branch) => Ok((self.remote(remote)?.0, branch.to_string())),
            None => {
                let (there, _, theirs) = self.followed(remote, "pull")?;
                Ok((there, theirs))
            }
        }
    }
    fn fetch_for_pull(
        &mut self,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> Result<(Fetched, String)> {
        self.mutation()?;
        let (remote, theirs) = self.pull_target(remote, branch)?;
        let fetched = self.fetch_from(Some(&remote), false, Some(&theirs))?;
        Ok((fetched, format!("{remote}/{theirs}")))
    }
    /// Fetch from a remote and merge its branch into the branch of `HEAD`. Without names:
    /// the branch that this one follows. It merges: a pull that rebases is a fetch and then a rebase.
    pub fn pull(
        &mut self,
        remote: Option<&str>,
        branch: Option<&str>,
        ff_only: bool,
    ) -> Result<Pulled> {
        let (fetched, from) = self.fetch_for_pull(remote, branch)?;
        let merged = self.merge(&from, MergeOptions::new(ff_only, false), None)?;
        Ok(Pulled {
            fetched,
            from,
            merged,
        })
    }
    /// Fetch, and put the commits of this branch after the branch that it follows, or
    /// after `branch` of `remote`: `pull --rebase`.
    pub fn pull_rebase(
        &mut self,
        remote: Option<&str>,
        branch: Option<&str>,
    ) -> Result<(Fetched, String, crate::Sequenced)> {
        let (fetched, from) = self.fetch_for_pull(remote, branch)?;
        let done = self.rebase(Some(&from), None, None)?;
        Ok((fetched, from, done))
    }
    /// Make a new repository from the one that `source` names: in the folder `dir`, or
    /// in one below `cwd` that is named like the source. It gets the profile and the
    /// storage of the source, knows it as `origin`, and its branch follows the branch
    /// that the source is on, whose files are put in place. A bare clone has the
    /// branches of the source as its own, and no working files.
    pub fn clone_from(
        source: &str,
        cwd: &Path,
        dir: Option<&Path>,
        bare: bool,
        branch: Option<&str>,
        limits: crate::Limits,
    ) -> Result<(Repo, Cloned)> {
        if let Some(branch) = branch {
            crate::names::branch(branch)?
        }
        let address = kept(source, cwd)?;
        let last = match place(&address)? {
            Where::Folder(path) => locate(path.to_str().ok_or_else(|| elsewhere(source))?)?.0,
            Where::Ssh(ssh) => PathBuf::from(ssh.path.trim_end_matches('/')),
            Where::Web(address) => {
                let path = crate::web::address(&address)?.1.trim_end_matches('/');
                let path = path.strip_suffix("/.dvn").unwrap_or(path);
                PathBuf::from(unescaped(path).unwrap_or_else(|_| path.to_string()))
            }
        };
        let named = || {
            let name = last.file_name()?.to_str()?;
            let name = name
                .strip_suffix(".dvn")
                .filter(|rest| !rest.is_empty())
                .unwrap_or(name);
            Some(match bare {
                true => format!("{name}.dvn"),
                false => name.to_string(),
            })
        };
        let target = match dir {
            Some(dir) => cwd.join(dir),
            None => cwd.join(named().ok_or_else(|| {
                Error::invalid("name the folder for the clone: dvn clone PATH FOLDER")
            })?),
        };
        let target = tidy(&std::path::absolute(target)?);
        let exists = || {
            let path = target.display().to_string();
            Error::conflict(format!("{path} exists already and is not empty"))
                .named("destination-exists")
                .about(path)
        };
        let made = match fs::symlink_metadata(&target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(e) => return Err(e.into()),
            Ok(m) if m.is_dir() && fs::read_dir(&target)?.next().is_none() => false,
            Ok(_) => return Err(exists()),
        };
        let mut other = Other::reach(&address, false, limits)?;
        let info = other.info();
        let mut work = || -> Result<(Repo, Cloned)> {
            let options = OpenOptions {
                writable: true,
                limits,
                ..OpenOptions::default()
            };
            let mut repo = match bare {
                true => {
                    Repo::init_bare(&target, info.profile, info.compact)?;
                    Repo::open_at(target.clone(), target.clone(), false, true, &options)?
                }
                false => {
                    fs::create_dir_all(&target)?;
                    Repo::init_with_storage(&target, info.profile, info.compact)?;
                    Repo::open_by(&target, &options)?
                }
            };
            // The branch that was asked for, or the one that the source is on.
            let head = match branch {
                Some(branch) => branch.to_string(),
                None => info.head.clone().unwrap_or_else(|| MAIN.to_string()),
            };
            // First what makes a clone that was stopped one that `dvn pull` completes.
            repo.set(|state| {
                state
                    .settings
                    .remotes
                    .insert(ORIGIN.to_string(), address.clone());
                state.set_head(Some(head.clone()), None);
                if !bare {
                    let follows = (ORIGIN.to_string(), head.clone());
                    state.settings.upstreams.insert(head.clone(), follows);
                }
            })?;
            stop("clone-named");
            let fetched = {
                let mut source = other.source()?;
                repo.take(ORIGIN, &address, &info, &mut *source, false, bare)?
            };
            stop("clone-fetched");
            let from = format!("{ORIGIN}/{head}");
            let there = match bare {
                true => format!("{HEADS}{head}"),
                false => format!("{REMOTES}{from}"),
            };
            if branch.is_some() && !repo.state.refs.contains_key(&there) {
                return Err(Error::invalid(format!(
                    "the repository at {address} has no branch {head}"
                ))
                .named("unknown-revision"));
            }
            let files = match !bare && repo.state.refs.contains_key(&format!("{REMOTES}{from}")) {
                true => {
                    repo.merge(&from, MergeOptions::new(false, false), None)?
                        .files
                }
                false => Vec::new(),
            };
            let cloned = Cloned {
                path: target.display().to_string(),
                bare,
                fetched,
                head: repo.head(),
                files,
            };
            Ok((repo, cloned))
        };
        let done = work().inspect_err(|_| {
            // Nothing was here before, so all of it is what the clone left.
            match made {
                true => _ = fs::remove_dir_all(&target),
                false => {
                    for entry in fs::read_dir(&target).into_iter().flatten().flatten() {
                        let path = entry.path();
                        let _ = match path.is_dir() {
                            true => fs::remove_dir_all(path),
                            false => fs::remove_file(path),
                        };
                    }
                }
            }
        });
        if done.is_ok() {
            other.end()
        }
        done
    }
}
/// Put a record that was read and checked in another repository into this one.
fn carry(from: &Path, to: &Records, id: Id, kinds: &[u8]) -> Result<()> {
    let raw = read_small(&from.join(hex(&id)))?;
    let kind = *raw.get(5).ok_or_else(|| bad("a record is cut short"))?;
    if !kinds.contains(&kind) {
        return Err(bad("a record is of another kind than its place says"));
    }
    to.put(kind, unframe(&raw, kind, Some(id))?)?;
    Ok(())
}
