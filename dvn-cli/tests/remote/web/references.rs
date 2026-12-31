use super::*;

fn refused_clone(root: &Desk, server: &Server, path: &str) {
    server.refuse_prefix(Some(path));
    let out = root.run(&["clone", &server.url("ann"), "copy"]);
    let error = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(5), "{out:?}");
    assert!(error.contains("403") && error.contains(path), "{error}");
    assert!(!root.dir.join("copy").exists());
    server.refuse_prefix(None);
}

fn tag_detached_commit(ann: &Desk) {
    ann.commit("a", "first", "base");
    ann.ok(&["switch", "--detach", "HEAD"]);
    ann.commit("a", "only the tag", "saved");
    ann.ok(&["tag", "saved"]);
}

#[test]
fn a_proxy_challenge_stops_discovery_and_metadata_requests() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "first", "base");
    let server = Server::start(&s.0);
    let root = desk(&s, "", BOB);
    for path in ["/ann/info/refs?", "/ann/FORMAT", "/ann/.dvn/info/tags"] {
        *server.switches.refuse.lock().unwrap() =
            Some((path.to_owned(), "407 Proxy Authentication Required"));
        let out = root.run(&["clone", &server.url("ann"), "copy"]);
        assert_eq!(out.status.code(), Some(5), "{out:?}");
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(
            error.contains("answered 407") && error.contains(path),
            "{error}"
        );
        let requests = server.asked();
        assert!(requests.last().unwrap().starts_with(path));
        assert_eq!(requests.iter().filter(|p| p.starts_with(path)).count(), 1);
        assert!(!root.dir.join("copy").exists());
    }
}

#[test]
fn a_refused_tag_list_cannot_hide_tag_only_history() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    tag_detached_commit(&ann);
    ann.ok(&["switch", "main"]);
    let server = Server::start(&s.0);
    let root = desk(&s, "", BOB);
    refused_clone(&root, &server, "/ann/.dvn/info/tags");
    root.ok(&["clone", &server.url("ann"), "copy"]);
    let copy = desk(&s, "copy", BOB);
    copy.ok(&["gc"]);
    copy.ok(&["switch", "--detach", "saved"]);
    assert_eq!(copy.read("a"), "only the tag");
}

#[test]
fn a_partial_tag_list_is_not_a_complete_advertisement() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    tag_detached_commit(&ann);
    ann.ok(&["switch", "main"]);
    ann.ok(&["tag", "current"]);
    let server = Server::start(&s.0);
    server.set(&server.switches.partial_tags, true);
    // The first line parses correctly but omits the only name for saved.
    let root = desk(&s, "", BOB);
    let out = root.run(&["clone", &server.url("ann"), "copy"]);
    assert_eq!(out.status.code(), Some(5), "{out:?}");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.contains("206") && error.contains("/info/tags"),
        "{error}"
    );
    assert!(!root.dir.join("copy").exists());
}

#[test]
fn a_refused_forgotten_list_cannot_bring_back_retired_content() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "old", "first");
    ann.commit("a", "current", "second");
    // The decision is durable but gc has yet to remove the old chunks.
    ann.crash(&["forget", "--force", "a"], "forget-listed");
    let server = Server::start(&s.0);
    let root = desk(&s, "", BOB);
    refused_clone(&root, &server, "/ann/.dvn/forgotten");
    root.ok(&["clone", &server.url("ann"), "copy"]);
    let copy = desk(&s, "copy", BOB);
    copy.ok(&["gc"]);
    assert_eq!(
        copy.failed(&["checkout", "HEAD~1", "--", "a"]).0,
        "forgotten"
    );
    assert_eq!(copy.read("a"), "current");
}

