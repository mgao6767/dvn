//! Commits between repositories on two machines.
//!
//! One side starts `dvn upload-pack PATH` or `dvn receive-pack PATH` on the other, through
//! `ssh`, for the length of one command, and the two programs
//! talk over its input and output. Nothing new is stored: what travels is the records
//! that both hold in the same bytes under the same IDs, asked for one kind at a time by
//! the side that receives. That side runs the same code as between two folders, and
//! believes nothing that it has not compared with an ID.
//!
//! Over HTTP the same messages travel in requests, one exchange at a time: `http.rs`.
//!
//! docs/protocol.md has every byte.
use crate::{
    Error, Limits, Repo, Result, bad,
    buffer::Buffer,
    format::*,
    model::Commit,
    pack::Store,
    pages::{self, Profile},
    remote::{Accepted, Copied, Have, Info, PushAsk, Source, Ssh, WAIT, locate, unescaped},
    repo::OpenOptions,
};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
};

/// What each side says first. The digit is the version of the protocol.
pub(crate) const MAGIC: &[u8; 6] = b"DVNP1\n";
/// The longest message. A record of metadata has at most 64 MiB.
const MOST: usize = (64 << 20) + 4096;
/// IDs in one request.
pub(crate) const MANY: usize = 1 << 16;

const OPEN: u8 = b'o';
pub(crate) const INFO: u8 = b'i';
pub(crate) const HISTORY: u8 = b'h';
pub(crate) const TREES: u8 = b't';
pub(crate) const FILES: u8 = b'f';
pub(crate) const CHUNKS: u8 = b'k';
pub(crate) const DEPTHS: u8 = b'd';
const PUSH: u8 = b'p';
pub(crate) const RECORD: u8 = b'r';
pub(crate) const FORGOTTEN: u8 = b'g';
pub(crate) const BASES: u8 = b'q';
pub(crate) const CHUNK: u8 = b'c';
pub(crate) const END: u8 = b'.';
pub(crate) const DONE: u8 = b'w';
const BYE: u8 = b'x';
pub(crate) const FAILED: u8 = b'e';
/// Over HTTP alone: the depths of chunks by their IDs, and a push with the commit that
/// the client saw the branch at.
pub(crate) const DEPTHS_NAMED: u8 = b'D';
pub(crate) const PUSH_SEEN: u8 = b'P';

