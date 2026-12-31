//! A repository that a web server gives out: what is asked of the server, and what a
//! server that fails, or that gives out other bytes, does to the one who reads. And a web
//! server that starts `dvn http-backend` for a request, which takes a push as well.

mod credentials;
mod references;
mod transfer;

use super::{BOB, Desk, big, desk, shared};
use crate::{
    Sandbox,
    http::{Listener, Request, cgi},
};
use std::{
    fs,
    io::Write,
    net::TcpStream,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

/// The login that the server of these tests knows, and how it travels.
const USER: &str = "ann";
const PASSWORD: &str = "s3cret-word";
const BASIC: &str = "Basic YW5uOnMzY3JldC13b3Jk";

/// What a test asks of the server beyond giving files out.
#[derive(Default)]
struct Switches {
    /// Give the whole file whatever part was asked for, as a server without ranges does.
    whole: AtomicBool,
    /// A path prefix and the HTTP error to return for it.
    refuse: Mutex<Option<(String, &'static str)>>,
    /// Give only the first complete line of the tag advertisement.
    partial_tags: AtomicBool,
    /// Override the pack length declared in Content-Range.
    range_total: Mutex<Option<String>>,
    /// Answer 503 this many times before anything else.
    busy: AtomicUsize,
    /// Send half of what a pack request asks for, and end the connection.
    cut: AtomicBool,
    /// Send more for a pack than the pack has.
    long: AtomicBool,
    /// The bytes of packs that went out.
    packs: AtomicU64,
    asked: Mutex<Vec<String>>,
    /// Start `dvn http-backend` for the addresses that it answers, as a web server
    /// starts a CGI program.
    backend: AtomicBool,
    /// Ask for the login before a push is passed on, and with `everything` before
    /// anything is given out.
    login: AtomicBool,
    everything: AtomicBool,
    /// Variables that the program is started with.
    variables: Mutex<Vec<(String, String)>>,
    /// The bytes that came in the bodies of requests.
    sent: AtomicU64,
}

/// A web server for the files of one folder, on this machine alone: GET, with a range or
/// without. For the addresses of `dvn http-backend` it starts that program, if told to.
struct Server {
    listener: Listener,
    switches: Arc<Switches>,
}

impl Server {
    fn start(root: &Path) -> Self {
        let switches = Arc::new(Switches::default());
        let (root, shared) = (root.to_path_buf(), switches.clone());
        let listener = Listener::start(move |stream| serve(stream, root.clone(), shared.clone()));
        Self { listener, switches }
    }
    fn url(&self, path: &str) -> String {
        self.listener.url(path)
    }
    fn set(&self, switch: &AtomicBool, on: bool) {
        switch.store(on, Ordering::SeqCst)
    }
    fn refuse_prefix(&self, prefix: Option<&str>) {
        *self.switches.refuse.lock().unwrap() = prefix.map(|p| (p.to_owned(), "403 Forbidden"));
    }
    /// The bytes of packs that went out since this was last asked.
    fn packs(&self) -> u64 {
        self.switches.packs.swap(0, Ordering::SeqCst)
    }
    /// The paths that were asked for since this was last asked.
    fn asked(&self) -> Vec<String> {
        std::mem::take(&mut *self.switches.asked.lock().unwrap())
    }
    /// A server that starts `dvn http-backend`, with these variables.
    fn with_dvn(root: &Path, variables: &[(&str, &str)]) -> Self {
        let server = Self::start(root);
        server.set(&server.switches.backend, true);
        server.variables(variables);
        server
    }
    fn variables(&self, variables: &[(&str, &str)]) {
        let variables = variables
            .iter()
            .map(|(name, value)| (name.to_string(), value.to_string()));
        *self.switches.variables.lock().unwrap() = variables.collect()
    }
    /// The bytes that requests brought since this was last asked.
    fn sent(&self) -> u64 {
        self.switches.sent.swap(0, Ordering::SeqCst)
    }
}
fn serve(mut stream: TcpStream, root: PathBuf, switches: Arc<Switches>) {
    let mut pending: Vec<u8> = Vec::new();
    while let Some(request) = Request::next(&mut stream, &mut pending) {
        let path = request.path.clone();
        let range = request.range.clone();
        switches.asked.lock().unwrap().push(path.clone());
        switches
            .sent
            .fetch_add(request.body.len() as u64, Ordering::SeqCst);
        let mut send = |status: &str, more: &str, said: usize, body: &[u8]| {
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {said}\r\n{more}\r\n");
            stream.write_all(head.as_bytes()).is_ok() && stream.write_all(body).is_ok()
        };
        // The login is asked for as a web server asks for it, before anything else.
        let push = path.contains("dvn-receive-pack");
        let guarded = switches.login.load(Ordering::SeqCst)
            && (push || switches.everything.load(Ordering::SeqCst));
        if guarded && request.login.as_deref() != Some(BASIC) {
            if !send(
                "401 Unauthorized",
                "WWW-Authenticate: Basic realm=\"dvn\"\r\n",
                0,
                &[],
            ) {
                return;
            }
            continue;
        }
        let refusal = switches
            .refuse
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|(prefix, status)| path.starts_with(prefix).then_some(*status));
        if let Some(status) = refusal {
            if !send(status, "", 0, &[]) {
                return;
            }
            continue;
        }
        let busy = switches
            .busy
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1));
        if busy.is_ok() {
            if !send("503 Service Unavailable", "", 0, &[]) {
                return;
            }
            continue;
        }
        let program = path.contains("/info/refs?service=")
            || path.ends_with("/dvn-upload-pack")
            || path.ends_with("/dvn-receive-pack");
        if program && switches.backend.load(Ordering::SeqCst) {
            let user = guarded.then_some(USER);
            let more = switches.variables.lock().unwrap().clone();
            let answer = cgi(&root, &request, user, &more);
            if stream.write_all(&answer).is_err() {
                return;
            }
            continue;
        }
        let file = root.join(path.trim_start_matches('/'));
        let bytes = match !path.contains("..") && !path.contains('?') && file.is_file() {
            true => fs::read(&file).ok(),
            false => None,
        };
        let Some(bytes) = bytes else {
            if !send("404 Not Found", "", 0, &[]) {
                return;
            }
            continue;
        };
        let part = if path.ends_with("/info/tags") && switches.partial_tags.load(Ordering::SeqCst) {
            bytes.iter().position(|b| *b == b'\n').map(|end| (0, end))
        } else {
            range
                .filter(|_| !switches.whole.load(Ordering::SeqCst))
                .and_then(|range| {
                    let (from, to) = range.strip_prefix("bytes=")?.split_once('-')?;
                    let (from, to) = (from.parse::<usize>().ok()?, to.parse::<usize>().ok()?);
                    (from <= to && to < bytes.len()).then_some((from, to))
                })
        };
        let (status, more, body) = match part {
            Some((from, to)) => {
                let total = switches
                    .range_total
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| bytes.len().to_string());
                (
                    "206 Partial Content",
                    format!("Content-Range: bytes {from}-{to}/{total}\r\n"),
                    &bytes[from..=to],
                )
            }
            None => ("200 OK", String::new(), &bytes[..]),
        };
        let pack = path.ends_with(".pack");
        if pack {
            switches
                .packs
                .fetch_add(body.len() as u64, Ordering::SeqCst);
        }
        if pack && switches.cut.load(Ordering::SeqCst) {
            send(status, &more, body.len(), &body[..body.len() / 2]);
            return;
        }
        if pack && switches.long.load(Ordering::SeqCst) {
            let long = [body, &[0; 4096][..]].concat();
            if !send(status, &more, long.len(), &long) {
                return;
            }
            continue;
        }
        if !send(status, &more, body.len(), body) {
            return;
        }
    }
}

