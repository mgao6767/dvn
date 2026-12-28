//! A repository that a web server gives out: what is asked of the server, and what a
//! server that fails, or that gives out other bytes, does to the one who reads. And a web
//! server that starts `dvn http-backend` for a request, which takes a push as well.
use super::{BOB, Desk, big, desk, shared};
use crate::Sandbox;
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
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
    /// Answer 403 to everything.
    refuse: AtomicBool,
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
/// What a web server gives a CGI program, and what it makes of the answer.
fn cgi(root: &Path, request: &Request, user: Option<&str>, more: &[(String, String)]) -> Vec<u8> {
    let (path, query) = request.path.split_once('?').unwrap_or((&request.path, ""));
    let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
    command
        .arg("http-backend")
        .env("DVN_PROJECT_ROOT", root)
        .env("PATH_INFO", path)
        .env("QUERY_STRING", query)
        .env("REQUEST_METHOD", &request.method)
        .env("CONTENT_TYPE", &request.kind)
        .env("CONTENT_LENGTH", request.body.len().to_string())
        .env_remove("REMOTE_USER")
        .envs(more.iter().cloned())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(user) = user {
        command.env("REMOTE_USER", user);
    }
    let mut child = command.spawn().unwrap();
    let mut input = child.stdin.take().unwrap();
    let body = request.body.clone();
    let writer = std::thread::spawn(move || _ = input.write_all(&body));
    let out = child.wait_with_output().unwrap();
    let _ = writer.join();
    let failed = b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\n\r\n".to_vec();
    let head = out.stdout.windows(4).position(|w| w == b"\r\n\r\n");
    let (Some(head), true) = (head, out.status.success()) else {
        return failed;
    };
    let lines = String::from_utf8_lossy(&out.stdout[..head]).to_string();
    let field = |name: &str| {
        let mut values = lines.lines().filter_map(|line| line.strip_prefix(name));
        values.next().map(|value| value.trim().to_string())
    };
    let body = &out.stdout[head + 4..];
    let mut answer = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\n{}\r\n",
        field("Status:").unwrap_or_else(|| "200 OK".into()),
        field("Content-Type:").unwrap_or_default(),
        body.len(),
        match field("Dvn-Backend:") {
            Some(_) => "Dvn-Backend: 1\r\n",
            None => "",
        }
    )
    .into_bytes();
    answer.extend(body);
    answer
}
/// One request as it came.
struct Request {
    method: String,
    /// The path, with what follows a `?`.
    path: String,
    kind: String,
    login: Option<String>,
    range: Option<String>,
    body: Vec<u8>,
}
/// A web server for the files of one folder, on this machine alone: GET, with a range or
/// without. For the addresses of `dvn http-backend` it starts that program, if told to.
struct Server {
    port: u16,
    switches: Arc<Switches>,
}
impl Server {
    fn start(root: &Path) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let switches = Arc::new(Switches::default());
        let (root, shared) = (root.to_path_buf(), switches.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (root, shared) = (root.clone(), shared.clone());
                std::thread::spawn(move || serve(stream, root, shared));
            }
        });
        Self { port, switches }
    }
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/{path}", self.port)
    }
    fn set(&self, switch: &AtomicBool, on: bool) {
        switch.store(on, Ordering::SeqCst)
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
    loop {
        let end = loop {
            if let Some(at) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                break at;
            }
            let mut buffer = [0; 4096];
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(n) => pending.extend(&buffer[..n]),
            }
        };
        let head = String::from_utf8_lossy(&pending[..end]).to_string();
        pending.drain(..end + 4);
        let mut lines = head.lines();
        let mut first = lines.next().unwrap_or_default().split(' ');
        let method = first.next().unwrap_or_default().to_string();
        let path = first.next().unwrap_or("/").to_string();
        let field = |name: &str| {
            let mut values = head.lines().skip(1).filter_map(|line| {
                let (found, value) = line.split_once(':')?;
                found
                    .eq_ignore_ascii_case(name)
                    .then(|| value.trim().to_string())
            });
            values.next()
        };
        let length = field("content-length").and_then(|length| length.parse::<usize>().ok());
        let length = length.unwrap_or(0);
        while pending.len() < length {
            let mut buffer = [0; 1 << 16];
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => return,
                Ok(n) => pending.extend(&buffer[..n]),
            }
        }
        let request = Request {
            method,
            path: path.clone(),
            kind: field("content-type").unwrap_or_default(),
            login: field("authorization"),
            range: field("range"),
            body: pending.drain(..length).collect(),
        };
        let range = request.range.clone();
        switches.asked.lock().unwrap().push(path.clone());
        switches.sent.fetch_add(length as u64, Ordering::SeqCst);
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
        if switches.refuse.load(Ordering::SeqCst) {
            if !send("403 Forbidden", "", 0, &[]) {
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
        let part = range
            .filter(|_| !switches.whole.load(Ordering::SeqCst))
            .and_then(|range| {
                let (from, to) = range.strip_prefix("bytes=")?.split_once('-')?;
                let (from, to) = (from.parse::<usize>().ok()?, to.parse::<usize>().ok()?);
                (from <= to && to < bytes.len()).then_some((from, to))
            });
        let (status, more, body) = match part {
            Some((from, to)) => (
                "206 Partial Content",
                format!("Content-Range: bytes {from}-{to}/{}\r\n", bytes.len()),
                &bytes[from..=to],
            ),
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

#[test]
fn repair_from_a_web_server_asks_only_for_what_is_missing() {
    for smart in [false, true] {
        let s = Sandbox::new();
        let (_, ann, bob) = shared(&s, false);
        ann.commit("data.csv", &big(7), "one");
        ann.ok(&["push"]);
        bob.ok(&["pull"]);
        let server = if smart {
            Server::with_dvn(&s.0, &[])
        } else {
            Server::start(&s.0)
        };
        through(&server, &[&bob]);
        let args = ["fsck", "--repair", "--from", "origin"];
        bob.ok(&args);
        assert!(server.asked().is_empty());
        let db = bob.dir.join(".dvn");
        let (pack, original) = super::damage(&db);
        fs::remove_file(bob.dir.join("data.csv")).unwrap();
        bob.ok(&args);
        let asked = server.asked();
        assert!(!asked.is_empty());
        assert!(
            asked
                .iter()
                .all(|p| !p.contains("/commits/") && !p.contains("/manifests/"))
        );
        assert_eq!(fs::read(pack).unwrap(), original);
        assert!(!bob.dir.join("data.csv").exists());
        bob.ok(&["fsck"]);
    }
}
/// A clone, a fetch, a pull that merges, and a push that is refused, from a bare
/// repository that a web server gives out. Of a pack, only what is lacking is asked for.
#[test]
fn a_web_server_gives_a_repository_out() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    let server = Server::start(&s.0);
    let first = big(1);
    let second = first.replace("\n30000,", "\n30000,0");
    let third = second.replace("\n100,", "\n100,0");
    ann.commit("big.csv", &first, "first");
    ann.ok(&["tag", "v1"]);
    ann.ok(&["push", "--tags"]);
    let root = desk(&s, "", BOB);
    let url = server.url("shared.dvn");
    let cloned = root.end(&["clone", &url, "carol"]);
    assert_eq!(
        (cloned["commits"].as_u64(), cloned["address"].as_str()),
        (Some(1), Some(&url[..]))
    );
    let carol = desk(&s, "carol", BOB);
    assert_eq!(carol.read("big.csv"), first);
    assert!(carol.ok(&["tag"]).starts_with("v1 "));
    assert_eq!(carol.end(&["status"])["upstream"], "origin/main");
    assert_eq!(
        carol.end(&["remote", "get-url", "origin"])["address"],
        url[..]
    );
    carol.ok(&["fsck"]);
    // What was asked for: the header, the state, the lists, the records by their IDs,
    // the index of the pack and parts of the pack. Nothing else, and no folder.
    let asked = server.asked();
    for (path, expected) in asked.iter().zip([
        "/shared.dvn/info/refs?service=dvn-upload-pack",
        "/shared.dvn/FORMAT",
        "/shared.dvn/HEAD",
        "/shared.dvn/states/",
        "/shared.dvn/info/tags",
        "/shared.dvn/forgotten",
        "/shared.dvn/commits/",
    ]) {
        assert!(path.starts_with(expected), "{path} {expected}");
    }
    assert!(asked.iter().all(|path| !path.ends_with('/')));
    assert!(asked.iter().any(|path| path.ends_with(".idx")));
    server.packs();
    // One row changes, and a fetch asks for a small part of the packs.
    ann.commit("big.csv", &second, "second");
    ann.ok(&["push"]);
    let pulled = carol.end(&["pull"]);
    assert_eq!(
        (pulled["merge"].as_str(), pulled["commits"].as_u64()),
        (Some("forward"), Some(1))
    );
    let (asked, all) = (server.packs(), packed(&hub.dir));
    assert!(asked > 0 && asked < all / 10, "{asked} of {all}");
    assert_eq!(carol.read("big.csv"), second);
    // Divergence requires a choice. The fetched commits are ready for a merge.
    carol.commit("notes.csv", "k\n1\n", "Carol adds notes");
    ann.commit("big.csv", &third, "third");
    ann.ok(&["push"]);
    server.asked();
    assert_eq!(carol.failed(&["pull"]).0, "not-fast-forward");
    assert_eq!(carol.end(&["merge", "origin/main"])["merge"], "merged");
    let commits = server.asked();
    let commits = commits.iter().filter(|path| path.contains("/commits/"));
    assert_eq!(commits.count(), 1);
    assert_eq!(carol.read("big.csv"), third);
    assert_eq!(carol.end(&["fetch"])["commits"], 0);
    // A web server takes nothing.
    assert_eq!(carol.failed(&["push"]), ("read-only".into(), 5));
    assert_eq!(
        carol.failed(&["push", "--delete", "origin", "main"]),
        ("read-only".into(), 5)
    );
    carol.ok(&["fsck"]);
    // Branches come and go as with any remote.
    ann.ok(&["switch", "-c", "side"]);
    ann.commit("side.csv", "k\n1\n", "on the side");
    ann.ok(&["push", "-u", "origin", "side"]);
    let fetched = carol.json(&["fetch"]).0;
    assert_eq!(
        (&fetched[0]["name"], &fetched[0]["change"]),
        (&"origin/side".into(), &"new".into())
    );
    ann.ok(&["switch", "main"]);
    ann.ok(&["push", "--delete", "origin", "side"]);
    carol.ok(&["fetch"]);
    assert!(carol.ok(&["branch", "-a"]).contains("origin/side"));
    let pruned = carol.json(&["fetch", "--prune"]).0;
    assert_eq!(pruned[0]["change"], "deleted");
    assert!(!carol.ok(&["branch", "-a"]).contains("origin/side"));
    // Without a folder the clone is named like the repository, and a remote can be
    // named later.
    root.ok(&["clone", &url]);
    assert_eq!(desk(&s, "shared", BOB).read("big.csv"), third);
    let bob = desk(&s, "bob", BOB);
    bob.ok(&["remote", "add", "web", &format!("{url}/")]);
    assert_eq!(bob.end(&["fetch", "web"])["commits"], 3);
    assert!(bob.ok(&["branch", "-a"]).contains("web/main"));
    bob.ok(&["fsck"]);
    // What is no address of a repository at a web server.
    for wrong in [
        "http://ann@127.0.0.1/shared.dvn",
        "http:///shared.dvn",
        "http://127.0.0.1/shared.dvn?x=1",
        "https://127.0.0.1/shared.dvn#main",
    ] {
        assert_eq!(root.failed(&["clone", wrong, "wrong"]).1, 2, "{wrong}");
    }
    assert_eq!(
        root.failed(&["clone", "ftp://127.0.0.1/shared.dvn", "wrong"]),
        ("unsupported".into(), 5)
    );
    assert_eq!(
        root.failed(&["clone", &server.url("nothing.dvn"), "wrong"]),
        ("not-a-repository".into(), 2)
    );
    assert!(!s.0.join("wrong").exists());
}

/// The list of the tags, which a web server gives out in place of the folder: its bytes,
/// who keeps it, and what a list does that is not one.
#[test]
fn the_tags_are_listed_in_a_file() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    let server = Server::start(&s.0);
    let list = |desk: &Desk, db: &str| fs::read_to_string(desk.dir.join(db).join("info/tags")).ok();
    ann.commit("a.csv", "k\n1\n", "first");
    assert_eq!(list(&ann, ".dvn"), None);
    for tag in ["v1", "B2", "a3"] {
        ann.ok(&["tag", tag]);
    }
    // A line for each tag, in the byte order of the names.
    let id = ann.read(".dvn/tags/v1");
    assert_eq!(id.len(), 64);
    let all = format!("{id} B2\n{id} a3\n{id} v1\n");
    assert_eq!(list(&ann, ".dvn"), Some(all.clone()));
    ann.ok(&["tag", "-d", "a3"]);
    let two = format!("{id} B2\n{id} v1\n");
    assert_eq!(list(&ann, ".dvn"), Some(two.clone()));
    // A push writes the list where the tags go.
    ann.ok(&["push", "--tags"]);
    assert_eq!(list(&hub, ""), Some(two.clone()));
    let root = desk(&s, "", BOB);
    let url = server.url("shared.dvn");
    let cloned = root.json(&["clone", &url, "carol"]).0;
    let tags: Vec<&str> = cloned
        .iter()
        .filter(|line| line["type"] == "tag")
        .map(|line| line["name"].as_str().unwrap())
        .collect();
    assert_eq!(tags, ["B2", "v1"]);
    assert_eq!(list(&desk(&s, "carol", BOB), ".dvn"), Some(two.clone()));
    // A repository whose tags an earlier dvn wrote has no list, or an old one.
    fs::remove_file(ann.dir.join(".dvn/info/tags")).unwrap();
    assert_eq!(ann.ok(&["update-server-info"]), "");
    assert_eq!(list(&ann, ".dvn"), Some(two.clone()));
    ann.write(".dvn/info/tags", "old\n");
    let done = ann.end(&["update-server-info"]);
    assert_eq!(
        (&done["done"], &done["tags"]),
        (&"updated".into(), &2.into())
    );
    assert_eq!(list(&ann, ".dvn"), Some(two.clone()));
    // A tag that was written when the program ended is listed with the next change.
    ann.crash(&["tag", "c4"], "tag-listed");
    assert_eq!(ann.read(".dvn/tags/c4"), id);
    assert_eq!(list(&ann, ".dvn"), Some(two.clone()));
    ann.commit("a.csv", "k\n2\n", "second");
    assert_eq!(
        list(&ann, ".dvn"),
        Some(format!("{id} B2\n{id} c4\n{id} v1\n"))
    );
    ann.ok(&["fsck"]);
    // Without tags there is no list.
    hub.ok(&["tag", "-d", "v1"]);
    hub.ok(&["tag", "-d", "B2"]);
    assert_eq!(list(&hub, ""), None);
    let dan = root.json(&["clone", &url, "dan"]).0;
    assert!(dan.iter().all(|line| line["type"] != "tag"));
    // A list that is not as dvn writes it is damage, and nothing is cloned.
    for wrong in [
        "v1\n".to_string(),
        format!("{id} v1"),
        format!("{id} v1\n{id} B2\n"),
        format!("{id} a/b\n"),
        format!("{} v1\n", &id[..63]),
    ] {
        hub.write("info/tags", &wrong);
        assert_eq!(root.failed(&["clone", &url, "eve"]).1, 4, "{wrong:?}");
    }
    assert!(!s.0.join("eve").exists());
}

/// A server that gives no parts, is busy, cuts an answer short, refuses or gives
/// out other bytes than the repository has: the reader ends whole or not at all.
#[test]
fn a_web_server_that_fails_harms_nothing() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    let server = Server::start(&s.0);
    let sw = &server.switches;
    let (first, second) = (big(1), big(2));
    ann.commit("big.csv", &first, "first");
    ann.ok(&["push"]);
    let root = desk(&s, "", BOB);
    let url = server.url("shared.dvn");
    // A server that knows no ranges gives each pack whole, once.
    server.set(&sw.whole, true);
    root.ok(&["clone", &url, "carol"]);
    let carol = desk(&s, "carol", BOB);
    assert_eq!(carol.read("big.csv"), first);
    carol.ok(&["fsck"]);
    let asked = server.asked();
    let packs = asked.iter().filter(|path| path.ends_with(".pack"));
    assert_eq!(packs.count(), 2);
    // Of a pack that comes whole, no more is taken than its index gives it.
    server.set(&sw.long, true);
    let out = root.run(&["clone", &url, "long"]);
    assert_eq!(out.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&out.stderr).contains("is longer than the"));
    assert!(!s.0.join("long").exists());
    server.set(&sw.long, false);
    server.set(&sw.whole, false);
    // A server that is busy is asked again.
    sw.busy.store(2, Ordering::SeqCst);
    root.ok(&["clone", &url, "dan"]);
    let dan = desk(&s, "dan", BOB);
    assert_eq!(dan.read("big.csv"), first);
    sw.busy.store(1000, Ordering::SeqCst);
    assert_eq!(dan.failed(&["fetch"]), ("remote-failed".into(), 5));
    sw.busy.store(0, Ordering::SeqCst);
    // An answer that ends early leaves the repository as it was, and the next fetch
    // brings what the first did not.
    ann.commit("big.csv", &second, "second");
    ann.ok(&["push"]);
    let before = dan.ids();
    server.set(&sw.cut, true);
    assert_eq!(dan.failed(&["fetch"]), ("remote-failed".into(), 5));
    assert_eq!(dan.failed(&["pull"]), ("remote-failed".into(), 5));
    assert_eq!(dan.ids(), before);
    assert_eq!(dan.end(&["status"])["clean"], true);
    dan.ok(&["fsck"]);
    assert_eq!(root.failed(&["clone", &url, "eve"]).1, 5);
    assert!(!s.0.join("eve").exists());
    server.set(&sw.cut, false);
    assert_eq!(dan.end(&["pull"])["commits"], 1);
    assert_eq!(dan.read("big.csv"), second);
    dan.ok(&["gc"]);
    dan.ok(&["fsck"]);
    // A server that gives its files to nobody gives nothing.
    server.set(&sw.refuse, true);
    let out = root.run(&["clone", &url, "eve"]);
    assert_eq!(out.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&out.stderr).contains("answered 403"));
    assert_eq!(dan.failed(&["fetch"]), ("remote-failed".into(), 5));
    server.set(&sw.refuse, false);
    // Other bytes than the repository has are refused, wherever they are.
    for (name, spoiled) in [("pack", "packs"), ("index", "packs"), ("commit", "commits")] {
        let bad = format!("{name}.dvn");
        copy(&hub.dir, &s.0.join(&bad));
        let folder = s.0.join(&bad).join(spoiled);
        match name {
            "pack" => {
                for entry in fs::read_dir(&folder).unwrap().flatten() {
                    if entry.path().extension().is_some_and(|ext| ext == "pack") {
                        spoil(&entry.path())
                    }
                }
            }
            "index" => {
                for entry in fs::read_dir(&folder).unwrap().flatten() {
                    if entry.path().extension().is_some_and(|ext| ext == "idx") {
                        spoil(&entry.path())
                    }
                }
            }
            _ => {
                for entry in fs::read_dir(&folder).unwrap().flatten() {
                    spoil(&entry.path())
                }
            }
        }
        assert_eq!(
            root.failed(&["clone", &server.url(&bad), "eve"]).1,
            4,
            "{name}"
        );
        assert!(!s.0.join("eve").exists());
    }
    // A record that is missing is no damage: the repository there is not whole.
    copy(&hub.dir, &s.0.join("short.dvn"));
    for entry in fs::read_dir(s.0.join("short.dvn/commits"))
        .unwrap()
        .flatten()
    {
        fs::remove_file(entry.path()).unwrap()
    }
    assert_eq!(
        root.failed(&["clone", &server.url("short.dvn"), "eve"]),
        ("remote-failed".into(), 5)
    );
    assert!(!s.0.join("eve").exists());
}

