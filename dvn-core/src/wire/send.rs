use super::{
    BASES, BYE, CHUNK, CHUNKS, DEPTHS, DONE, END, FAILED, FILES, FORGOTTEN, HISTORY, INFO, OPEN,
    PUSH, Pipe, RECORD, TREES, chunk_ids, confused, failure, lost, read_ids,
};
use crate::{
    Error, Repo, Result,
    format::*,
    model::Commit,
    pack::Store,
    pages,
    remote::{Accepted, Access, Info, PushAsk, Ssh},
};
use std::{
    collections::{BTreeSet, HashMap},
    process::{Child, Command, Stdio},
    sync::Arc,
};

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
    let record = |dir: &str, id: Id, kinds: &[u8]| -> Result<Vec<u8>> {
        let raw = read_small(&repo.db.join(dir).join(hex(&id)))?;
        let (kind, payload) = unframe_any(&raw, kinds, id)?;
        let mut body = vec![kind];
        body.extend(payload);
        Ok(body)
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
            while let Some(id) = open.pop() {
                if !seen.insert(id) {
                    continue;
                }
                // Follow the parents of the exact record we send.
                let data = record("commits", id, b"CM")?;
                open.extend(Commit::parse(&data[1..], data[0] == b'M')?.parents());
                pipe.send(RECORD, &data)?
            }
        }
        TREES => {
            for &id in read_ids(body)? {
                pipe.send(RECORD, &record("manifests", id, b"T")?)?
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
                pipe.send(RECORD, &record("manifests", id, b"F")?)?;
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
                    pipe.send(RECORD, &record("manifests", page, b"LN")?)?
                }
            }
        }
        CHUNKS => {
            let wanted = chunk_ids(body)?;
            let bases = store.bases_outside(wanted)?;
            pipe.send(BASES, bases.as_flattened())?;
            let known = match pipe.next()? {
                (DEPTHS, body) => known(bases, &body)?,
                _ => return Err(confused()),
            };
            give(store, wanted, &known, |chunk| pipe.send(CHUNK, chunk))?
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
        repo.walk_history(
            &[tip],
            &mut Default::default(),
            |id| {
                let commit = repo.commit_obj(id)?;
                if trees.insert(commit.tree) {
                    files.extend(repo.tree_of(id, commit.tree)?.into_values());
                }
                Ok(commit)
            },
            |_, _| {},
        )?;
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
                let wanted = chunk_ids(body)?;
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
                for id in wanted {
                    if !store.is_marked(id, marks)? {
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
    pub(super) child: Option<Child>,
    pub(crate) pipe: Pipe,
    pub(crate) info: Info,
    /// The web server that starts the other dvn, where that is how it is reached.
    pub(super) web: Option<Arc<crate::web::Client>>,
}

/// A path as one word that every shell passes on as it is.
pub(super) fn word(path: &str) -> String {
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
    pub(crate) fn open(to: &Ssh, access: Access) -> Result<Self> {
        let writable = access == Access::Push;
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
        let mode: &[u8] = match access {
            Access::Fetch => &[0],
            Access::Push => &[1],
            Access::Repair => &[0, 1],
        };
        session.pipe.send(OPEN, mode)?;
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