/// The bytes of all packs of a repository.
fn packed(repository: &Path) -> u64 {
    let packs = fs::read_dir(repository.join("packs")).unwrap().flatten();
    packs
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "pack"))
        .map(|entry| entry.metadata().unwrap().len())
        .sum()
}
fn copy(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        match entry.path().is_dir() {
            true => copy(&entry.path(), &target),
            false => _ = fs::copy(entry.path(), target).unwrap(),
        }
    }
}

/// Change one byte in the middle of a file.
fn spoil(path: &Path) {
    let mut bytes = fs::read(path).unwrap();
    let at = bytes.len() / 2;
    bytes[at] ^= 0x55;
    fs::write(path, bytes).unwrap()
}

/// The two people of a shared repository, who reach it through a web server now.
fn through(server: &Server, desks: &[&Desk]) -> String {
    let url = server.url("shared.dvn");
    for desk in desks {
        desk.ok(&["remote", "set-url", "origin", &url]);
    }
    url
}

/// Run a command where Git knows one login, or none, and asks nobody: no file and no
/// credential store of this machine is read. What the helper was asked goes to a file.
fn with_git(s: &Sandbox, desk: &Desk, args: &[&str], password: Option<&str>) -> Output {
    let empty = s.0.join("gitconfig");
    fs::write(&empty, "").unwrap();
    let log = s.0.join("helper.log");
    let log = log.to_str().unwrap().replace('\\', "/");
    let gives = match password {
        Some(password) => {
            format!(
                "if test \"$1\" = get; then echo username={USER}; echo password={password}; fi; "
            )
        }
        None => String::new(),
    };
    let helper = format!("!f() {{ echo \"$1\" >> \"$DVN_TEST_LOG\"; {gives}}}; f");
    let mut command = desk.command(&[&["--json"], args].concat());
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", &empty)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS", "")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "credential.helper")
        .env("GIT_CONFIG_VALUE_0", "")
        .env("GIT_CONFIG_KEY_1", "credential.helper")
        .env("GIT_CONFIG_VALUE_1", helper)
        .env("DVN_TEST_LOG", log);
    let out = command.output().unwrap();
    // No answer and no error ever has the password in it.
    for text in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(text);
        assert!(
            !text.contains(PASSWORD) && !text.contains(&BASIC[6..]),
            "{text}"
        );
    }
    out
}

