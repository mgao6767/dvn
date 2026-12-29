use crate::{
    Error, Limits, Repo, Result,
    buffer::Buffer,
    format::*,
    pack::Store,
    remote::{Accepted, Copied, Have, PushAsk, Source, WAIT, locate},
    repo::OpenOptions,
    wire::{
        self, BASES, CHUNK, CHUNKS, DEPTHS, DEPTHS_NAMED, DONE, END, FILES, FORGOTTEN, HISTORY,
        MANY, PUSH_SEEN, Pipe, RECORD, TREES, confused, ids, read_ids,
    },
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

/// What a push request brought along: the records, and the questions that they answer.
/// Where the repository asks for more, the question is noted and the request ends.
struct Fed {
    dir: PathBuf,
    commits: PathBuf,
    manifests: PathBuf,
    forgotten: BTreeSet<Id>,
    answered: HashSet<Id>,
    asks: Vec<(u8, Vec<u8>)>,
}

impl Fed {
    /// Read the questions of a request and file the records that answer them. Each is
    /// filed under the ID of what came.
    fn read(pipe: &mut Pipe, limits: Limits) -> Result<Self> {
        let dir = wire::scratch()?;
        let mut fed = Self {
            commits: dir.join("commits"),
            manifests: dir.join("manifests"),
            dir,
            forgotten: BTreeSet::new(),
            answered: HashSet::new(),
            asks: Vec::new(),
        };
        let (commits, manifests) = (
            Records::new(&fed.commits, limits),
            Records::new(&fed.manifests, limits),
        );
        while let Some((tag, body)) = pipe.maybe_next()? {
            let kinds: &[u8] = match tag {
                HISTORY => b"CM",
                TREES => b"T",
                FILES => b"FLN",
                _ => return Err(confused()),
            };
            fed.answered.insert(id(tag, &body));
            loop {
                let (tag, body) = pipe.next()?;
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
                    FORGOTTEN if kinds == b"FLN" => fed.forgotten.extend(read_ids(&body)?),
                    END => break,
                    _ => return Err(confused()),
                }
            }
        }
        commits.flush()?;
        manifests.flush()?;
        Ok(fed)
    }
    /// Note a question, unless the request answered it.
    fn ask(&mut self, tag: u8, body: Vec<u8>) {
        if !self.answered.contains(&id(tag, &body)) {
            self.asks.push((tag, body))
        }
    }
    /// Go on if nothing was asked. The error is for this program alone: the questions
    /// are the answer to the request.
    fn told(&self) -> Result<()> {
        match self.asks.is_empty() {
            true => Ok(()),
            false => Err(Error::unsupported("the push has not brought all yet")),
        }
    }
}