#[test]
fn a_refused_state_stops_the_transfer_but_format_discovery_can_fall_back() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "first", "base");
    let server = Server::start(&s.0);
    let root = desk(&s, "", BOB);
    refused_clone(&root, &server, "/ann/.dvn/states/");
    assert_eq!(
        server
            .asked()
            .iter()
            .filter(|p| p.ends_with("/HEAD"))
            .count(),
        1
    );
    // Some hosts answer 403 for the missing bare FORMAT probe.
    server.refuse_prefix(Some("/ann/FORMAT"));
    root.ok(&["clone", &server.url("ann"), "copy"]);
    assert_eq!(root.read("copy/a"), "first");
}

#[test]
fn clone_reads_detached_head_and_tag_only_history_over_http() {
    for smart in [false, true] {
        let s = Sandbox::new();
        let (_, ann, _) = shared(&s, false);
        tag_detached_commit(&ann);
        ann.ok(&["switch", "--detach", "main"]);
        ann.commit("a", "detached", "latest");
        let server = if smart {
            Server::with_dvn(&s.0, &[])
        } else {
            Server::start(&s.0)
        };
        let root = desk(&s, "", BOB);
        let source = server.url("ann");
        root.ok(&["clone", &source, "copy"]);
        let copy = desk(&s, "copy", BOB);
        assert_eq!(copy.read("a"), "detached");
        assert_eq!(copy.ids(), ann.ids());
        copy.ok(&["gc"]);
        copy.ok(&["switch", "--detach", "saved"]);
        assert_eq!(copy.read("a"), "only the tag");
        root.ok(&["clone", "-b", "main", &source, "named"]);
        assert_eq!(root.read("named/a"), "first");
    }
}

#[test]
fn clone_rechecks_the_destination_after_contacting_the_source() {
    for bare in [false, true] {
        let s = Sandbox::new();
        let (_, ann, _) = shared(&s, false);
        ann.commit("data", "original", "first");
        ann.ok(&["push"]);
        let root = desk(&s, "", BOB);
        let path = s.0.clone();
        let target = path.join("copy");
        if bare {
            fs::create_dir(&target).unwrap();
        }
        let server = Listener::start(move |mut stream| {
            let mut pending = Vec::new();
            while let Some(request) = Request::next(&mut stream, &mut pending) {
                let response = cgi(&path, &request, Some(USER), &[]);
                fs::create_dir_all(&target).unwrap();
                fs::write(target.join("mine"), "independent").unwrap();
                if stream.write_all(&response).is_err() {
                    return;
                }
            }
        });
        let url = server.url("shared.dvn");
        let mut args = vec!["clone", &url, "copy"];
        if bare {
            args.push("--bare");
        }
        assert_eq!(root.failed(&args), ("destination-exists".into(), 3));
        assert_eq!(root.read("copy/mine"), "independent");
        assert_eq!(fs::read_dir(s.0.join("copy")).unwrap().count(), 1);
    }
}

#[test]
fn a_damaged_tag_stops_the_http_advertisement() {
    let s = Sandbox::new();
    let (hub, ann, bob) = shared(&s, false);
    let server = Server::with_dvn(&s.0, &[]);
    ann.commit("data", "original", "first");
    ann.ok(&["tag", "release"]);
    ann.ok(&["push", "--tags"]);
    hub.write("tags/release", "");
    let url = server.url("shared.dvn");
    bob.ok(&["remote", "set-url", "origin", &url]);
    assert_eq!(bob.failed(&["fetch"]), ("damaged-data".into(), 4));
    assert!(!bob.ok(&["branch", "-a"]).contains("origin/main"));
}

/// Change one reference after the client has seen the advertisement and
/// sent its chunks, just before the request that would publish the push.
fn during_push(s: &Sandbox, change: impl FnOnce(Desk) + Send + 'static) -> Listener {
    let root = s.0.clone();
    let hub = desk(s, "shared.dvn", BOB);
    let change = Mutex::new(Some((hub, change)));
    Listener::start(move |mut stream| {
        let mut pending = Vec::new();
        while let Some(request) = Request::next(&mut stream, &mut pending) {
            let response = cgi(&root, &request, Some(USER), &[]);
            if request.body.starts_with(b"DVNP1\nc")
                && let Some((hub, change)) = change.lock().unwrap().take()
            {
                change(hub);
            }
            if stream.write_all(&response).is_err() {
                return;
            }
        }
    })
}