pub(crate) fn lost() -> Error {
    Error::unsupported("the connection to the other repository ended before its answer")
        .named("remote-failed")
}
pub(crate) fn confused() -> Error {
    Error::unsupported("the other side answered what the protocol of dvn does not allow here")
        .named("remote-failed")
}
/// Why reading failed. What reads for a connection over HTTP says so in an error of dvn,
/// which is passed on as it is.
fn broke(e: std::io::Error) -> Error {
    e.downcast::<Error>().unwrap_or_else(|_| lost())
}
/// The two directions of a connection.
pub(crate) struct Pipe {
    r: Box<dyn Read + Send>,
    w: Box<dyn Write + Send>,
    /// Whether what is written goes out as one request and what is read is the answer to
    /// it, as over HTTP, where the two sides cannot talk in the middle of an answer.
    turns: bool,
}
impl Pipe {
    pub(crate) fn new(r: impl Read + Send + 'static, w: impl Write + Send + 'static) -> Self {
        Self {
            r: Box::new(BufReader::with_capacity(1 << 16, r)),
            w: Box::new(BufWriter::with_capacity(1 << 16, w)),
            turns: false,
        }
    }
    /// A connection that is one request and one answer at a time.
    pub(crate) fn turns(r: impl Read + Send + 'static, w: impl Write + Send + 'static) -> Self {
        Self {
            turns: true,
            ..Self::new(r, w)
        }
    }
    pub(crate) fn send(&mut self, tag: u8, body: &[u8]) -> Result<()> {
        if body.len() > MOST {
            return Err(Error::unsupported(
                "a message is longer than the protocol allows",
            ));
        }
        let sent = (|| {
            self.w.write_all(&[tag])?;
            self.w.write_all(&(body.len() as u32).to_le_bytes())?;
            self.w.write_all(body)
        })();
        sent.map_err(broke)
    }
    pub(crate) fn flush(&mut self) -> Result<()> {
        self.w.flush().map_err(broke)
    }
    /// Say what each side says first, without waiting for the same.
    pub(crate) fn say(&mut self) -> Result<()> {
        self.w.write_all(MAGIC).map_err(broke)
    }
    /// The next message. What was written goes out first.
    pub(crate) fn next(&mut self) -> Result<(u8, Vec<u8>)> {
        self.maybe_next()?.ok_or_else(lost)
    }
    /// The next message, or none where the other side ended between two messages: that
    /// is how a request and an answer end over HTTP.
    pub(crate) fn maybe_next(&mut self) -> Result<Option<(u8, Vec<u8>)>> {
        self.flush()?;
        let mut head = [0; 5];
        let mut got = 0;
        while got < head.len() {
            match self.r.read(&mut head[got..]) {
                Ok(0) if got == 0 => return Ok(None),
                Ok(0) => return Err(lost()),
                Ok(n) => got += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(broke(e)),
            }
        }
        let len = u32::from_le_bytes(head[1..].try_into().unwrap()) as usize;
        if len > MOST {
            return Err(confused());
        }
        let mut body = vec![0; len];
        self.r.read_exact(&mut body).map_err(broke)?;
        Ok(Some((head[0], body)))
    }
    pub(crate) fn greet(&mut self) -> Result<()> {
        self.say()?;
        self.flush()?;
        self.hear()
    }
    /// Read what the other side says first.
    pub(crate) fn hear(&mut self) -> Result<()> {
        let mut theirs = [0; 6];
        match self.r.read_exact(&mut theirs) {
            Ok(()) if &theirs == MAGIC => Ok(()),
            Ok(()) => Err(unlike()),
            Err(e) => Err(match e.downcast::<Error>() {
                Ok(e) => e,
                Err(_) => unlike(),
            }),
        }
    }
    pub(crate) fn fail(&mut self, e: &Error) {
        let mut body = (e.code as u32).to_le_bytes().to_vec();
        text(&mut body, e.name);
        text(&mut body, &e.message);
        body.extend((e.next.len() as u32).to_le_bytes());
        for (purpose, command) in &e.next {
            text(&mut body, purpose);
            text(&mut body, command)
        }
        let _ = self.send(FAILED, &body);
        let _ = self.flush();
    }
}
pub(crate) fn unlike() -> Error {
    Error::unsupported(
        "the other side did not answer as dvn does. Is dvn installed there, in this version or a later one?",
    )
    .named("remote-failed")
}
fn text(body: &mut Vec<u8>, text: &str) {
    body.extend((text.len() as u32).to_le_bytes());
    body.extend(text.as_bytes())
}
pub(crate) fn ids(all: &[Id]) -> Vec<u8> {
    all.concat()
}
pub(crate) fn read_ids(body: &[u8]) -> Result<Vec<Id>> {
    let (all, rest) = body.as_chunks::<32>();
    if !rest.is_empty() {
        return Err(confused());
    }
    Ok(all.to_vec())
}
/// The question for the commits that lead to `tips`, not past `stops`.
pub(crate) fn history(tips: &[Id], stops: &[Id]) -> Vec<u8> {
    // More stops than a message holds only cost commits that come twice.
    let stops = &stops[..stops.len().min(MOST / 64)];
    let mut body = (tips.len() as u32).to_le_bytes().to_vec();
    body.extend(ids(tips));
    body.extend(ids(stops));
    body
}
/// The question for the records of files, and with true for their pages as well.
pub(crate) fn files(part: &[(Id, bool)]) -> Vec<u8> {
    let mut body = Vec::with_capacity(part.len() * 33);
    for (id, whole) in part {
        body.extend(id);
        body.push(*whole as u8)
    }
    body
}
/// A name that an error keeps for as long as the program runs.
fn kept(name: String) -> &'static str {
    Box::leak(name.into_boxed_str())
}
/// The error that the other side met, as it said it.
pub(crate) fn failure(body: &[u8]) -> Error {
    let read = || -> Result<Error> {
        let mut r = Reader(body);
        let code = r.u32()? as i32;
        let name = r.string()?;
        let mut e = Error::new(code.clamp(2, 5), kept(name), r.string()?);
        for _ in 0..r.u32()?.min(16) {
            e = e.next(kept(r.string()?), r.string()?)
        }
        Ok(e.told(|message| format!("the other repository says: {message}")))
    };
    read().unwrap_or_else(|_| confused())
}
impl Info {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let profile = match self.profile {
            Profile::Fixed => 1,
            Profile::Gear => 2,
        };
        let mut body = vec![
            profile,
            self.compact as u8,
            self.bare as u8,
            self.follows_git as u8,
        ];
        // What this side can do beyond version 1: nothing yet. A reader passes over
        // what it does not know.
        body.extend(0u32.to_le_bytes());
        match &self.head {
            Some(head) => {
                body.push(1);
                text(&mut body, head)
            }
            None => body.push(0),
        }
        for names in [&self.heads, &self.tags] {
            body.extend((names.len() as u32).to_le_bytes());
            for (name, id) in names {
                text(&mut body, name);
                body.extend(id)
            }
        }
        body
    }
    pub(crate) fn decode(body: &[u8]) -> Result<Self> {
        let mut r = Reader(body);
        let flags = r.take(4)?;
        let profile = match flags[0] {
            1 => Profile::Fixed,
            2 => Profile::Gear,
            _ => return Err(confused()),
        };
        if flags[1..].iter().any(|flag| *flag > 1) {
            return Err(confused());
        }
        for _ in 0..r.u32()? {
            r.string()?;
        }
        let head = match r.take(1)?[0] {
            0 => None,
            _ => Some(r.string()?),
        };
        let mut lists = [Vec::new(), Vec::new()];
        for list in &mut lists {
            for _ in 0..r.u32()? {
                list.push((r.string()?, r.id()?))
            }
        }
        let [heads, tags] = lists;
        Ok(Self {
            profile,
            compact: flags[1] == 1,
            bare: flags[2] == 1,
            follows_git: flags[3] == 1,
            head,
            heads,
            tags,
        })
    }
}
impl PushAsk {
    fn encode(&self) -> Vec<u8> {
        let mut body = Vec::new();
        text(&mut body, &self.branch);
        match self.tip {
            Some(tip) => {
                body.push(1);
                body.extend(tip)
            }
            None => body.push(0),
        }
        body.push(self.force as u8);
        body.extend((self.tags.len() as u32).to_le_bytes());
        for (name, id) in &self.tags {
            text(&mut body, name);
            body.extend(id)
        }
        body
    }
    /// A push over HTTP: this, and the commit that the client saw the branch at.
    pub(crate) fn encode_seen(&self, seen: Option<Id>) -> Vec<u8> {
        let mut body = self.encode();
        match seen {
            Some(seen) => {
                body.push(1);
                body.extend(seen)
            }
            None => body.push(0),
        }
        body
    }
    pub(crate) fn decode_seen(body: &[u8]) -> Result<(Self, Option<Id>)> {
        let mut r = Reader(body);
        let ask = Self::read(&mut r)?;
        let seen = match r.take(1)?[0] {
            0 => None,
            1 => Some(r.id()?),
            _ => return Err(confused()),
        };
        Ok((ask, seen))
    }
    fn decode(body: &[u8]) -> Result<Self> {
        Self::read(&mut Reader(body))
    }
    fn read(r: &mut Reader) -> Result<Self> {
        let branch = r.string()?;
        let tip = match r.take(1)?[0] {
            0 => None,
            _ => Some(r.id()?),
        };
        let force = r.take(1)?[0] == 1;
        let mut tags = Vec::new();
        for _ in 0..r.u32()? {
            tags.push((r.string()?, r.id()?))
        }
        Ok(Self {
            branch,
            tip,
            force,
            tags,
        })
    }
}
impl Accepted {
    pub(crate) fn encode(&self) -> Vec<u8> {
        let copied = &self.copied;
        let mut body = Vec::new();
        for n in [
            copied.commits,
            copied.chunks,
            copied.bytes,
            copied.forgotten,
            copied.kept_out,
        ] {
            body.extend(n.to_le_bytes())
        }
        body.extend((self.tags.len() as u32).to_le_bytes());
        for tag in &self.tags {
            text(&mut body, tag)
        }
        body
    }
    pub(crate) fn decode(body: &[u8]) -> Result<Self> {
        let mut r = Reader(body);
        let copied = Copied::counted([r.u64()?, r.u64()?, r.u64()?, r.u64()?, r.u64()?]);
        let mut tags = Vec::new();
        for _ in 0..r.u32()? {
            tags.push(r.string()?)
        }
        Ok(Self { copied, tags })
    }
}

