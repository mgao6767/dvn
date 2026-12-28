//! Commits over HTTP, through a dvn that the web server starts for one request.
//!
//! This is what Git calls its smart HTTP. The web server starts `dvn http-backend` as a
//! CGI program for each request, as it starts `git http-backend`, and that program ends
//! with the request: nothing of dvn runs in between, and nothing is remembered from one
//! request to the next. The messages are those of `wire.rs`. What differs is that the
//! two sides cannot talk in the middle of an answer, so a push is many requests, each of
//! which stands for itself, and the one that moves the branch decides everything again
//! under the lock of the repository.
//!
//! docs/protocol.md has every byte.
use crate::{
    Error, Limits, Repo, Result,
    buffer::Buffer,
    format::*,
    pack::Store,
    remote::{Accepted, Copied, Have, Info, PushAsk, Source, WAIT, locate},
    repo::OpenOptions,
    web::{Advert, Client, Sent},
    wire::{
        self, BASES, CHUNK, CHUNKS, DEPTHS, DEPTHS_NAMED, DONE, END, FAILED, FILES, FORGOTTEN,
        HISTORY, INFO, MAGIC, MANY, PUSH_SEEN, Pipe, RECORD, Session, TREES, confused, failure,
        ids, read_ids,
    },
};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The two services, with the names that Git has for them.
const UPLOAD: &str = "dvn-upload-pack";
const RECEIVE: &str = "dvn-receive-pack";
/// The longest request that the program at the server reads.
const LONGEST: u64 = 1 << 30;
/// The bytes of chunks after which a client ends a request and begins the next.
const LOAD: usize = 64 << 20;
/// How often a push is sent again with more answers before it has failed.
const ROUNDS: usize = 1000;