#[test]
fn an_ordinary_push_cannot_restore_a_concurrently_deleted_branch() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("a", "one", "base");
    ann.ok(&["push"]);
    ann.ok(&["switch", "-c", "topic"]);
    ann.ok(&["push", "-u", "origin", "topic"]);
    ann.commit("a", "two", "edit");
    let server = during_push(&s, |hub| {
        hub.ok(&["branch", "-D", "topic"]);
    });
    ann.ok(&["remote", "set-url", "origin", &server.url("shared.dvn")]);
    assert_eq!(ann.failed(&["push"]), ("remote-changed".into(), 3));
    assert!(!hub.ok(&["branch"]).contains("topic"));
    assert_eq!(ann.end(&["status"])["ahead"], 1);
    hub.ok(&["fsck"]);
    // A fresh advertisement lets the sender deliberately recreate it.
    assert_eq!(ann.end(&["push"])["change"], "new");
    assert!(hub.ok(&["branch"]).contains("topic"));
}

#[test]
fn a_forced_push_checks_each_tag_again_before_publishing() {
    // The other writer creates, replaces or removes the tag.
    for (existing, present) in [(false, true), (true, true), (true, false)] {
        let s = Sandbox::new();
        let (hub, ann, _) = shared(&s, false);
        ann.commit("a", "one", "base");
        ann.commit("a", "two", "published");
        ann.ok(&["push"]);
        if existing {
            hub.ok(&["tag", "Release", "HEAD~1"]);
        }
        let before = hub.ids();
        ann.commit("a", "three", "correction");
        ann.ok(&["tag", "release"]);
        ann.ok(&["tag", "another"]);
        let server = during_push(&s, move |hub| {
            if existing {
                hub.ok(&["tag", "-d", "Release"]);
            }
            if present {
                hub.ok(&["tag", "Release"]);
            }
        });
        ann.ok(&["remote", "set-url", "origin", &server.url("shared.dvn")]);
        let args = ["push", "--force", "--tags"];
        assert_eq!(ann.failed(&args), ("remote-changed".into(), 3));
        assert_eq!(hub.ids(), before);
        if present {
            assert!(hub.read("tags/Release").starts_with(&before[0]));
        } else {
            assert!(hub.ok(&["tag"]).starts_with("no tags yet"));
        }
        assert!(!hub.dir.join("tags/another").exists());
        assert_eq!(ann.end(&["status"])["ahead"], 1);
        hub.ok(&["fsck"]);
        // Now the sender has seen the competing tag. Keep its spelling.
        assert_eq!(ann.end(&args)["tags"], 2);
        let name = if present {
            "tags/Release"
        } else {
            "tags/release"
        };
        assert_eq!(hub.read(name), ann.read(".dvn/tags/release"));
        assert_eq!(hub.read("tags/another"), ann.read(".dvn/tags/another"));
        assert_eq!(hub.ids(), ann.ids());
        hub.ok(&["fsck"]);
    }
}

#[test]
fn a_repeated_forced_tag_update_accepts_the_already_published_value() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    ann.commit("a", "one", "base");
    ann.commit("a", "two", "published");
    ann.ok(&["push"]);
    hub.ok(&["tag", "release", "HEAD~1"]);
    ann.ok(&["tag", "release"]);
    // The retry sends the original advertisement again, after recovery
    // has already finished the change to the loose tag.
    let server = Server::with_dvn(
        &s.0,
        &[("DVN_HTTP_RECEIVE", "1"), ("DVN_TEST_STOP", "push-tags")],
    );
    through(&server, &[&ann]);
    ann.ok(&["push", "--force", "--tags"]);
    assert_eq!(hub.read("tags/release"), ann.read(".dvn/tags/release"));
    assert_eq!(hub.ids(), ann.ids());
    hub.ok(&["fsck"]);
}
