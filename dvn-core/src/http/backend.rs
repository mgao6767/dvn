use crate::{
    Error, Limits, Repo, Result,
    buffer::Buffer,
    format::*,
    pack::Store,
    remote::{Accepted, Copied, Have, PushAsk, Source, WAIT, locate},
    repo::OpenOptions,
    wire::{
        self, BASES, CHUNK, CHUNKS, DEPTHS, DEPTHS_NAMED, DONE, END, FILES, HISTORY, MANY,
        PUSH_SEEN, Pipe, TREES, chunk_ids, confused, read_ids,
    },
};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

/// What a push request brought along: the records, and the questions that they answer.
/// Where the repository asks for more, the question is noted and the request ends.
struct Fed {
    incoming: wire::Incoming,
    answered: HashMap<Id, BTreeSet<Id>>,
    asks: Vec<(u8, Vec<u8>)>,
}

impl Fed {
    fn read(pipe: &mut Pipe, tmp: &Path) -> Result<Self> {
        let mut fed = Self {
            incoming: wire::Incoming::new(tmp)?,
            answered: HashMap::new(),
            asks: Vec::new(),
        };
        while let Some((tag, body)) = pipe.maybe_next()? {
            let key = id(tag, &body);
            drop(body);
            let forgotten = fed.incoming.read(tag, || pipe.next())?;
            if let Some(previous) = fed.answered.get(&key)
                && previous != &forgotten
            {
                return Err(confused());
            }
            fed.answered.insert(key, forgotten);
        }
        Ok(fed)
    }

    /// Only the exact question asked under the repository lock can
    /// use a notice that a previous request brought along.
    fn ask(&mut self, tag: u8, body: Vec<u8>) -> BTreeSet<Id> {
        match self.answered.remove(&id(tag, &body)) {
            Some(forgotten) => forgotten,
            None => {
                self.asks.push((tag, body));
                BTreeSet::new()
            }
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

impl Source for Fed {
    fn commits(&self) -> &Path {
        self.incoming.dir.path()
    }
    fn manifests(&self) -> &Path {
        self.incoming.dir.path()
    }
    fn history(&mut self, tips: &[Id], have: &mut Have<'_>) -> Result<()> {
        self.ask(HISTORY, wire::history(tips, &have.tips));
        self.told()
    }
    fn trees(&mut self, all: &[Id]) -> Result<()> {
        for part in all.chunks(MANY) {
            self.ask(TREES, part.as_flattened().to_vec());
        }
        self.told()
    }
    fn files(&mut self, all: &[(Id, bool)]) -> Result<crate::pages::Loaded> {
        for part in all.chunks(MANY) {
            let forgotten = self.ask(FILES, wire::files(part));
            self.incoming.note_forgotten(part, forgotten)?
        }
        self.told()?;
        Ok(std::mem::take(&mut self.incoming.loaded))
    }
    fn forgotten(&self, id: &Id) -> bool {
        self.incoming.forgotten(id)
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
            self.asks.push((CHUNKS, part.as_flattened().to_vec()))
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
                let wanted = chunk_ids(&body)?;
                match pipe.maybe_next()? {
                    // The first of two requests: what the records build on.
                    None => {
                        let bases = store.bases_outside(wanted)?;
                        return pipe.send(BASES, bases.as_flattened());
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
                        wire::give(&store, wanted, &known, |chunk| pipe.send(CHUNK, chunk))?;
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
    length: u64,
) -> Result<()> {
    // Take bounds each read, but an early EOF between messages would
    // otherwise look like a complete request. Count decoded bytes so
    // that read-ahead cannot disguise a short body.
    let mut left = length - wire::MAGIC.len() as u64;
    let mut next = || -> Result<_> {
        let (tag, body) = pipe.next()?;
        left -= (wire::HEADER + body.len()) as u64;
        Ok((tag, body, left))
    };
    let (tag, body, remaining) = next()?;
    match tag {
        BASES if remaining == 0 => {
            let repo = open(place, false, limits)?;
            let depths = repo.store()?.depths(read_ids(&body)?)?;
            let depths: Vec<u8> = depths.iter().map(|d| d.unwrap_or(255)).collect();
            pipe.send(DEPTHS, &depths)
        }
        CHUNK | END => {
            let mut repo = open(place, true, limits)?;
            repo.mutation()?;
            let (packs, tmp) = (repo.db.join("packs"), repo.db.join("tmp"));
            let mut store = repo.store()?;
            let mut first = Some((tag, body, remaining));
            let got = store.accept(&packs, &tmp, |take| {
                loop {
                    let (tag, body, remaining) = match first.take() {
                        Some(first) => first,
                        None => next()?,
                    };
                    match tag {
                        CHUNK if body.len() >= 36 => {
                            let key: Id = body[..32].try_into().unwrap();
                            let len = u32::from_le_bytes(body[32..36].try_into().unwrap());
                            take(key, len, Buffer::copy(&body[36..]))?
                        }
                        END if remaining == 0 => return Ok(()),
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
            let request = pipe.buffer_request(limits, remaining)?;
            stop("http-push-buffered");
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
            // Release the request before the receiver needs its own record budget.
            let mut fed = Fed::read(
                &mut Pipe::new(request, std::io::sink()),
                &repo.db.join("tmp"),
            )?;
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

#[cfg(test)]
mod tests {
    use super::super::message;
    use super::*;

    #[test]
    fn only_the_answer_to_the_current_file_question_can_mark_it_forgotten() {
        let (first, second) = ([1; 32], [2; 32]);
        let mut body = Vec::new();
        // A previous question included another file. The repository
        // now asks for the first alone and gets a different answer.
        message(
            &mut body,
            FILES,
            &wire::files(&[(first, true), (second, true)]),
        );
        message(&mut body, wire::FORGOTTEN, &first);
        message(&mut body, END, &[]);
        message(&mut body, FILES, &wire::files(&[(first, true)]));
        message(&mut body, END, &[]);
        let tmp = tempfile::tempdir().unwrap();
        let mut pipe = Pipe::new(std::io::Cursor::new(body), std::io::sink());
        let mut fed = Fed::read(&mut pipe, tmp.path()).unwrap();
        fed.files(&[(first, true)]).unwrap();
        assert!(!fed.forgotten(&first));
    }

    #[test]
    fn repeated_questions_must_agree_about_forgotten_files() {
        let file = [1; 32];
        let files = [(file, true)];
        for same in [false, true] {
            let mut body = Vec::new();
            for forgotten in [true, same] {
                message(&mut body, FILES, &wire::files(&files));
                if forgotten {
                    message(&mut body, wire::FORGOTTEN, &file);
                }
                message(&mut body, END, &[]);
            }
            let tmp = tempfile::tempdir().unwrap();
            let mut pipe = Pipe::new(std::io::Cursor::new(body), std::io::sink());
            let fed = Fed::read(&mut pipe, tmp.path());
            if same {
                let mut fed = fed.unwrap();
                fed.files(&files).unwrap();
                assert!(fed.forgotten(&file));
            } else {
                assert!(matches!(fed, Err(e) if e.name == "remote-failed"));
            }
        }
    }
}