/// A repository with working files is given out as well, from its `.dvn`, and content
/// that it has forgotten comes as forgotten.
#[test]
fn a_working_repository_is_given_out_with_what_it_forgot() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    let server = Server::start(&s.0);
    ann.commit("big.csv", &big(1), "first");
    ann.commit("big.csv", &big(2), "second");
    ann.commit("big.csv", &big(3), "third");
    let first = ann.ids()[2].clone();
    ann.ok(&["forget", "--force", "big.csv"]);
    let root = desk(&s, "", BOB);
    let cloned = root.end(&["clone", &server.url("ann"), "dan"]);
    assert!(cloned["forgotten"].as_u64() >= Some(1));
    let dan = desk(&s, "dan", BOB);
    assert_eq!(dan.read("big.csv"), big(3));
    assert_eq!(dan.ids(), ann.ids());
    assert_eq!(
        dan.failed(&["checkout", &first, "--", "big.csv"]).0,
        "forgotten"
    );
    dan.ok(&["fsck"]);
    // The folder of the history is an address as well.
    root.ok(&["clone", &server.url("ann/.dvn"), "eve"]);
    assert_eq!(desk(&s, "eve", BOB).read("big.csv"), big(3));
    // The shared repository forgets, and a branch that holds the content again gives it
    // out whole: its list of what is forgotten may be older than its branches.
    ann.ok(&["push"]);
    hub.ok(&["forget", "--force", "big.csv"]);
    hub.ok(&["gc"]);
    ann.commit("big.csv", &big(2), "the second again");
    ann.ok(&["push"]);
    root.ok(&["clone", &server.url("shared.dvn"), "fay"]);
    let fay = desk(&s, "fay", BOB);
    assert_eq!(fay.read("big.csv"), big(2));
    assert_eq!(
        fay.failed(&["checkout", &first, "--", "big.csv"]).0,
        "forgotten"
    );
    fay.ok(&["fsck"]);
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