/// A folder of this machine that only this user reads, for records on their way.
pub(crate) fn scratch() -> Result<PathBuf> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let dir = std::env::temp_dir().join(format!("dvn-far-{}-{nanos}", std::process::id()));
    #[cfg(unix)]
    let builder = {
        let mut builder = fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = fs::DirBuilder::new();
    builder.create(&dir)?;
    for part in ["commits", "manifests"] {
        fs::create_dir(dir.join(part))?
    }
    Ok(dir)
}
/// A repository at the other end of a connection, as the receiving side reads it: what
/// it asks for arrives in a folder of its own, under the IDs that this side computes.
pub(crate) struct Far<'a> {
    pipe: &'a mut Pipe,
    dir: PathBuf,
    commits: PathBuf,
    manifests: PathBuf,
    forgotten: BTreeSet<Id>,
}
impl<'a> Far<'a> {
    pub(crate) fn new(pipe: &'a mut Pipe) -> Result<Self> {
        let dir = scratch()?;
        Ok(Self {
            pipe,
            commits: dir.join("commits"),
            manifests: dir.join("manifests"),
            dir,
            forgotten: BTreeSet::new(),
        })
    }
    /// Take the records of an answer. Each is filed under the ID of what came, so a
    /// record that is not the one asked for is simply not found later.
    fn records(&mut self, kinds: &[u8]) -> Result<()> {
        let (commits, manifests) = (Records::new(&self.commits), Records::new(&self.manifests));
        loop {
            let (tag, body) = self.pipe.next()?;
            match tag {
                RECORD => {
                    let (kind, payload) = body.split_first().ok_or_else(confused)?;
                    if !kinds.contains(kind) {
                        return Err(confused());
                    }
                    match kind {
                        b'C' | b'M' => commits.put(*kind, payload)?,
                        _ => manifests.put(*kind, payload)?,
                    };
                }
                FORGOTTEN => {
                    self.forgotten.extend(read_ids(&body)?);
                }
                END => break,
                FAILED => return Err(failure(&body)),
                _ => return Err(confused()),
            }
        }
        commits.flush()?;
        manifests.flush()
    }
}
impl Drop for Far<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}
impl Source for Far<'_> {
    fn commits(&self) -> &Path {
        &self.commits
    }
    fn manifests(&self) -> &Path {
        &self.manifests
    }
    fn history(&mut self, tips: &[Id], have: &mut Have<'_>) -> Result<()> {
        self.pipe.send(HISTORY, &history(tips, &have.tips))?;
        self.records(b"CM")
    }
    fn trees(&mut self, all: &[Id]) -> Result<()> {
        for part in all.chunks(MANY) {
            self.pipe.send(TREES, &ids(part))?;
            self.records(b"T")?
        }
        Ok(())
    }
    fn files(&mut self, all: &[(Id, bool)]) -> Result<()> {
        for part in all.chunks(MANY) {
            self.pipe.send(FILES, &files(part))?;
            self.records(b"FLN")?
        }
        Ok(())
    }
    fn forgotten(&self, id: &Id) -> bool {
        self.forgotten.contains(id)
    }
    fn chunks(
        &mut self,
        store: &mut Store,
        wanted: &[Id],
        dir: &Path,
        tmp: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        let (mut packs, mut chunks, mut bytes) = (Vec::new(), 0, 0);
        for part in wanted.chunks(MANY) {
            self.pipe.send(CHUNKS, &ids(part))?;
            let bases = match self.pipe.next()? {
                (BASES, body) => read_ids(&body)?,
                (FAILED, body) => return Err(failure(&body)),
                _ => return Err(confused()),
            };
            let depths = store.depths(&bases)?;
            if self.pipe.turns {
                // The answer ended with the bases. The question goes again, and with it
                // the chunks that are here, by their IDs.
                let mut named = Vec::new();
                for (base, depth) in bases.iter().zip(&depths) {
                    if let Some(depth) = depth {
                        named.extend(base);
                        named.push(*depth)
                    }
                }
                self.pipe.send(CHUNKS, &ids(part))?;
                self.pipe.send(DEPTHS_NAMED, &named)?
            } else {
                // 255 says that a chunk is not here.
                let depths: Vec<u8> = depths.iter().map(|d| d.unwrap_or(255)).collect();
                self.pipe.send(DEPTHS, &depths)?
            }
            let pipe = &mut *self.pipe;
            let wanted: BTreeSet<&Id> = part.iter().collect();
            let got = store.accept(dir, tmp, |take| {
                loop {
                    let (tag, body) = pipe.next()?;
                    match tag {
                        CHUNK if body.len() >= 36 => {
                            let key: Id = body[..32].try_into().unwrap();
                            if !wanted.contains(&key) {
                                return Err(confused());
                            }
                            let len = u32::from_le_bytes(body[32..36].try_into().unwrap());
                            take(key, len, Buffer::copy(&body[36..]))?
                        }
                        END => return Ok(()),
                        FAILED => return Err(failure(&body)),
                        _ => return Err(confused()),
                    }
                }
            })?;
            packs.extend(got.0);
            chunks += got.1;
            bytes += got.2
        }
        Ok((packs, chunks, bytes))
    }
}

