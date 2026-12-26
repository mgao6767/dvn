//! A repository that a web server gives out: what is asked of the server, and what a
//! server that fails, or that gives out other bytes, does to the one who reads.
use super::{BOB, Desk, big, desk, shared};
use crate::Sandbox;
use std::{
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};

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
    /// The bytes of packs that went out.
    packs: AtomicU64,
    asked: Mutex<Vec<String>>,
}
/// A web server for the files of one folder, on this machine alone: GET, with a range or
/// without, and nothing else.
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
        let first = lines.next().unwrap_or_default();
        let path = first.split(' ').nth(1).unwrap_or("/").to_string();
        let range = lines.find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("range")
                .then(|| value.trim().to_string())
        });
        switches.asked.lock().unwrap().push(path.clone());
        let mut send = |status: &str, more: &str, said: usize, body: &[u8]| {
            let head = format!("HTTP/1.1 {status}\r\nContent-Length: {said}\r\n{more}\r\n");
            stream.write_all(head.as_bytes()).is_ok() && stream.write_all(body).is_ok()
        };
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
        let file = root.join(path.trim_start_matches('/'));
        let bytes = match !path.contains("..") && file.is_file() {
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
    // Both have commits of their own: the pull merges, and the commits that are here
    // are not asked for again.
    carol.commit("notes.csv", "k\n1\n", "Carol adds notes");
    ann.commit("big.csv", &third, "third");
    ann.ok(&["push"]);
    server.asked();
    let pulled = carol.end(&["pull"]);
    assert_eq!(
        (pulled["merge"].as_str(), pulled["commits"].as_u64()),
        (Some("merged"), Some(1))
    );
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

/// A server that gives no parts, is busy, cuts an answer short, asks for a login or gives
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
    // A server that asks for a login gives nothing, and dvn has none to give.
    server.set(&sw.refuse, true);
    let out = root.run(&["clone", &url, "eve"]);
    assert_eq!(out.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&out.stderr).contains("asks for a login"));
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