/// Two people share a repository through a web server that starts dvn for each request,
/// as they share one in a folder: clone, fetch, pull, push, what is refused, and force.
#[test]
fn a_web_server_starts_dvn_for_a_push() {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, false);
    let server = Server::with_dvn(&s.0, &[("DVN_HTTP_RECEIVE", "1")]);
    let url = through(&server, &[&ann, &bob]);
    let first = big(1);
    let second = first.replace("\n30000,", "\n30000,0");
    ann.commit("big.csv", &first, "first");
    ann.ok(&["tag", "v1"]);
    let pushed = ann.end(&["push", "--tags"]);
    assert_eq!(
        (
            pushed["change"].as_str(),
            pushed["commits"].as_u64(),
            pushed["tags"].as_u64()
        ),
        (Some("new"), Some(1), Some(1)),
        "{pushed}"
    );
    assert!(pushed["chunks"].as_u64() > Some(1), "{pushed}");
    assert_eq!(hub.ids(), ann.ids());
    assert!(hub.ok(&["tag"]).starts_with("v1 "));
    assert_eq!(ann.end(&["status"])["ahead"], 0);
    hub.ok(&["fsck"]);
    // Only the program was asked, and no file of the repository.
    let only = |service: &str| {
        let asked = server.asked();
        let fine = |path: &String| {
            *path == format!("/shared.dvn/info/refs?service={service}")
                || *path == format!("/shared.dvn/{service}")
        };
        assert!(!asked.is_empty() && asked.iter().all(fine), "{asked:?}")
    };
    only("dvn-receive-pack");
    // Where the dvn there finds no repository, that is what is said, for both ways.
    let missing = url.replace("shared.dvn", "missing.dvn");
    assert_ne!(missing, url);
    ann.ok(&["remote", "add", "gone", &missing]);
    let out = ann.run(&["--json", "push", "gone", "main"]);
    assert_eq!(named(&out), ("not-a-repository".into(), 2));
    let out = ann.run(&["--json", "clone", &missing, "nowhere"]);
    assert_eq!(named(&out), ("not-a-repository".into(), 2));
    ann.ok(&["remote", "remove", "gone"]);
    server.asked();
    let root = desk(&s, "", BOB);
    let cloned = root.end(&["clone", &url, "carol"]);
    assert_eq!(
        (cloned["commits"].as_u64(), cloned["address"].as_str()),
        (Some(1), Some(&url[..]))
    );
    let carol = desk(&s, "carol", BOB);
    assert_eq!(carol.read("big.csv"), first);
    assert!(carol.ok(&["tag"]).starts_with("v1 "));
    assert_eq!(carol.end(&["status"])["upstream"], "origin/main");
    carol.ok(&["fsck"]);
    only("dvn-upload-pack");
    // One row changes, and little travels, to the server and from it.
    server.sent();
    ann.commit("big.csv", &second, "second");
    assert_eq!(ann.end(&["push"])["change"], "forward");
    let (sent, all) = (server.sent(), packed(&hub.dir));
    assert!(sent > 0 && sent < all / 4, "{sent} of {all}");
    let pulled = carol.end(&["pull"]);
    assert_eq!(
        (pulled["merge"].as_str(), pulled["commits"].as_u64()),
        (Some("forward"), Some(1))
    );
    assert_eq!(carol.read("big.csv"), second);
    assert_eq!(carol.end(&["fetch"])["commits"], 0);
    assert_eq!(ann.end(&["push"])["change"], "same");
    bob.ok(&["pull"]);
    assert_eq!(bob.read("big.csv"), second);
    // Commits that are not here are dropped only by force.
    ann.commit("a.csv", "k\nann\n", "ann");
    ann.ok(&["push"]);
    bob.commit("a.csv", "k\nbob\n", "bob");
    assert_eq!(bob.failed(&["push"]), ("not-fast-forward".into(), 3));
    assert_eq!(hub.ids(), ann.ids());
    assert_eq!(bob.end(&["push", "--force"])["change"], "forced");
    assert_eq!(hub.ids(), bob.ids());
    assert_eq!(ann.json(&["fetch"]).0[0]["change"], "forced");
    hub.ok(&["fsck"]);
    // Both have commits of their own. Merge them before pushing.
    carol.commit("notes.csv", "k\n1\n", "Carol adds notes");
    assert_eq!(carol.failed(&["push"]), ("not-fast-forward".into(), 3));
    assert_eq!(carol.failed(&["pull"]).0, "not-fast-forward");
    assert_eq!(carol.end(&["merge", "origin/main"])["merge"], "merged");
    assert_eq!(carol.end(&["push"])["change"], "forward");
    assert_eq!(hub.ids(), carol.ids());
    // A tag that is there with another commit stays, unless by force.
    bob.ok(&["tag", "t1"]);
    assert_eq!(bob.end(&["push", "--tags", "--force"])["tags"], 1);
    carol.ok(&["tag", "t1"]);
    carol.ok(&["switch", "-c", "mine"]);
    assert_eq!(
        carol.failed(&["push", "--tags", "-u", "origin", "mine"]),
        ("tag-exists".into(), 3)
    );
    assert!(!hub.ok(&["branch"]).contains("mine"));
    let forced = carol.end(&["push", "--tags", "--force", "-u", "origin", "mine"]);
    assert_eq!(
        (&forced["tags"], &forced["change"]),
        (&1.into(), &"new".into())
    );
    assert!(hub.ok(&["branch"]).contains("mine"));
    // A branch goes as it came.
    carol.ok(&["switch", "main"]);
    assert_eq!(
        carol.end(&["push", "--delete", "origin", "mine"])["change"],
        "deleted"
    );
    assert!(!hub.ok(&["branch"]).contains("mine"));
    assert_eq!(
        carol.failed(&["push", "--delete", "origin", "mine"]),
        ("unknown-revision".into(), 2)
    );
    // A repository with working files is reached as well, and the branch that its files
    // are on does not move under them.
    root.ok(&["clone", &server.url("carol"), "dan"]);
    let dan = desk(&s, "dan", BOB);
    assert_eq!(dan.ids(), carol.ids());
    dan.commit("a.csv", "k\ndan\n", "dan");
    assert_eq!(dan.failed(&["push"]), ("branch-in-use".into(), 3));
    dan.ok(&["switch", "-c", "side"]);
    assert_eq!(dan.end(&["push", "-u", "origin", "side"])["change"], "new");
    assert!(carol.ok(&["branch"]).contains("side"));
    assert_eq!(carol.end(&["status"])["clean"], true);
    // A repository of another kind exchanges nothing, and what is none is none.
    root.ok(&["init", "--bare", "--profile", "fixed", "other.dvn"]);
    dan.ok(&["remote", "add", "other", &server.url("other.dvn")]);
    assert_eq!(dan.failed(&["fetch", "other"]).0, "other-format");
    assert_eq!(dan.failed(&["push", "other", "side"]).0, "other-format");
    assert_eq!(
        root.failed(&["clone", &server.url("nothing.dvn"), "wrong"]),
        ("not-a-repository".into(), 2)
    );
    for desk in [&hub, &carol, &dan, &ann, &bob] {
        desk.ok(&["gc"]);
        desk.ok(&["fsck"]);
    }
    root.ok(&["clone", &url, "eve"]);
    assert_eq!(desk(&s, "eve", BOB).ids(), hub.ids());
}

