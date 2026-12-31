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

mod backend;

use crate::{
    Error, Limits, Repo, Result,
    format::*,
    pack::Store,
    remote::{Accepted, Access, Info, PushAsk},
    web::{Advert, Client, Sent},
    wire::{
        self, BASES, CHUNK, CHUNKS, DEPTHS, DONE, END, FAILED, FILES, HISTORY, INFO, MAGIC,
        PUSH_SEEN, Pipe, Session, TREES, chunk_ids, confused, failure,
    },
};
use backend::{below, open, receive, upload};
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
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
pub(crate) fn reach(address: &str, access: Access) -> Result<Reached> {
    let writable = access == Access::Push;
    let client = Client::new(address)?;
    let service = match writable {
        true => RECEIVE,
        false => UPLOAD,
    };
    let told = match client.advertised(service, access == Access::Repair)? {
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
                && matches!(client.advertised(UPLOAD, false)?, Advert::Here(_));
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
            message(&mut body, BASES, bases.as_flattened());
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

/// Check the whole request before sending any chunks. A repeated
/// request has the same IDs in order, even if the batches differ.
fn requested(asked: &[(u8, Vec<u8>)]) -> Result<(Id, Vec<&[Id]>)> {
    let len = asked.iter().map(|(_, body)| body.len() as u64).sum();
    let mut key = blake3::Hasher::new();
    key.update(&domain(CHUNKS, len));
    let mut parts = Vec::with_capacity(asked.len());
    for (_, body) in asked {
        parts.push(chunk_ids(body)?);
        key.update(body);
    }
    Ok((*key.finalize().as_bytes(), parts))
}

/// Push over HTTP: send the push, add what the server says it lacks, and send it again,
/// until the server has moved the branch or refused.
pub(crate) fn push(client: &Client, info: &Info, repo: &Repo, ask: &PushAsk) -> Result<Accepted> {
    let mut sending = wire::Sending::locked(repo, ask)?;
    let mut body = tempfile::tempfile()?;
    let mut request = Pipe::new(std::io::empty(), Kept(body.try_clone()?));
    request.say()?;
    request.send(PUSH_SEEN, &ask.encode_seen(info)?)?;
    request.flush()?;
    let store = repo.store()?;
    let mut told = HashSet::new();
    let mut sent = None;
    let (mut chunks, mut bytes) = (0, 0);
    for _ in 0..ROUNDS {
        let mut pipe = Pipe::new(client.post(RECEIVE, Sent::File(&body))?, std::io::sink());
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
                let (key, parts) = requested(&asked)?;
                if sent.replace(key) == Some(key) {
                    return Err(confused());
                }
                for part in parts {
                    let new = load(client, &store, part)?;
                    chunks += new.0;
                    bytes += new.1
                }
                stop("http-push-chunks")
            }
            Some(_) => {
                sent = None;
                // The writer shares the file position with the reader. Even
                // if a server answered early, append after all prior answers.
                body.seek(SeekFrom::End(0))?;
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
            let repair = service == UPLOAD && query.split('&').any(|part| part == "repair=1");
            return pipe.send(INFO, &repo.info(repair)?.encode());
        }
        pipe.hear()?;
        match service {
            UPLOAD => upload(&open(&place, false, limits)?, pipe),
            _ => receive(&place, pipe, limits, length),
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
    use std::fs;

    fn post(root: &std::path::Path, data: &[u8], missing: usize) -> u8 {
        let mut reply = tempfile::tempfile().unwrap();
        backend(
            &|name| match name {
                "DVN_PROJECT_ROOT" => Some(root.to_str().unwrap().into()),
                "PATH_INFO" => Some("/repo/dvn-receive-pack".into()),
                "REQUEST_METHOD" => Some("POST".into()),
                "REMOTE_USER" => Some("tester".into()),
                "CONTENT_TYPE" => Some("application/x-dvn-receive-pack-request".into()),
                "CONTENT_LENGTH" => Some((data.len() + missing).to_string()),
                _ => None,
            },
            std::io::Cursor::new(data.to_vec()),
            reply.try_clone().unwrap(),
            Limits::default(),
        )
        .unwrap();
        reply.rewind().unwrap();
        let mut bytes = Vec::new();
        reply.read_to_end(&mut bytes).unwrap();
        let start = bytes.windows(MAGIC.len()).position(|s| s == MAGIC).unwrap();
        bytes[start + MAGIC.len()]
    }

    #[test]
    fn a_short_post_cannot_delete_a_branch_even_between_messages() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("repo");
        fs::create_dir(&path).unwrap();
        Repo::init(&path).unwrap();
        let mut repo = Repo::open(&path, true).unwrap();
        fs::write(path.join("a"), b"one").unwrap();
        repo.track(&["a".into()], true).unwrap();
        repo.commit("first").unwrap();
        repo.branch("copy", None).unwrap();
        let tip = repo.state.tip.unwrap();
        let info = repo.info(false).unwrap();
        drop(repo);

        // The first message suffices to remove the branch, but the
        // sender may have promised more.
        let ask = PushAsk {
            branch: "copy".into(),
            tip: None,
            force: false,
            tags: Vec::new(),
        };
        let mut data = MAGIC.to_vec();
        message(&mut data, PUSH_SEEN, &ask.encode_seen(&info).unwrap());
        for (missing, expected) in [(1, Some(tip)), (0, None)] {
            let answer = post(root.path(), &data, missing);
            let repo = Repo::open(&path, false).unwrap();
            assert_eq!(repo.state.branch("copy"), expected);
            assert_eq!(answer, if missing == 0 { DONE } else { FAILED });
        }
    }

    #[test]
    fn a_chunk_batch_must_end_at_the_declared_length() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("repo");
        fs::create_dir(&path).unwrap();
        Repo::init(&path).unwrap();
        let mut data = MAGIC.to_vec();
        message(&mut data, END, &[]);
        assert_eq!(post(root.path(), &data, 1), FAILED);
        assert_eq!(post(root.path(), &data, 0), DONE);
    }

    #[test]
    fn a_repeated_chunk_request_can_change_its_batch_sizes() {
        let ids = [[1; 32], [2; 32], [1; 32], [3; 32]];
        let same = id(CHUNKS, ids.as_flattened());
        for cut in 0..=ids.len() {
            let asked = [
                (CHUNKS, ids[..cut].as_flattened().to_vec()),
                (CHUNKS, ids[cut..].as_flattened().to_vec()),
            ];
            let (key, parts) = requested(&asked).unwrap();
            assert_eq!(key, same);
            assert_eq!(parts, [&ids[..cut], &ids[cut..]]);
        }
        let mut asked = [(CHUNKS, ids.as_flattened().to_vec()), (CHUNKS, vec![0; 32])];
        assert_ne!(requested(&asked).unwrap().0, same);
        asked[1].1.pop();
        assert!(requested(&asked).is_err());
        asked[1].1.resize((wire::MANY + 1) * size_of::<Id>(), 0);
        assert!(requested(&asked).is_err());
    }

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