/// The depths that the other side said, for the chunks that it has.
pub(crate) fn known(bases: Vec<Id>, depths: &[u8]) -> Result<HashMap<Id, u8>> {
    if bases.len() != depths.len() {
        return Err(confused());
    }
    let both = bases.into_iter().zip(depths.iter().copied());
    Ok(both.filter(|(_, depth)| *depth != 255).collect())
}
/// Send the records of chunks, in an order and a form in which the other side can append
/// each as it comes. `known` says how deep the chunks are there that these build on.
pub(crate) fn give(
    store: &Store,
    wanted: &[Id],
    known: &HashMap<Id, u8>,
    mut send: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let mut message = Vec::new();
    store.offer(wanted, known, |key, len, payload| {
        message.clear();
        message.extend(key);
        message.extend(len.to_le_bytes());
        message.extend(payload);
        send(&message)
    })
}
/// Answer one request of the side that receives, from this repository.
pub(crate) fn answer(
    repo: &Repo,
    store: &Store,
    pipe: &mut Pipe,
    tag: u8,
    body: &[u8],
) -> Result<()> {
    let record = |pipe: &mut Pipe, dir: &str, id: Id, kinds: &[u8]| -> Result<()> {
        let raw = read_small(&repo.db.join(dir).join(hex(&id)))?;
        let kind = *raw.get(5).ok_or_else(|| bad("a record is cut short"))?;
        if !kinds.contains(&kind) {
            return Err(bad("a record is of another kind than its place says"));
        }
        let mut body = vec![kind];
        body.extend(unframe(&raw, kind, Some(id))?);
        pipe.send(RECORD, &body)
    };
    match tag {
        HISTORY => {
            let mut r = Reader(body);
            let count = r.u32()? as usize;
            let all = read_ids(r.0)?;
            if count > all.len() {
                return Err(confused());
            }
            let (tips, stops) = all.split_at(count);
            let mut seen: BTreeSet<Id> = stops.iter().copied().collect();
            let mut open = tips.to_vec();
            let dir = repo.db.join("commits");
            while let Some(id) = open.pop() {
                if !seen.insert(id) {
                    continue;
                }
                record(pipe, "commits", id, b"CM")?;
                open.extend(Commit::load(&dir, id)?.parents())
            }
        }
        TREES => {
            for id in read_ids(body)? {
                record(pipe, "manifests", id, b"T")?
            }
        }
        FILES => {
            let (entries, rest) = body.as_chunks::<33>();
            if !rest.is_empty() {
                return Err(confused());
            }
            let dir = repo.db.join("manifests");
            for entry in entries {
                let id: Id = entry[..32].try_into().unwrap();
                record(pipe, "manifests", id, b"F")?;
                if entry[32] == 0 {
                    continue;
                }
                if repo.forgotten.contains(&id) {
                    pipe.send(FORGOTTEN, &id)?;
                    continue;
                }
                let mut lists = Vec::new();
                pages::visit(
                    &dir,
                    repo.profile,
                    id,
                    None,
                    |page| lists.push(page),
                    |_, _| Ok(()),
                )?;
                for page in lists {
                    record(pipe, "manifests", page, b"LN")?
                }
            }
        }
        CHUNKS => {
            let wanted = read_ids(body)?;
            let bases = store.bases_outside(&wanted)?;
            pipe.send(BASES, &ids(&bases))?;
            let known = match pipe.next()? {
                (DEPTHS, body) => known(bases, &body)?,
                _ => return Err(confused()),
            };
            give(store, &wanted, &known, |chunk| pipe.send(CHUNK, chunk))?
        }
        _ => return Err(confused()),
    }
    pipe.send(END, &[])
}

/// The receiver asks for records by ID. A push of a Git branch can
/// give only what is reachable from its data commit, including merges.
pub(crate) struct Sending {
    tip: Id,
    trees: BTreeSet<Id>,
    files: BTreeSet<Id>,
    chunks: Option<crate::pack::Marks>,
}
impl Sending {
    pub(crate) fn locked(repo: &Repo, ask: &PushAsk) -> Result<Option<Self>> {
        if repo.locked()?.is_none() {
            return Ok(None);
        }
        let tip = ask.tip.ok_or_else(confused)?;
        if Some(tip) != repo.history_tip()? {
            return Err(confused());
        }
        let mut trees = BTreeSet::new();
        let mut files = BTreeSet::new();
        for id in repo.before(&[tip])? {
            if trees.insert(repo.commit_obj(id)?.tree) {
                files.extend(repo.tree(Some(id))?.into_values());
            }
        }
        Ok(Some(Self {
            tip,
            trees,
            files,
            chunks: None,
        }))
    }
    pub(crate) fn check(&mut self, repo: &Repo, store: &Store, tag: u8, body: &[u8]) -> Result<()> {
        match tag {
            HISTORY => {
                let mut r = Reader(body);
                let count = r.u32()? as usize;
                // The remaining IDs say where to stop. They send nothing.
                if count != 1 || r.id()? != self.tip {
                    return Err(confused());
                }
            }
            TREES => {
                if read_ids(body)?.iter().any(|id| !self.trees.contains(id)) {
                    return Err(confused());
                }
            }
            FILES => {
                let (entries, rest) = body.as_chunks::<33>();
                if !rest.is_empty()
                    || entries
                        .iter()
                        .any(|entry| !self.files.contains(&entry[..32]))
                {
                    return Err(confused());
                }
            }
            CHUNKS => {
                // One bit per chunk. Only walk the manifests if the
                // receiver needs bytes, and once for all its requests.
                if self.chunks.is_none() {
                    let mut marks = store.verification_map();
                    let dir = repo.db.join("manifests");
                    for &file in self.files.difference(&repo.forgotten) {
                        pages::visit(
                            &dir,
                            repo.profile,
                            file,
                            None,
                            |_| {},
                            |id, len| {
                                store.first_use(id, len, &mut marks)?;
                                Ok(())
                            },
                        )?;
                    }
                    self.chunks = Some(marks);
                }
                let marks = self.chunks.as_ref().unwrap();
                for id in read_ids(body)? {
                    if !store.is_marked(&id, marks)? {
                        return Err(confused());
                    }
                }
            }
            _ => return Err(confused()),
        }
        Ok(())
    }
}