/// What answered at a web address.
pub(crate) enum Reached {
    /// A dvn that the server starts for each request.
    Dvn(Box<Session>),
    /// The server alone, which gives files out.
    Files(Client),
}
/// One request that is being written, and the answer to the one before it.
struct Turn {
    client: Arc<Client>,
    out: Vec<u8>,
    answer: Option<Box<dyn Read + Send>>,
}
/// The half that writes: what is written waits until the answer to it is read.
struct Asking(Arc<Mutex<Turn>>);
impl Write for Asking {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().out.extend(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
/// The half that reads: when the answer before is read to its end, what was written
/// since goes out as the next request.
struct Hearing(Arc<Mutex<Turn>>);
impl Read for Hearing {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        let mut turn = self.0.lock().unwrap();
        let turn = &mut *turn;
        loop {
            if let Some(answer) = &mut turn.answer {
                let n = answer.read(buffer)?;
                if n > 0 || turn.out.is_empty() {
                    return Ok(n);
                }
                turn.answer = None
            }
            if turn.out.is_empty() {
                return Ok(0);
            }
            let mut body = MAGIC.to_vec();
            body.append(&mut turn.out);
            let answer = turn.client.post(UPLOAD, Sent::Bytes(&body));
            let mut answer = answer.map_err(std::io::Error::other)?;
            let mut theirs = [0; 6];
            if answer.read_exact(&mut theirs).is_err() || &theirs != MAGIC {
                return Err(std::io::Error::other(wire::unlike()));
            }
            turn.answer = Some(answer)
        }
    }
}
/// Ask whether a dvn answers at a web address, to fetch from it or to push to it.
pub(crate) fn reach(address: &str, writable: bool) -> Result<Reached> {
    let client = Client::new(address)?;
    let service = match writable {
        true => RECEIVE,
        false => UPLOAD,
    };
    let told = match client.advertised(service)? {
        Advert::Here(told) => told,
        // A dvn answered, and found no repository: no file is to be looked for either.
        Advert::Absent => {
            return Err(Error::invalid(format!(
                "{address} holds no repository of dvn: the dvn at {} finds none at this path",
                client.host()
            ))
            .named("not-a-repository")
            .about(address));
        }
        _ if !writable => return Ok(Reached::Files(client)),
        found => {
            // Whether a dvn is there at all says why it takes no push.
            let there = matches!(found, Advert::Forbidden)
                && matches!(client.advertised(UPLOAD)?, Advert::Here(_));
            let host = client.host();
            return Err(Error::unsupported(match there {
                true => format!(
                    "{host} takes a push to {address} only from a login that its web server has checked, and it asked for none"
                ),
                false => format!(
                    "{address} is given out by a web server, which gives files out and takes none. Push to a folder or through ssh, or to a web server that starts dvn http-backend"
                ),
            })
            .named("read-only"));
        }
    };
    let mut pipe = Pipe::new(std::io::Cursor::new(told), std::io::sink());
    pipe.hear()?;
    let info = match pipe.next()? {
        (INFO, body) => Info::decode(&body)?,
        (FAILED, body) => return Err(failure(&body)),
        _ => return Err(confused()),
    };
    let client = Arc::new(client);
    let turn = Arc::new(Mutex::new(Turn {
        client: client.clone(),
        out: Vec::new(),
        answer: None,
    }));
    let pipe = Pipe::turns(Hearing(turn.clone()), Asking(turn));
    Ok(Reached::Dvn(Box::new(Session::over(client, pipe, info))))
}

/// A file of this machine that a request is gathered in. What fails here is said as it
/// is, and not as a connection that ended.
struct Kept(File);
impl Write for Kept {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let told = |e: std::io::Error| std::io::Error::other(Error::from(e));
        self.0.write(bytes).map_err(told)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
/// A folder that goes when the work is done.
struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn message(out: &mut Vec<u8>, tag: u8, body: &[u8]) {
    out.push(tag);
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body)
}
/// The one message that answers a request, or the error that came in its place.
fn answered(client: &Client, body: &[u8], tag: u8) -> Result<Vec<u8>> {
    let mut pipe = Pipe::new(client.post(RECEIVE, Sent::Bytes(body))?, std::io::sink());
    pipe.hear()?;
    match pipe.next()? {
        (found, said) if found == tag => Ok(said),
        (FAILED, said) => Err(failure(&said)),
        _ => Err(confused()),
    }
}
/// Send chunks that the server lacks, in requests of bounded length. Returns how many
/// were new there, and their stored bytes.
fn load(client: &Client, store: &Store, wanted: &[Id]) -> Result<(u64, u64)> {
    let bases = store.bases_outside(wanted)?;
    let known = match bases.is_empty() {
        true => HashMap::new(),
        false => {
            let mut body = MAGIC.to_vec();
            message(&mut body, BASES, &ids(&bases));
            wire::known(bases, &answered(client, &body, DEPTHS)?)?
        }
    };
    let (mut chunks, mut bytes) = (0, 0);
    let mut send = |body: &mut Vec<u8>| -> Result<()> {
        message(body, END, &[]);
        let done = Accepted::decode(&answered(client, body, DONE)?)?;
        chunks += done.copied.chunks;
        bytes += done.copied.bytes;
        body.truncate(MAGIC.len());
        Ok(())
    };
    let mut body = MAGIC.to_vec();
    wire::give(store, wanted, &known, |chunk| {
        message(&mut body, CHUNK, chunk);
        match body.len() >= LOAD {
            true => send(&mut body),
            false => Ok(()),
        }
    })?;
    if body.len() > MAGIC.len() {
        send(&mut body)?
    }
    Ok((chunks, bytes))
}
/// Push over HTTP: send the push, add what the server says it lacks, and send it again,
/// until the server has moved the branch or refused.
pub(crate) fn push(client: &Client, info: &Info, repo: &Repo, ask: &PushAsk) -> Result<Accepted> {
    let mut sending = wire::Sending::locked(repo, ask)?;
    let seen = info.heads.iter().find(|(name, _)| *name == ask.branch);
    let seen = seen.map(|(_, id)| *id);
    let dir = Scratch(wire::scratch()?);
    let path = dir.0.join("push");
    let mut request = Pipe::new(std::io::empty(), Kept(File::create(&path)?));
    request.say()?;
    request.send(PUSH_SEEN, &ask.encode_seen(seen))?;
    request.flush()?;
    let store = repo.store()?;
    let mut told = HashSet::new();
    let mut sent = None;
    let (mut chunks, mut bytes) = (0, 0);
    for _ in 0..ROUNDS {
        let mut pipe = Pipe::new(client.post(RECEIVE, Sent::File(&path))?, std::io::sink());
        pipe.hear()?;
        let mut asked: Vec<(u8, Vec<u8>)> = Vec::new();
        while let Some((tag, body)) = pipe.maybe_next()? {
            let kind = asked.first().map(|(kind, _)| *kind);
            match tag {
                DONE if asked.is_empty() => {
                    let mut done = Accepted::decode(&body)?;
                    done.copied.chunks += chunks;
                    done.copied.bytes += bytes;
                    return Ok(done);
                }
                FAILED => return Err(failure(&body)),
                HISTORY | TREES | FILES | CHUNKS if kind.is_none_or(|kind| kind == tag) => {
                    if let Some(sending) = &mut sending {
                        sending.check(repo, &store, tag, &body)?;
                    }
                    asked.push((tag, body))
                }
                _ => return Err(confused()),
            }
        }
        drop(pipe);
        match asked.first() {
            None => return Err(confused()),
            Some((CHUNKS, _)) => {
                // A server that asks again for what it was just sent would ask for ever.
                let all: Vec<u8> = asked.iter().flat_map(|(_, body)| body.clone()).collect();
                let key = id(CHUNKS, &all);
                if sent.replace(key) == Some(key) {
                    return Err(confused());
                }
                for (_, body) in &asked {
                    let new = load(client, &store, &read_ids(body)?)?;
                    chunks += new.0;
                    bytes += new.1
                }
                stop("http-push-chunks")
            }
            Some(_) => {
                sent = None;
                for (tag, body) in &asked {
                    if !told.insert(id(*tag, body)) {
                        return Err(confused());
                    }
                    request.send(*tag, body)?;
                    wire::answer(repo, &store, &mut request, *tag, body)?
                }
                request.flush()?
            }
        }
    }
    Err(confused())
}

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
    fn read(pipe: &mut Pipe) -> Result<Self> {
        let dir = wire::scratch()?;
        let mut fed = Self {
            commits: dir.join("commits"),
            manifests: dir.join("manifests"),
            dir,
            forgotten: BTreeSet::new(),
            answered: HashSet::new(),
            asks: Vec::new(),
        };
        let (commits, manifests) = (Records::new(&fed.commits), Records::new(&fed.manifests));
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
fn below(root: &str, repository: &str) -> Option<(PathBuf, PathBuf, bool)> {
    let mut path = PathBuf::from(root);
    for part in repository.strip_prefix('/')?.split('/') {
        if part.is_empty() || part.starts_with('.') || part.contains(['\\', ':', '\0']) {
            return None;
        }
        path.push(part)
    }
    locate(path.to_str()?).ok()
}
fn open(place: &(PathBuf, PathBuf, bool), writable: bool, limits: Limits) -> Result<Repo> {
    let options = OpenOptions {
        writable,
        limits,
        wait: Some(WAIT),
        ..OpenOptions::default()
    };
    Repo::open_at(place.0.clone(), place.1.clone(), false, place.2, &options)
}
/// Answer the questions of a fetch. Only reads.
fn upload(repo: &Repo, pipe: &mut Pipe) -> Result<()> {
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
fn receive(place: &(PathBuf, PathBuf, bool), pipe: &mut Pipe, limits: Limits) -> Result<()> {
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
            let mut fed = Fed::read(pipe)?;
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
/// Be the program that a web server starts for one request: what `dvn http-backend`
/// runs, as `git http-backend` is for Git. `var` reads the variables of CGI, the body of
/// the request is on `input`, and the answer goes to `output` with the header lines of
/// CGI before it.
///
/// Everybody who gets this far may fetch. A push is taken from a login that the web
/// server has checked, which `REMOTE_USER` says, or with `DVN_HTTP_RECEIVE=1`.
pub fn backend(
    var: &dyn Fn(&str) -> Option<String>,
    input: impl Read + Send + 'static,
    mut output: impl Write + Send + 'static,
    limits: Limits,
) -> Result<()> {
    let var = |name: &str| var(name).filter(|value| !value.is_empty());
    let mut refuse = |status: &str, what: &str| -> Result<()> {
        write!(
            output,
            "Status: {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-cache\r\nDvn-Backend: 1\r\n\r\n{what}\n"
        )?;
        Ok(output.flush()?)
    };
    let Some(root) = var("DVN_PROJECT_ROOT") else {
        return refuse(
            "500 Internal Server Error",
            "DVN_PROJECT_ROOT is not set. It names the folder below which the repositories are",
        );
    };
    let path = var("PATH_INFO").unwrap_or_default();
    let query = var("QUERY_STRING").unwrap_or_default();
    let ends = |service: &str| {
        let rest = path.strip_suffix(service)?.strip_suffix('/')?;
        Some(rest.to_string())
    };
    let none = "no repository of dvn is at this address";
    // The repository, the service, and whether the service is only asked about.
    let (repository, service, first) = if let Some(rest) = ends("info/refs") {
        let asked = query
            .split('&')
            .find_map(|part| part.strip_prefix("service="));
        match asked {
            Some(UPLOAD) => (rest, UPLOAD, true),
            Some(RECEIVE) => (rest, RECEIVE, true),
            _ => {
                return refuse(
                    "400 Bad Request",
                    "the address names no service of dvn: service=dvn-upload-pack or service=dvn-receive-pack",
                );
            }
        }
    } else if let Some(rest) = ends(UPLOAD) {
        (rest, UPLOAD, false)
    } else if let Some(rest) = ends(RECEIVE) {
        (rest, RECEIVE, false)
    } else {
        return refuse("404 Not Found", none);
    };
    let method = match first {
        true => "GET",
        false => "POST",
    };
    if var("REQUEST_METHOD").as_deref() != Some(method) {
        return refuse(
            "405 Method Not Allowed",
            &format!("this address takes {method}"),
        );
    }
    // The rule of git http-backend: a push needs a login that the web server checked.
    let may = var("REMOTE_USER").is_some() || var("DVN_HTTP_RECEIVE").as_deref() == Some("1");
    if service == RECEIVE && !may {
        return refuse(
            "403 Forbidden",
            "a push needs a login that the web server has checked",
        );
    }
    let Some(place) = below(&root, &repository) else {
        return refuse("404 Not Found", none);
    };
    let mut length = 0;
    if !first {
        if var("CONTENT_TYPE") != Some(format!("application/x-{service}-request")) {
            return refuse(
                "415 Unsupported Media Type",
                &format!("the request is not of the type application/x-{service}-request"),
            );
        }
        let said = var("CONTENT_LENGTH").and_then(|length| length.parse::<u64>().ok());
        let Some(said) = said else {
            return refuse(
                "411 Length Required",
                "the request does not say how long it is",
            );
        };
        if said > LONGEST {
            return refuse(
                "413 Content Too Large",
                "the request is longer than 1 GiB, which is the most that dvn reads as one",
            );
        }
        length = said
    }
    let kind = match first {
        true => "advertisement",
        false => "result",
    };
    write!(
        output,
        "Status: 200 OK\r\nContent-Type: application/x-{service}-{kind}\r\nCache-Control: no-cache\r\n\r\n"
    )?;
    let mut pipe = Pipe::new(input.take(length), output);
    pipe.say()?;
    let work = |pipe: &mut Pipe| -> Result<()> {
        if first {
            let repo = open(&place, false, limits)?;
            return pipe.send(INFO, &repo.info().encode());
        }
        pipe.hear()?;
        match service {
            UPLOAD => upload(&open(&place, false, limits)?, pipe),
            _ => receive(&place, pipe, limits),
        }
    };
    // What goes wrong from here on is a message, in the words that the client prints.
    if let Err(e) = work(&mut pipe) {
        pipe.fail(&e)
    }
    let _ = pipe.flush();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No path of a request leads out of the root, and none names what is no repository.
    #[test]
    fn a_path_stays_below_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("lab/loans.dvn")).unwrap();
        fs::write(root.join("lab/loans.dvn/FORMAT"), "RDV 1\n").unwrap();
        fs::create_dir_all(root.join("desk/.dvn")).unwrap();
        fs::create_dir_all(dir.path().join("outside.dvn")).unwrap();
        fs::write(dir.path().join("outside.dvn/FORMAT"), "RDV 1\n").unwrap();
        let root = root.to_str().unwrap();
        assert!(below(root, "/lab/loans.dvn").is_some_and(|place| place.2));
        assert!(below(root, "/desk").is_some_and(|place| !place.2));
        for wrong in [
            "",
            "/",
            "lab/loans.dvn",
            "/lab",
            "/lab/",
            "/lab//loans.dvn",
            "/lab/missing.dvn",
            "/../outside.dvn",
            "/lab/../../outside.dvn",
            "/lab/./loans.dvn",
            "/desk/.dvn",
            "/lab\\loans.dvn",
            "/C:/outside.dvn",
            "//outside.dvn",
        ] {
            assert!(below(root, wrong).is_none(), "{wrong}")
        }
    }
}
