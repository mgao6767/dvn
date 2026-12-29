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

mod send;

use crate::{
    Error, Limits, Repo, Result,
    buffer::Buffer,
    format::*,
    pack::Store,
    pages::Profile,
    remote::{Accepted, Copied, Have, Info, PushAsk, Source, WAIT, locate, unescaped},
    repo::OpenOptions,
};
use std::{
    collections::BTreeSet,
    fs,
    io::{BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
};

pub(crate) use send::{Sending, Session, answer, give, known};

/// What each side says first. The digit is the version of the protocol.
pub(crate) const MAGIC: &[u8; 6] = b"DVNP1\n";

/// The longest message. A record of metadata has at most 64 MiB.
const MOST: usize = (64 << 20) + 4096;

/// The protocol limit for a chunk request. We batch other requests at this size too.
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
pub(crate) fn read_ids(body: &[u8]) -> Result<&[Id]> {
    let (all, rest) = body.as_chunks::<32>();
    if !rest.is_empty() {
        return Err(confused());
    }
    Ok(all)
}

/// Only a request for chunks has a fixed limit on the number of IDs.
/// The answer may name more bases than the request named chunks.
pub(crate) fn chunk_ids(body: &[u8]) -> Result<&[Id]> {
    let ids = read_ids(body)?;
    if ids.len() > MANY {
        return Err(confused());
    }
    Ok(ids)
}

/// The question for the commits that lead to `tips`, not past `stops`.
pub(crate) fn history(tips: &[Id], stops: &[Id]) -> Vec<u8> {
    // More stops than a message holds only cost commits that come twice.
    let stops = &stops[..stops.len().min(MOST / 64)];
    let mut body = (tips.len() as u32).to_le_bytes().to_vec();
    body.extend_from_slice(tips.as_flattened());
    body.extend_from_slice(stops.as_flattened());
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
    limits: Limits,
    pipe: &'a mut Pipe,
    dir: PathBuf,
    commits: PathBuf,
    manifests: PathBuf,
    forgotten: BTreeSet<Id>,
}

impl<'a> Far<'a> {
    pub(crate) fn new(pipe: &'a mut Pipe, limits: Limits) -> Result<Self> {
        let dir = scratch()?;
        Ok(Self {
            limits,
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
        let (commits, manifests) = (
            Records::new(&self.commits, self.limits),
            Records::new(&self.manifests, self.limits),
        );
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
    /// Tell the sender which bases are already here. Release the list
    /// and its depths before taking the chunks into the store.
    fn ask_chunks(&mut self, store: &Store, part: &[Id]) -> Result<()> {
        self.pipe.send(CHUNKS, part.as_flattened())?;
        let (tag, body) = self.pipe.next()?;
        let bases = match tag {
            BASES => read_ids(&body)?,
            FAILED => return Err(failure(&body)),
            _ => return Err(confused()),
        };
        let depths = store.depths(bases)?;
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
            self.pipe.send(CHUNKS, part.as_flattened())?;
            self.pipe.send(DEPTHS_NAMED, &named)?
        } else {
            // 255 says that a chunk is not here.
            let depths: Vec<u8> = depths.iter().map(|d| d.unwrap_or(255)).collect();
            self.pipe.send(DEPTHS, &depths)?
        }
        Ok(())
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
            self.pipe.send(TREES, part.as_flattened())?;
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
            self.ask_chunks(store, part)?;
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
                    let done = repo.accept_push(&mut Far::new(pipe, limits)?, &ask)?;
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
mod tests;