/// Who may come in is for the web server to say. A push needs a login that it has
/// checked, the login comes from Git and goes back to it, and it is never shown.
#[test]
fn a_web_server_asks_for_the_login_that_git_keeps() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    // Everybody reads, and nobody was checked: there is no push.
    let server = Server::with_dvn(&s.0, &[]);
    let sw = &server.switches;
    let url = through(&server, &[&ann]);
    ann.commit("a.csv", "k\n1\n", "first");
    let out = with_git(&s, &ann, &["push"], Some(PASSWORD));
    assert_eq!(named(&out), ("read-only".into(), 5));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("a login that its web server has checked")
    );
    assert_eq!(helped(&s), "");
    assert!(hub.ok(&["branch"]).contains("no commits yet"));
    // The web server asks for a login before a push. Without Git, without a login in
    // Git, and with one that the server does not take, nothing is pushed.
    server.set(&sw.login, true);
    let out = ann
        .command(&["--json", "push"])
        .env("PATH", "")
        .output()
        .unwrap();
    assert_eq!(named(&out), ("login-required".into(), 5));
    let said = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        said.contains("401") && said.contains("git was not found"),
        "{said}"
    );
    let out = with_git(&s, &ann, &["push"], None);
    assert_eq!(named(&out), ("login-required".into(), 5));
    assert_eq!(helped(&s), "get");
    let out = with_git(&s, &ann, &["push"], Some("wrong"));
    assert_eq!(named(&out), ("login-refused".into(), 5));
    assert_eq!(helped(&s), "get erase");
    assert!(hub.ok(&["branch"]).contains("no commits yet"));
    // With the login it is pushed, and Git is told to keep the login.
    let out = with_git(&s, &ann, &["push"], Some(PASSWORD));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(helped(&s), "get store");
    assert_eq!(hub.ids(), ann.ids());
    hub.ok(&["fsck"]);
    // Reading needs none here.
    let root = desk(&s, "", BOB);
    let out = with_git(&s, &root, &["clone", &url, "carol"], None);
    assert!(out.status.success());
    assert_eq!(helped(&s), "");
    // A server that asks everybody: no clone without the login, and one with it.
    server.set(&sw.everything, true);
    let out = with_git(&s, &root, &["clone", &url, "dan"], None);
    assert_eq!(named(&out), ("login-required".into(), 5));
    assert_eq!(helped(&s), "get");
    assert!(!s.0.join("dan").exists());
    let out = with_git(&s, &root, &["clone", &url, "dan"], Some(PASSWORD));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(helped(&s), "get store");
    let dan = desk(&s, "dan", BOB);
    assert_eq!(dan.ids(), ann.ids());
    dan.commit("a.csv", "k\n2\n", "second");
    let out = with_git(&s, &dan, &["push"], Some(PASSWORD));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(hub.ids(), dan.ids());
    assert_eq!(helped(&s), "get store");
    // The files alone, behind the same login, are read with it too.
    server.set(&sw.backend, false);
    let out = with_git(&s, &root, &["clone", &url, "eve"], Some(PASSWORD));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(helped(&s), "get store");
    assert_eq!(desk(&s, "eve", BOB).ids(), hub.ids());
    let out = with_git(&s, &root, &["clone", &url, "fay"], Some("wrong"));
    assert_eq!(named(&out), ("login-refused".into(), 5));
    assert_eq!(helped(&s), "get erase");
    assert!(!s.0.join("fay").exists());
    hub.ok(&["fsck"]);
}