impl Drop for Fed {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Source for Fed {
    fn commits(&self) -> &Path {
        &self.commits
    }
    fn manifests(&self) -> &Path {
        &self.manifests
    }
    fn history(&mut self, tips: &[Id], have: &mut Have<'_>) -> Result<()> {
        self.ask(HISTORY, wire::history(tips, &have.tips));
        self.told()
    }
    fn trees(&mut self, all: &[Id]) -> Result<()> {
        for part in all.chunks(MANY) {
            self.ask(TREES, ids(part))
        }
        self.told()
    }
    fn files(&mut self, all: &[(Id, bool)]) -> Result<()> {
        for part in all.chunks(MANY) {
            self.ask(FILES, wire::files(part))
        }
        self.told()
    }
    fn forgotten(&self, id: &Id) -> bool {
        self.forgotten.contains(id)
    }
    /// The chunks come in requests of their own, and are in the store before the push is
    /// sent again.
    fn chunks(
        &mut self,
        _: &mut Store,
        wanted: &[Id],
        _: &Path,
        _: &Path,
    ) -> Result<(Vec<Id>, u64, u64)> {
        for part in wanted.chunks(MANY) {
            self.asks.push((CHUNKS, ids(part)))
        }
        self.told().map(|()| (Vec::new(), 0, 0))
    }
}

/// The folder of a repository below the root, from the path of a request. Each part is
/// a name, and none leads out of the root or to what is hidden in it.
pub(super) fn below(root: &str, repository: &str) -> Option<(PathBuf, PathBuf, bool)> {
    let mut path = PathBuf::from(root);
    for part in repository.strip_prefix('/')?.split('/') {
        if part.is_empty() || part.starts_with('.') || part.contains(['\\', ':', '\0']) {
            return None;
        }
        path.push(part)
    }
    locate(path.to_str()?).ok()
}
pub(super) fn open(
    place: &(PathBuf, PathBuf, bool),
    writable: bool,
    limits: Limits,
) -> Result<Repo> {
    let options = OpenOptions {
        writable,
        limits,
        wait: Some(WAIT),
        ..OpenOptions::default()
    };
    Repo::open_at(place.0.clone(), place.1.clone(), false, place.2, &options)
}

/// Answer the questions of a fetch. Only reads.
pub(super) fn upload(repo: &Repo, pipe: &mut Pipe) -> Result<()> {
    let store = repo.store()?;
    while let Some((tag, body)) = pipe.maybe_next()? {
        match tag {
            CHUNKS => {
                let wanted = read_ids(&body)?;
                if wanted.len() > MANY {
                    return Err(confused());
                }
                match pipe.maybe_next()? {
                    // The first of two requests: what the records build on.
                    None => {
                        let bases = store.bases_outside(&wanted)?;
                        return pipe.send(BASES, &ids(&bases));
                    }
                    Some((DEPTHS_NAMED, said)) => {
                        let (entries, rest) = said.as_chunks::<33>();
                        if !rest.is_empty() {
                            return Err(confused());
                        }
                        let known = entries.iter().map(|entry| {
                            let id: Id = entry[..32].try_into().unwrap();
                            (id, entry[32])
                        });
                        let known: HashMap<Id, u8> = known.collect();
                        wire::give(&store, &wanted, &known, |chunk| pipe.send(CHUNK, chunk))?;
                        pipe.send(END, &[])?
                    }
                    Some(_) => return Err(confused()),
                }
            }
            HISTORY | TREES | FILES => wire::answer(repo, &store, pipe, tag, &body)?,
            _ => return Err(confused()),
        }
    }
    Ok(())
}

/// Take one request of a push: the depths of chunks, chunks, or the push itself.
pub(super) fn receive(
    place: &(PathBuf, PathBuf, bool),
    pipe: &mut Pipe,
    limits: Limits,
) -> Result<()> {
    let (tag, body) = pipe.maybe_next()?.ok_or_else(confused)?;
    match tag {
        BASES => {
            let repo = open(place, false, limits)?;
            let depths = repo.store()?.depths(&read_ids(&body)?)?;
            let depths: Vec<u8> = depths.iter().map(|d| d.unwrap_or(255)).collect();
            pipe.send(DEPTHS, &depths)
        }
        CHUNK | END => {
            let mut repo = open(place, true, limits)?;
            repo.mutation()?;
            let (packs, tmp) = (repo.db.join("packs"), repo.db.join("tmp"));
            let mut store = repo.store()?;
            let mut first = Some((tag, body));
            let got = store.accept(&packs, &tmp, |take| {
                loop {
                    let (tag, body) = match first.take() {
                        Some(first) => first,
                        None => pipe.next()?,
                    };
                    match tag {
                        CHUNK if body.len() >= 36 => {
                            let key: Id = body[..32].try_into().unwrap();
                            let len = u32::from_le_bytes(body[32..36].try_into().unwrap());
                            take(key, len, Buffer::copy(&body[36..]))?
                        }
                        END => return Ok(()),
                        _ => return Err(confused()),
                    }
                }
            })?;
            drop(store);
            stop("http-chunks");
            // The state names the new packs, and no branch moves: the next request finds
            // the chunks, and until a commit names them they are what `gc` removes.
            repo.set(|state| state.packs.extend(&got.0))?;
            stop("http-chunks-named");
            let done = Accepted {
                copied: Copied::counted([0, got.1, got.2, 0, 0]),
                tags: Vec::new(),
            };
            pipe.send(DONE, &done.encode())
        }
        PUSH_SEEN => {
            let (ask, seen) = PushAsk::decode_seen(&body)?;
            let mut fed = Fed::read(pipe, limits)?;
            let mut repo = open(place, true, limits)?;
            // Force and removal destroy only what the one who asks has seen. A branch
            // that is where the push wants it was moved by this push, sent twice.
            let now = repo.state.branch(&ask.branch);
            if (ask.force || ask.tip.is_none()) && now != seen && now != ask.tip {
                return Err(Error::conflict(format!(
                    "the branch {} was moved here by somebody else while this push was on its way, and nothing was changed",
                    ask.branch
                ))
                .named("remote-changed")
                .next("see what is there now", "dvn fetch"));
            }
            if ask.tip.is_none() && now.is_none() && seen.is_some() {
                return pipe.send(DONE, &Accepted::default().encode());
            }
            match repo.accept_push(&mut fed, &ask) {
                Ok(done) => pipe.send(DONE, &done.encode()),
                Err(_) if !fed.asks.is_empty() => {
                    for (tag, body) in &fed.asks {
                        pipe.send(*tag, body)?
                    }
                    Ok(())
                }
                Err(e) => Err(e),
            }
        }
        _ => Err(confused()),
    }
}