/// The name of the error that a command ended with, and its exit code.
fn named(out: &Output) -> (String, i32) {
    // Git may have said something of its own before it.
    let said = String::from_utf8_lossy(&out.stderr).to_string();
    let last = said.lines().last().unwrap_or_default();
    let error: serde_json::Value = serde_json::from_str(last).unwrap_or_else(|_| panic!("{said}"));
    let name = error["error"].as_str().unwrap().to_string();
    (name, out.status.code().unwrap())
}

/// What the helper of Git was asked since this was last asked.
fn helped(s: &Sandbox) -> String {
    let log = s.0.join("helper.log");
    let asked = fs::read_to_string(&log).unwrap_or_default();
    let _ = fs::remove_file(log);
    asked.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn exchange_locks_over_http() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, false);
    let server = Server::with_dvn(&s.0, &[("DVN_HTTP_RECEIVE", "1")]);
    through(&server, &[&ann, &bob]);
    super::exchange_lock(&ann, &bob);
    // The published files alone also suffice for a reader.
    let read_only = Server::start(&s.0);
    let reader = desk(&s, "reader", BOB);
    desk(&s, "", BOB).ok(&["init", "reader"]);
    reader.write("dvn.lock", &ann.read("dvn.lock"));
    reader.ok(&["remote", "add", "origin", &read_only.url("shared.dvn")]);
    reader.ok(&["fetch"]);
    reader.ok(&["checkout", "--lock"]);
    assert_eq!(reader.read("a.csv"), "k\n1\n");
}

#[test]
fn a_short_http_push_can_retry_its_chunks_and_final_update() {
    // At 32 MiB the receiver can keep 1.5 MiB of the request in memory.
    for kib in [896, 1792] {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, false);
        ann.commit("a.csv", "x\n1\n", "first");
        ann.ok(&["push"]);
        let before = hub.json(&["log"]);
        let packs = packed(&hub.dir);
        ann.write("a.csv", "x\n2\n");
        // Size a real history record without depending on command line limits.
        let tip = dvn_core::Repo::open(&ann.dir, true)
            .unwrap()
            .commit(&"m".repeat(kib << 10))
            .unwrap()
            .id;
        ann.ok(&["tag", "second"]);

        // First interrupt a nonempty batch. On retry let those chunks
        // through, then interrupt the request that would move the branch.
        let root = s.0.clone();
        let batches = AtomicUsize::new(0);
        let (sent, cuts) = std::sync::mpsc::channel();
        let server = Listener::start(move |mut stream| {
            let mut pending = Vec::new();
            while let Some(request) = Request::next(&mut stream, &mut pending) {
                let body = &request.body;
                let short = if body.starts_with(b"DVNP1\nc") {
                    batches.fetch_add(1, Ordering::SeqCst) == 0
                } else {
                    body.starts_with(b"DVNP1\nP") && batches.load(Ordering::SeqCst) == 2
                };
                let mut vars = vec![("DVN_MEMORY".into(), "32MiB".into())];
                if short {
                    // EOF between complete messages, one byte short of the promise.
                    vars.push(("CONTENT_LENGTH".into(), (body.len() + 1).to_string()));
                    sent.send((body[6], body.len())).unwrap();
                }
                let response = cgi(&root, &request, Some(USER), &vars);
                if stream.write_all(&response).is_err() {
                    return;
                }
            }
        });
        ann.ok(&["remote", "set-url", "origin", &server.url("shared.dvn")]);
        for kind in *b"cP" {
            assert_eq!(ann.failed(&["push", "--tags"]), ("remote-failed".into(), 5));
            let (tag, len) = cuts.try_recv().unwrap();
            assert_eq!(tag, kind);
            if tag == b'c' {
                assert_eq!(packed(&hub.dir), packs);
            } else {
                assert_eq!(len / 1024, kib);
                assert!(packed(&hub.dir) > packs);
            }
            assert_eq!(hub.json(&["log"]), before);
            assert!(hub.ok(&["tag"]).starts_with("no tags yet"));
            assert_eq!(fs::read_dir(hub.dir.join("tmp")).unwrap().count(), 0);
            hub.ok(&["fsck"]);
        }
        let server = Server::with_dvn(&s.0, &[("DVN_HTTP_RECEIVE", "1"), ("DVN_MEMORY", "32MiB")]);
        through(&server, &[&ann, &bob]);
        assert_eq!(ann.end(&["push", "--tags"])["chunks"], 0);
        hub.ok(&["gc"]);
        hub.ok(&["fsck"]);
        bob.ok(&["pull"]);
        assert_eq!(bob.json(&["log"]).0[0]["id"], tip);
        assert!(bob.ok(&["tag"]).starts_with("second "));
        assert_eq!(bob.read("a.csv"), "x\n2\n");
    }
}