/// The program that the web server starts: what it answers to requests that are none,
/// and that no path of a request leads out of the folder that it was given.
#[test]
fn the_program_for_a_web_server_answers_one_request() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("a.csv", "k\n1\n", "first");
    ann.ok(&["tag", "v1"]);
    ann.ok(&["push", "--tags"]);
    ann.commit("a.csv", "k\n2\n", "second");
    ann.ok(&["push"]);
    // The repositories are in a folder below which nothing else is reached.
    let root = s.0.join("shared.dvn");
    fs::create_dir(s.0.join("served")).unwrap();
    copy(&root, &s.0.join("served/inner.dvn"));
    let served = s.0.join("served");
    let ask = |method: &str, path: &str, kind: &str, user: Option<&str>, body: &[u8]| {
        let request = Request {
            method: method.into(),
            path: path.into(),
            kind: kind.into(),
            login: None,
            range: None,
            body: body.to_vec(),
        };
        cgi(&served, &request, user, &[])
    };
    let status = |answer: &[u8]| {
        let text = String::from_utf8_lossy(&answer[..answer.len().min(40)]).to_string();
        text[9..12].to_string()
    };
    let get = |path: &str| ask("GET", path, "", None, &[]);
    let up = "application/x-dvn-upload-pack-request";
    let down = "application/x-dvn-receive-pack-request";
    // What it is for.
    let told = get("/inner.dvn/info/refs?service=dvn-upload-pack");
    assert_eq!(status(&told), "200");
    let text = String::from_utf8_lossy(&told);
    assert!(text.contains("Content-Type: application/x-dvn-upload-pack-advertisement"));
    assert!(told.windows(11).any(|w| w == b"\r\n\r\nDVNP1\ni"), "{text}");
    // No path leads out, to what is hidden, or to what is no repository.
    for wrong in [
        "/../shared.dvn/info/refs?service=dvn-upload-pack",
        "/inner.dvn/../../shared.dvn/info/refs?service=dvn-upload-pack",
        "/./inner.dvn/info/refs?service=dvn-upload-pack",
        "//inner.dvn/info/refs?service=dvn-upload-pack",
        "/inner.dvn/commits/info/refs?service=dvn-upload-pack",
        "/missing.dvn/info/refs?service=dvn-upload-pack",
        "/info/refs?service=dvn-upload-pack",
        "/inner.dvn/HEAD",
        "/inner.dvn",
        "",
    ] {
        assert_eq!(status(&get(wrong)), "404", "{wrong}");
    }
    let outside = format!(
        "/{}/info/refs?service=dvn-upload-pack",
        root.to_str().unwrap().replace('\\', "/")
    );
    assert_eq!(status(&get(&outside)), "404");
    // What is no request of dvn.
    assert_eq!(status(&get("/inner.dvn/info/refs")), "400");
    assert_eq!(
        status(&get("/inner.dvn/info/refs?service=git-upload-pack")),
        "400"
    );
    assert_eq!(status(&get("/inner.dvn/dvn-upload-pack")), "405");
    let wrong = ask(
        "POST",
        "/inner.dvn/info/refs?service=dvn-upload-pack",
        up,
        None,
        &[],
    );
    assert_eq!(status(&wrong), "405");
    assert_eq!(
        status(&ask(
            "POST",
            "/inner.dvn/dvn-upload-pack",
            "text/plain",
            None,
            b"DVNP1\n"
        )),
        "415"
    );
    // A push needs a login that the web server has checked, whatever is asked.
    assert_eq!(
        status(&get("/inner.dvn/info/refs?service=dvn-receive-pack")),
        "403"
    );
    assert_eq!(
        status(&ask(
            "POST",
            "/inner.dvn/dvn-receive-pack",
            down,
            None,
            b"DVNP1\n"
        )),
        "403"
    );
    assert_eq!(
        status(&ask(
            "POST",
            "/missing.dvn/dvn-receive-pack",
            down,
            None,
            b"DVNP1\n"
        )),
        "403"
    );
    let told = ask(
        "GET",
        "/inner.dvn/info/refs?service=dvn-receive-pack",
        "",
        Some(USER),
        &[],
    );
    assert_eq!(status(&told), "200");
    // The variables that only the web server sets: a length, and a root.
    let run = |change: &dyn Fn(&mut Command)| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
        command
            .arg("http-backend")
            .env("DVN_PROJECT_ROOT", &served)
            .env("PATH_INFO", "/inner.dvn/dvn-upload-pack")
            .env("REQUEST_METHOD", "POST")
            .env("CONTENT_TYPE", up)
            .env_remove("CONTENT_LENGTH")
            .env_remove("REMOTE_USER")
            .stdin(Stdio::null());
        change(&mut command);
        let out = command.output().unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    assert!(run(&|_| {}).starts_with("Status: 411 "));
    let long = run(&|command| _ = command.env("CONTENT_LENGTH", "1073741825"));
    assert!(long.starts_with("Status: 413 "), "{long}");
    let lost = run(&|command| _ = command.env_remove("DVN_PROJECT_ROOT"));
    assert!(lost.starts_with("Status: 500 "), "{lost}");
    // What is no message is answered with the error, as a message.
    let odd = ask(
        "POST",
        "/inner.dvn/dvn-upload-pack",
        up,
        None,
        b"GET / HTTP/1.1\r\n",
    );
    assert_eq!(status(&odd), "200");
    assert!(String::from_utf8_lossy(&odd).contains("remote-failed"));
    let odd = ask(
        "POST",
        "/inner.dvn/dvn-upload-pack",
        up,
        None,
        b"DVNP1\nz\0\0\0\0",
    );
    assert!(String::from_utf8_lossy(&odd).contains("remote-failed"));
    let odd = ask(
        "POST",
        "/inner.dvn/dvn-receive-pack",
        down,
        Some(USER),
        b"DVNP1\nx\0\0\0\0",
    );
    assert!(String::from_utf8_lossy(&odd).contains("remote-failed"));
    // Force destroys only what its user has seen: a push that names another commit as
    // the one that the branch was at moves nothing.
    let id = |hex: &str| -> Vec<u8> {
        let digits = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
        (0..32).map(|byte| digits(byte * 2)).collect()
    };
    let old = id(ann.read(".dvn/tags/v1").trim());
    let push = |seen: Option<&[u8]>, force: u8| {
        let mut ask = 4u32.to_le_bytes().to_vec();
        ask.extend(b"main");
        ask.push(1);
        ask.extend(&old);
        ask.push(force);
        ask.extend(0u32.to_le_bytes());
        match seen {
            Some(seen) => {
                ask.push(1);
                ask.extend(seen)
            }
            None => ask.push(0),
        }
        let mut body = b"DVNP1\nP".to_vec();
        body.extend((ask.len() as u32).to_le_bytes());
        body.extend(ask);
        body
    };
    let inner = desk(&s, "served/inner.dvn", BOB);
    let before = inner.ids();
    assert_eq!(before.len(), 2);
    for seen in [None, Some(&[0x99; 32][..]), Some(&old[..])] {
        let answer = ask(
            "POST",
            "/inner.dvn/dvn-receive-pack",
            down,
            Some(USER),
            &push(seen, 1),
        );
        assert_eq!(status(&answer), "200");
        let text = String::from_utf8_lossy(&answer).to_string();
        assert!(text.contains("remote-changed"), "{text}");
        assert_eq!(inner.ids(), before);
    }
    // Without force the program asks for the commits first, as for every push.
    let answer = ask(
        "POST",
        "/inner.dvn/dvn-receive-pack",
        down,
        Some(USER),
        &push(None, 0),
    );
    assert!(answer.windows(11).any(|w| w == b"\r\n\r\nDVNP1\nh"));
    assert_eq!(inner.ids(), before);
    inner.ok(&["fsck"]);
    hub.ok(&["fsck"]);
}