/// A connection to the dvn on another machine, from the side that began it.
pub(crate) struct Session {
    child: Option<Child>,
    pub(crate) pipe: Pipe,
    pub(crate) info: Info,
    /// The web server that starts the other dvn, where that is how it is reached.
    web: Option<Arc<crate::web::Client>>,
}
/// A path as one word that every shell passes on as it is.
fn word(path: &str) -> String {
    let mut out = String::new();
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'/' | b'~' | b'-' => {
                out.push(byte as char)
            }
            byte => out += &format!("%{byte:02X}"),
        }
    }
    out
}
impl Session {
    /// A dvn that a web server starts for each request. `pipe` asks it what a fetch asks.
    pub(crate) fn over(web: Arc<crate::web::Client>, pipe: Pipe, info: Info) -> Self {
        Self {
            child: None,
            pipe,
            info,
            web: Some(web),
        }
    }
    /// Have `ssh` start the dvn there for the repository, to read it or to push to it.
    pub(crate) fn open(to: &Ssh, writable: bool) -> Result<Self> {
        let path = word(&to.path);
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.trim().is_empty());
        // A test build can talk to a program of this machine, without ssh.
        let direct = cfg!(feature = "fault-injection") && var("DVN_TEST_SSH").is_some();
        // The command says what the connection is for, with the two names of Git, where
        // whoever runs the other machine can see it and decide, before a byte is exchanged.
        let part = match writable {
            true => "receive-pack",
            false => "upload-pack",
        };
        let mut command = match direct {
            true => {
                let mut command = Command::new(std::env::current_exe()?);
                command.args([part, &path]);
                command
            }
            false => {
                let program = var("DVN_REMOTE_DVN").unwrap_or_else(|| "dvn".into());
                if word(&program) != program {
                    return Err(Error::invalid(
                        "DVN_REMOTE_DVN names the dvn program of the other machine, with only letters, digits and . _ / ~ -",
                    ));
                }
                // As Git has GIT_SSH_COMMAND for a command with its options, and GIT_SSH
                // for a program alone.
                let words = match var("DVN_SSH_COMMAND") {
                    Some(line) => shlex::split(&line).filter(|words| !words.is_empty()),
                    None => Some(vec![var("DVN_SSH").unwrap_or_else(|| "ssh".into())]),
                };
                let words = words.ok_or_else(|| {
                    Error::invalid("DVN_SSH_COMMAND is no command: a quote in it is not closed")
                })?;
                let mut command = Command::new(&words[0]);
                command.args(&words[1..]);
                if let Some(port) = to.port {
                    command.args(["-p", &port.to_string()]);
                }
                command.args([&to.host, &program, part, &path]);
                command
            }
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = command.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::unsupported(
                "the program ssh was not found. It reaches the other machine, and DVN_SSH names another program for that",
            )
            .named("ssh-not-found"),
            _ => e.into(),
        })?;
        let (input, output) = (child.stdin.take(), child.stdout.take());
        let mut session = Self {
            child: Some(child),
            pipe: Pipe::new(output.ok_or_else(lost)?, input.ok_or_else(lost)?),
            info: Info::default(),
            web: None,
        };
        if let Err(e) = session.pipe.greet() {
            return Err(session.unanswered(&to.host, e));
        }
        session.pipe.send(OPEN, &[writable as u8])?;
        session.info = match session.pipe.next()? {
            (INFO, body) => Info::decode(&body)?,
            (FAILED, body) => return Err(failure(&body)),
            _ => return Err(confused()),
        };
        Ok(session)
    }
    /// Why nothing greeted: ssh and the shell of the other machine say it with the code
    /// that they end with.
    fn unanswered(&mut self, host: &str, e: Error) -> Error {
        let Some(mut child) = self.child.take() else {
            return e;
        };
        // Its input closes, and a shell that waited for commands ends.
        self.pipe = Pipe::new(std::io::empty(), std::io::sink());
        let mut code = None;
        for _ in 0..100 {
            match child.try_wait() {
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(20)),
                Ok(Some(status)) => {
                    code = status.code();
                    break;
                }
                Err(_) => break,
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        let text = match code {
            Some(255) => format!("ssh did not get through to {host}. What it said is above"),
            Some(127) => format!(
                "{host} has no program dvn where ssh looks for it. Install dvn there, or name the program with DVN_REMOTE_DVN"
            ),
            _ => return e,
        };
        Error::unsupported(text).named("remote-failed")
    }
    /// Ask the other side to take a branch, and give it what it asks for until it has
    /// moved the branch or refused.
    pub(crate) fn push(&mut self, repo: &Repo, ask: &PushAsk) -> Result<Accepted> {
        if let Some(web) = &self.web {
            return crate::http::push(web, &self.info, repo, ask);
        }
        let mut sending = Sending::locked(repo, ask)?;
        self.pipe.send(PUSH, &ask.encode())?;
        let store = repo.store()?;
        loop {
            let (tag, body) = self.pipe.next()?;
            match tag {
                DONE => return Accepted::decode(&body),
                FAILED => return Err(failure(&body)),
                tag => {
                    if let Some(sending) = &mut sending {
                        sending.check(repo, &store, tag, &body)?;
                    }
                    if let Err(e) = answer(repo, &store, &mut self.pipe, tag, &body) {
                        self.pipe.fail(&e);
                        return Err(e);
                    }
                }
            }
        }
    }
    /// Say that nothing more comes, and let the other program end.
    pub(crate) fn end(mut self) {
        // Over HTTP every request has ended already.
        if self.web.is_some() {
            return;
        }
        let _ = self.pipe.send(BYE, &[]);
        let _ = self.pipe.flush();
        if let Some(mut child) = self.child.take() {
            // Its input closes with the pipe, and it ends by itself.
            self.pipe = Pipe::new(std::io::empty(), std::io::sink());
            let _ = child.wait();
        }
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// The folder that the path of an address names on this machine. `~/` is the home of the
/// user, and a path that does not start at the root is taken from where the program runs,
/// which under ssh is the home as well.
fn there(path: &str) -> Result<String> {
    let path = unescaped(path)?;
    let home = || {
        let var = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"));
        var.map_err(|_| Error::invalid("this machine does not say where the home of the user is"))
    };
    if path == "~" {
        return home();
    }
    if let Some(rest) = path.strip_prefix("~/") {
        return Ok(format!("{}/{rest}", home()?));
    }
    // /C:/data on Windows.
    let drive = path.as_bytes().get(2) == Some(&b':') && path.starts_with('/');
    Ok(match cfg!(windows) && drive {
        true => path[1..].to_string(),
        false => path,
    })
}
/// Be the other side of one connection: what `dvn upload-pack PATH` runs, and with
/// `may_write` what `dvn receive-pack PATH` runs. It reads requests from
/// `input` and answers on `output` until the side that began says that it is done.
///
/// Without `may_write` the repository is only read, whatever the other side asks for.
pub fn answer_other(
    path: &str,
    may_write: bool,
    input: impl Read + Send + 'static,
    output: impl Write + Send + 'static,
    limits: Limits,
) -> Result<()> {
    let mut pipe = Pipe::new(input, output);
    pipe.greet()?;
    let writable = match pipe.next()? {
        // What follows the first byte is for later versions.
        (OPEN, body) if body.first().is_some_and(|how| *how <= 1) => body[0] == 1,
        _ => return Err(confused()),
    };
    if writable && !may_write {
        pipe.fail(
            &Error::unsupported("this login may fetch from the repository and not push to it")
                .named("read-only"),
        );
        return Ok(());
    }
    let open = || -> Result<Repo> {
        let (root, db, alone) = locate(&there(path)?)?;
        let options = OpenOptions {
            writable,
            limits,
            wait: Some(WAIT),
            ..OpenOptions::default()
        };
        Repo::open_at(root, db, false, alone, &options)
    };
    let work = |pipe: &mut Pipe| -> Result<()> {
        let mut repo = open()?;
        pipe.send(INFO, &repo.info().encode())?;
        if writable {
            return match pipe.next()? {
                (PUSH, body) => {
                    let ask = PushAsk::decode(&body)?;
                    let done = repo.accept_push(&mut Far::new(pipe)?, &ask)?;
                    pipe.send(DONE, &done.encode())?;
                    pipe.flush()
                }
                (BYE, _) => Ok(()),
                _ => Err(confused()),
            };
        }
        let store = repo.store()?;
        loop {
            match pipe.next() {
                Ok((BYE, _)) => return Ok(()),
                Ok((tag, body)) => answer(&repo, &store, pipe, tag, &body)?,
                // Whoever fetched has what it wanted, or is gone.
                Err(_) => return Ok(()),
            }
        }
    };
    // The one who asked is told what went wrong, in the words that it prints. Nothing is
    // printed here, where nobody reads.
    if let Err(e) = work(&mut pipe) {
        pipe.fail(&e)
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::{Where, place};
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct Sent(Arc<Mutex<Vec<u8>>>);
    impl Write for Sent {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    fn message(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        out.extend((body.len() as u32).to_le_bytes());
        out.extend(body);
        out
    }
    fn put(out: &mut Vec<u8>, word: &str) {
        out.extend((word.len() as u32).to_le_bytes());
        out.extend(word.as_bytes())
    }
    #[test]
    fn a_push_of_a_lock_refuses_requests_outside_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        Repo::init(root).unwrap();
        let mut repo = Repo::open(root, true).unwrap();
        fs::write(root.join("a"), "draft").unwrap();
        repo.track(&["a".into()], true).unwrap();
        repo.commit("draft").unwrap();
        let draft = repo.state.tip.unwrap();
        let tree = repo.commit_obj(draft).unwrap().tree;
        let file = repo.tree(Some(draft)).unwrap()["a"];
        let chunk = repo.manifest(file).unwrap().chunks[0].0;
        // The draft is from an unrelated branch.
        repo.state.set_head(Some("main".into()), None);
        repo.start_lock().unwrap();
        repo.git_branch(Some("main".into()));
        fs::write(root.join("a"), "revised").unwrap();
        repo.commit("ready").unwrap();
        Repo::init_bare(&root.join("data.dvn"), repo.profile, repo.compact).unwrap();
        repo.remote_add("origin", "data.dvn", root).unwrap();
        let sent = repo.push(None, None, Default::default()).unwrap();
        let ask = PushAsk {
            branch: sent.branch,
            tip: Some(parse(&sent.new.unwrap()).unwrap()),
            force: false,
            tags: vec![],
        };
        for (tag, body) in [
            (HISTORY, history(&[draft], &[])),
            (TREES, ids(&[tree])),
            (FILES, files(&[(file, true)])),
            (CHUNKS, ids(&[chunk])),
        ] {
            let out = Sent::default();
            let mut peer = Session {
                child: None,
                pipe: Pipe::new(std::io::Cursor::new(message(tag, &body)), out.clone()),
                info: Info::default(),
                web: None,
            };
            assert!(peer.push(&repo, &ask).is_err());
            peer.pipe.flush().unwrap();
            // Only the push itself, then either a refusal or the end.
            let bytes = out.0.lock().unwrap();
            assert!(
                matches!(
                    bytes.get(message(PUSH, &ask.encode()).len()),
                    None | Some(&FAILED)
                ),
                "request {}",
                tag as char
            );
        }
    }

    /// Every message of version 1, byte for byte. docs/protocol.md describes these, and
    /// a program of any later version still reads and writes them.
    #[test]
    fn the_messages_are_pinned() {
        let (a, b, c) = ([0x11; 32], [0x22; 32], [0x33; 32]);
        let info = Info {
            profile: Profile::Gear,
            compact: true,
            bare: true,
            follows_git: false,
            head: Some("main".into()),
            heads: vec![("main".into(), a), ("side".into(), b)],
            tags: vec![("v1".into(), a)],
        };
        let mut told = vec![2, 1, 1, 0];
        told.extend(0u32.to_le_bytes());
        told.push(1);
        put(&mut told, "main");
        told.extend(2u32.to_le_bytes());
        for (name, id) in [("main", a), ("side", b)] {
            put(&mut told, name);
            told.extend(id)
        }
        told.extend(1u32.to_le_bytes());
        put(&mut told, "v1");
        told.extend(a);
        assert_eq!(info.encode(), told);
        assert_eq!(Info::decode(&told).unwrap().encode(), told);
        // What a later version adds at the end is passed over.
        let mut longer = told.clone();
        longer.extend([7; 9]);
        assert_eq!(Info::decode(&longer).unwrap().encode(), told);

        let ask = PushAsk {
            branch: "main".into(),
            tip: Some(c),
            force: false,
            tags: vec![("v1".into(), c)],
        };
        let mut asked = Vec::new();
        put(&mut asked, "main");
        asked.push(1);
        asked.extend(c);
        asked.push(0);
        asked.extend(1u32.to_le_bytes());
        put(&mut asked, "v1");
        asked.extend(c);
        assert_eq!(ask.encode(), asked);
        assert_eq!(PushAsk::decode(&asked).unwrap().encode(), asked);

        let done = Accepted {
            copied: Copied::counted([1, 2, 3, 4, 5]),
            tags: vec!["v1".into()],
        };
        let mut accepted = Vec::new();
        for n in 1u64..=5 {
            accepted.extend(n.to_le_bytes())
        }
        accepted.extend(1u32.to_le_bytes());
        put(&mut accepted, "v1");
        assert_eq!(done.encode(), accepted);
        assert_eq!(Accepted::decode(&accepted).unwrap().encode(), accepted);

        let refused = Error::conflict("the branch main has commits here")
            .named("not-fast-forward")
            .next("bring them", "dvn pull");
        let mut failed = 3u32.to_le_bytes().to_vec();
        put(&mut failed, "not-fast-forward");
        put(&mut failed, "the branch main has commits here");
        failed.extend(1u32.to_le_bytes());
        put(&mut failed, "bring them");
        put(&mut failed, "dvn pull");
        let heard = failure(&failed);
        assert_eq!((heard.code, heard.name), (3, "not-fast-forward"));
        assert_eq!(
            heard.message,
            "the other repository says: the branch main has commits here"
        );
        assert_eq!(heard.next, vec![("bring them", "dvn pull".to_string())]);

        // One of each, as one side writes them.
        let sent = Sent::default();
        let mut pipe = Pipe::new(&MAGIC[..], sent.clone());
        pipe.greet().unwrap();
        let mut history = 1u32.to_le_bytes().to_vec();
        history.extend([a, b].concat());
        let mut file = c.to_vec();
        file.push(1);
        let mut record = vec![b'T'];
        record.extend(b"a tree");
        let mut chunk = c.to_vec();
        chunk.extend(5u32.to_le_bytes());
        chunk.extend(b"bytes");
        let all: [(u8, &[u8]); 16] = [
            (b'o', &[1]),
            (b'i', &told),
            (b'h', &history),
            (b't', &a),
            (b'f', &file),
            (b'r', &record),
            (b'g', &c),
            (b'k', &c),
            (b'q', &b),
            (b'd', &[255]),
            (b'c', &chunk),
            (b'.', &[]),
            (b'p', &asked),
            (b'w', &accepted),
            (b'x', &[]),
            (b'e', &failed),
        ];
        let mut written = MAGIC.to_vec();
        for (tag, body) in &all[..15] {
            pipe.send(*tag, body).unwrap();
            written.extend(message(*tag, body))
        }
        pipe.fail(&refused);
        written.extend(message(all[15].0, all[15].1));
        assert_eq!(*sent.0.lock().unwrap(), written);
        let hex: String = written.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            include_str!("../tests/fixtures/protocol-v1.hex").trim()
        );
    }
    /// The two messages that only HTTP has, byte for byte, and how a request ends.
    #[test]
    fn the_messages_over_http_are_pinned() {
        let (a, b, c) = ([0x11; 32], [0x22; 32], [0x33; 32]);
        let ask = PushAsk {
            branch: "main".into(),
            tip: Some(c),
            force: true,
            tags: Vec::new(),
        };
        let mut pushed = Vec::new();
        put(&mut pushed, "main");
        pushed.push(1);
        pushed.extend(c);
        pushed.push(1);
        pushed.extend(0u32.to_le_bytes());
        let mut seen = pushed.clone();
        seen.push(1);
        seen.extend(a);
        let mut unseen = pushed.clone();
        unseen.push(0);
        assert_eq!(ask.encode_seen(Some(a)), seen);
        assert_eq!(ask.encode_seen(None), unseen);
        for (body, saw) in [(&seen, Some(a)), (&unseen, None)] {
            let (read, was) = PushAsk::decode_seen(body).unwrap();
            assert_eq!((read.encode_seen(was), was), (body.clone(), saw));
        }
        assert!(PushAsk::decode_seen(&pushed).is_err());
        let mut depths = a.to_vec();
        depths.push(0);
        depths.extend(b);
        depths.push(3);
        // A request as a client writes it, which the reader takes apart again.
        let sent = Sent::default();
        let mut pipe = Pipe::turns(std::io::empty(), sent.clone());
        let mut written = MAGIC.to_vec();
        pipe.say().unwrap();
        for (tag, body) in [(b'P', &seen), (b'k', &c.to_vec()), (b'D', &depths)] {
            pipe.send(tag, body).unwrap();
            written.extend(message(tag, body))
        }
        pipe.flush().unwrap();
        assert_eq!(*sent.0.lock().unwrap(), written);
        let hex: String = written.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            include_str!("../tests/fixtures/protocol-v1-http.hex").trim()
        );
        let mut pipe = Pipe::new(std::io::Cursor::new(written), std::io::sink());
        pipe.hear().unwrap();
        let mut kinds = Vec::new();
        while let Some((tag, _)) = pipe.maybe_next().unwrap() {
            kinds.push(tag)
        }
        assert_eq!(kinds, b"PkD");
        // A request that ends inside a message is none.
        let mut pipe = Pipe::new(&b"k\x20\0\0"[..], std::io::sink());
        assert_eq!(pipe.maybe_next().unwrap_err().name, "remote-failed");
        assert_eq!(
            known(vec![a, b], &[255, 2]).unwrap(),
            HashMap::from([(b, 2)])
        );
        assert!(known(vec![a], &[]).is_err());
    }
    /// Whatever the other side sends, it is an error and nothing else.
    #[test]
    fn what_is_no_message_is_refused() {
        let greet = |theirs: &'static [u8]| Pipe::new(theirs, std::io::sink()).greet();
        assert!(greet(b"DVNP1\n").is_ok());
        for theirs in [&b""[..], b"DVNP2\n", b"Welcome to this machine\n"] {
            assert_eq!(greet(theirs).unwrap_err().name, "remote-failed")
        }
        // A length beyond what a message may have is not waited for.
        let mut long = vec![b'r'];
        long.extend(u32::MAX.to_le_bytes());
        let mut pipe = Pipe::new(std::io::Cursor::new(long), std::io::sink());
        assert_eq!(pipe.next().unwrap_err().name, "remote-failed");
        let mut pipe = Pipe::new(&b"r\x09\0\0\0cut"[..], std::io::sink());
        assert_eq!(pipe.next().unwrap_err().name, "remote-failed");
        assert!(read_ids(&[0; 33]).is_err());
        assert!(Info::decode(&[9, 0, 0, 0]).is_err());
        assert_eq!(failure(b"??").name, "remote-failed");
        // An exit code is one of those that an error of dvn has.
        let mut odd = 0u32.to_le_bytes().to_vec();
        put(&mut odd, "x");
        put(&mut odd, "y");
        odd.extend(0u32.to_le_bytes());
        assert_eq!(failure(&odd).code, 2);
    }
    #[test]
    fn an_address_names_a_folder_or_another_machine() {
        let ssh = |address: &str| match place(address) {
            Ok(Where::Ssh(ssh)) => Some((ssh.host, ssh.port, ssh.path)),
            _ => None,
        };
        let is = |host: &str, port, path: &str| Some((host.to_string(), port, path.to_string()));
        assert_eq!(
            ssh("ssh://host/srv/data.dvn"),
            is("host", None, "/srv/data.dvn")
        );
        assert_eq!(
            ssh("ssh://ann@host.example.org:2222/srv/my%20data"),
            is("ann@host.example.org", Some(2222), "/srv/my data")
        );
        assert_eq!(ssh("ssh://host/~/data"), is("host", None, "~/data"));
        assert_eq!(ssh("host:data/loans"), is("host", None, "data/loans"));
        assert_eq!(ssh("ann@host:/srv/data"), is("ann@host", None, "/srv/data"));
        assert_eq!(ssh("ann@host:~/my data"), is("ann@host", None, "~/my data"));
        // A folder, also with a drive or with a colon further on.
        for folder in [
            "data", "../data", "C:\\data", "C:/data", "./a:b", "/srv/a:b",
        ] {
            assert!(matches!(place(folder), Ok(Where::Folder(_))), "{folder}")
        }
        assert!(matches!(place("file:///srv/data"), Ok(Where::Folder(_))));
        // Nothing that ssh would take for an option, and no other way to another machine.
        for wrong in [
            "ssh://-oProxyCommand=x/srv",
            "-oProxyCommand=x:srv",
            "ssh://host",
            "ssh://host/",
            "ssh://host:port/srv",
            "ssh://ho st/srv",
            "host:",
            "ftp://example.org/data.dvn",
            "https://ann@example.org/data.dvn",
            "https:///data.dvn",
            "https://example.org/data.dvn?x=1",
        ] {
            assert!(place(wrong).is_err(), "{wrong}")
        }
        // What a web server gives out.
        for web in ["https://example.org/data.dvn", "http://127.0.0.1:8080/a/b/"] {
            assert!(matches!(place(web), Ok(Where::Web(_))), "{web}")
        }
        assert_eq!(word("/srv/my data/50%.dvn"), "/srv/my%20data/50%25.dvn");
        assert_eq!(unescaped(&word("C:\\a b\\é")).unwrap(), "C:\\a b\\é");
    }
}
