use super::*;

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
    // The advertisement alone settles an unchanged fetch. There is no
    // second request asking the server to walk the history.
    server.asked();
    assert_eq!(carol.end(&["fetch"])["commits"], 0);
    assert_eq!(
        server.asked(),
        ["/shared.dvn/info/refs?service=dvn-upload-pack"]
    );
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
    // A push that names another commit as the one that the branch
    // was at moves nothing, with or without force.
    let id = |hex: &str| -> Vec<u8> {
        let digits = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
        (0..32).map(|byte| digits(byte * 2)).collect()
    };
    let old = id(ann.read(".dvn/tags/v1").trim());
    let inner = desk(&s, "served/inner.dvn", BOB);
    let before = inner.ids();
    assert_eq!(before.len(), 2);
    for (seen, force) in [
        (None, 1),
        (Some(&[0x99; 32][..]), 1),
        (Some(&old[..]), 1),
        (None, 0),
    ] {
        let answer = ask(
            "POST",
            "/inner.dvn/dvn-receive-pack",
            down,
            Some(USER),
            &push_request(&old, seen, force),
        );
        assert_eq!(status(&answer), "200");
        let text = String::from_utf8_lossy(&answer).to_string();
        assert!(text.contains("remote-changed"), "{text}");
        assert_eq!(inner.ids(), before);
    }
    // A matching advertisement allows the usual history request.
    let current = id(inner.json(&["log"]).0[0]["id"].as_str().unwrap());
    let answer = ask(
        "POST",
        "/inner.dvn/dvn-receive-pack",
        down,
        Some(USER),
        &push_request(&old, Some(&current), 0),
    );
    assert!(answer.windows(11).any(|w| w == b"\r\n\r\nDVNP1\nh"));
    assert_eq!(inner.ids(), before);
    inner.ok(&["fsck"]);
    hub.ok(&["fsck"]);
}

fn push_request(tip: &[u8], seen: Option<&[u8]>, force: u8) -> Vec<u8> {
    let mut ask = 4u32.to_le_bytes().to_vec();
    ask.extend(b"main");
    ask.push(1);
    ask.extend(tip);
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
}

#[test]
fn a_buffered_push_checks_for_an_overlapping_update_under_the_lock() {
    use std::io::{BufRead, BufReader};
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    let server = Server::with_dvn(&s.0, &[("DVN_HTTP_RECEIVE", "1")]);
    through(&server, &[&ann]);
    ann.commit("a", "first", "one");

    // Force against an empty branch. Send enough to spill to disk.
    let mut body = push_request(&[0x11; 32], None, 1);
    body.extend(b"t\0\0\0\0r");
    let size = 2u32 << 20;
    body.extend((size + 1).to_le_bytes());
    body.push(b'T');
    body.resize(body.len() + size as usize, 0);
    body.extend(b".\0\0\0\0");
    let mut child = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .arg("http-backend")
        .env("DVN_PROJECT_ROOT", &s.0)
        .env("PATH_INFO", "/shared.dvn/dvn-receive-pack")
        .env("REQUEST_METHOD", "POST")
        .env("REMOTE_USER", USER)
        .env("CONTENT_TYPE", "application/x-dvn-receive-pack-request")
        .env("CONTENT_LENGTH", body.len().to_string())
        .env("DVN_MEMORY", "32MiB")
        .env("DVN_TEST_STOP", "http-push-buffered")
        .env("DVN_TEST_WAIT", "1")
        // A stale push should be refused before trying to store its records.
        .env("DVN_TEST_IO", "incoming-record")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(&body).unwrap();
    let mut ready = String::new();
    BufReader::new(child.stderr.as_mut().unwrap())
        .read_line(&mut ready)
        .unwrap();
    assert_eq!(ready.trim(), "http-push-buffered");
    ann.ok(&["push"]);
    hub.ok(&["gc"]);
    input.write_all(b"+").unwrap();
    drop(input);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("remote-changed"));
    assert_eq!(hub.ids(), ann.ids());
    assert_eq!(fs::read_dir(hub.dir.join("tmp")).unwrap().count(), 0);
    hub.ok(&["fsck"]);
}