/// A push through a web server that ends at any point, here or in the program that the
/// server started, moves no branch by halves, and the same push again completes it.
#[test]
fn a_push_over_a_web_server_that_is_interrupted_harms_nothing() {
    let open = [("DVN_HTTP_RECEIVE", "1")];
    // Where the program at the server ends, and whether the branch has moved by then.
    let there = [
        ("http-chunks", false),
        ("http-chunks-named", false),
        ("before-head", false),
        ("receive-chunks", false),
        ("receive-records", false),
        ("push-tags", true),
    ];
    // Where the one who pushes ends.
    let here = [("http-push-chunks", false), ("push-noted", true)];
    for (point, moved) in there.into_iter().chain(here) {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, false);
        let server = Server::with_dvn(&s.0, &open);
        through(&server, &[&ann, &bob]);
        ann.commit("big.csv", &big(1), "first");
        ann.ok(&["push"]);
        ann.commit("big.csv", &big(2), "second");
        ann.ok(&["tag", "v2"]);
        let before = hub.ids();
        if here.iter().any(|(name, _)| *name == point) {
            ann.crash(&["push", "--tags"], point)
        } else {
            server.variables(&[open[0], ("DVN_TEST_STOP", point)]);
            if moved {
                // The HTTP retry finishes the committed batch on open.
                ann.ok(&["push", "--tags"]);
                assert!(hub.ok(&["tag"]).contains("v2"));
            } else {
                assert_eq!(
                    ann.failed(&["push", "--tags"]),
                    ("remote-failed".into(), 5),
                    "{point}"
                );
            }
            server.variables(&open)
        }
        assert_eq!(hub.ids() != before, moved, "{point}");
        hub.ok(&["fsck"]);
        ann.ok(&["fsck"]);
        // Whoever comes meanwhile gets a whole history, the old one or the new one.
        bob.ok(&["pull"]);
        assert_eq!(
            bob.read("big.csv"),
            big(if moved { 2 } else { 1 }),
            "{point}"
        );
        bob.ok(&["fsck"]);
        hub.ok(&["gc"]);
        hub.ok(&["fsck"]);
        ann.ok(&["push", "--tags"]);
        assert_eq!(hub.ids(), ann.ids(), "{point}");
        assert!(hub.ok(&["tag"]).contains("v2"), "{point}");
        assert_eq!(ann.end(&["status"])["ahead"], 0, "{point}");
        hub.ok(&["fsck"]);
        bob.ok(&["pull"]);
        assert_eq!(bob.read("big.csv"), big(2), "{point}");
    }
    // The chunks are there from a push that ended, and the next one ends where the
    // branch moves: before that it has not moved, and after it everything is in place.
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    let server = Server::with_dvn(&s.0, &open);
    through(&server, &[&ann]);
    ann.commit("big.csv", &big(1), "first");
    for point in ["receive-records", "before-head"] {
        server.variables(&[open[0], ("DVN_TEST_STOP", point)]);
        assert_eq!(
            ann.failed(&["push"]),
            ("remote-failed".into(), 5),
            "{point}"
        );
        assert!(hub.ok(&["branch"]).contains("no commits yet"), "{point}");
        hub.ok(&["fsck"]);
    }
    // The program ends after the branch has moved, and the request, made again, finds
    // the branch where the push wants it.
    server.variables(&[open[0], ("DVN_TEST_STOP", "after-head")]);
    ann.ok(&["push"]);
    server.variables(&open);
    assert_eq!(ann.end(&["push"])["change"], "same");
    assert_eq!(hub.ids(), ann.ids());
    hub.ok(&["gc"]);
    hub.ok(&["fsck"]);
}
