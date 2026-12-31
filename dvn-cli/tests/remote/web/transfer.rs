use super::*;

/// Keep the client's system temporary files inside this test, even on exit(86).
fn stop_client(desk: &Desk, args: &[&str], point: &str) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let out = desk
        .command(args)
        .env("TMP", tmp.path())
        .env("TEMP", tmp.path())
        .env("TMPDIR", tmp.path())
        .env("DVN_TEST_STOP", point)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(86),
        "{point}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    tmp
}

fn incoming_records(desk: &Desk) -> PathBuf {
    let mut entries = fs::read_dir(desk.dir.join(".dvn/tmp")).unwrap();
    let dir = entries.next().unwrap().unwrap();
    assert!(dir.file_name().to_str().unwrap().starts_with("incoming-"));
    assert!(dir.file_type().unwrap().is_dir());
    assert!(entries.next().is_none());
    for record in fs::read_dir(dir.path()).unwrap() {
        let record = record.unwrap();
        assert!(record.file_type().unwrap().is_file());
        let name = record.file_name().into_string().unwrap();
        assert_eq!(name.len(), 64);
        assert!(name.bytes().all(|c| c.is_ascii_hexdigit()));
    }
    dir.path()
}

#[test]
fn gc_recovers_interrupted_incoming_records() {
    let s = Sandbox::new();
    let (_, ann, bob) = shared(&s, true);
    ann.commit("a.csv", "x\r\n1\r\n", "first");
    ann.ok(&["push"]);
    for point in [
        "incoming-created",
        "incoming-record",
        "incoming-cached",
        "receive-chunks",
        // A fetch stops once. An HTTP push can retry after each
        // durable rename and finish the remaining records on its own.
        "record-renamed",
        "receive-records",
    ] {
        let tmp = stop_client(&bob, &["fetch"], point);
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0, "{point}");
        let dir = incoming_records(&bob);
        let count = || fs::read_dir(&dir).unwrap().count();
        let records = count();
        assert_eq!(records == 0, point == "incoming-created");
        if point == "receive-chunks" {
            // Only the commit and tree need temporary files.
            assert_eq!(records, 2);
        }
        bob.ok(&["gc", "--dry-run"]);
        assert_eq!(count(), records);
        // An unknown file keeps even the recognised records safe.
        let keep = dir.join("notes");
        fs::write(&keep, b"mine").unwrap();
        bob.ok(&["gc"]);
        assert_eq!(fs::read(&keep).unwrap(), b"mine");
        assert_eq!(count(), records + 1);
        fs::remove_file(keep).unwrap();
        if records > 0 {
            bob.crash(&["gc"], "gc-sweep");
        }
        bob.ok(&["gc"]);
        assert!(!dir.exists());
        bob.ok(&["fsck"]);
    }
    bob.ok(&["pull"]);
    assert_eq!(bob.read("a.csv"), "x\r\n1\r\n");
    assert_eq!(bob.ids(), ann.ids());
    assert_eq!(fs::read_dir(bob.dir.join(".dvn/tmp")).unwrap().count(), 0);
    bob.ok(&["fsck"]);
}

#[test]
fn a_tag_that_names_a_remote_branch_is_refused_before_sending_data() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    let server = Server::with_dvn(&s.0, &[("DVN_HTTP_RECEIVE", "1")]);
    through(&server, &[&ann]);
    ann.commit("a.csv", "x\n1\n", "first");
    ann.ok(&["push"]);
    hub.ok(&["branch", "review"]);
    let before = hub.ids();
    ann.commit("a.csv", "x\n2\n", "second");
    ann.ok(&["tag", "Review"]);
    server.asked();
    let refused = ann.failed(&["push", "--force", "--tags"]);
    assert_eq!(refused, ("name-taken".into(), 3));
    assert_eq!(hub.ids(), before);
    assert_eq!(ann.end(&["status"])["ahead"], 1);
    assert_eq!(
        server.asked(),
        ["/shared.dvn/info/refs?service=dvn-receive-pack"]
    );
    hub.ok(&["fsck"]);
}

#[test]
fn an_unchanged_push_needs_only_the_advertisement() {
    let s = Sandbox::new();
    let (hub, ann, _) = shared(&s, false);
    let server = Server::with_dvn(&s.0, &[("DVN_HTTP_RECEIVE", "1")]);
    through(&server, &[&ann]);
    ann.commit("data.csv", "x\n1\n", "first");
    ann.ok(&["switch", "-c", "lab"]);
    ann.ok(&["push", "origin", "lab"]);
    server.asked();
    // No remote update, but the local upstream still changes.
    let same = ann.end(&["push", "-u", "origin", "lab"]);
    assert_eq!(same["change"], "same");
    assert_eq!(same["follows"], true);
    assert_eq!(ann.end(&["status"])["upstream"], "origin/lab");
    let advertisement = ["/shared.dvn/info/refs?service=dvn-receive-pack"];
    assert_eq!(server.asked(), advertisement);

    // A tag can need an update even when the tip stays put.
    ann.ok(&["tag", "first"]);
    assert_eq!(ann.end(&["push", "--tags"])["tags"], 1);
    assert!(hub.ok(&["tag"]).starts_with("first "));
    server.asked();
    let again = ann.end(&["push", "--tags"]);
    assert_eq!(again["tags"], 0);
    assert_eq!(again["commits"], 0);
    assert_eq!(server.asked(), advertisement);
    hub.ok(&["fsck"]);
}

#[test]
fn repair_from_a_web_server_asks_only_for_what_is_missing() {
    for smart in [false, true] {
        let s = Sandbox::new();
        let (hub, ann, bob) = shared(&s, false);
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
        let (pack, original) = super::super::damage(&db);
        hub.ok(&["tag", "unrelated"]);
        hub.write("tags/unrelated", "");
        hub.write("info/tags", "incomplete");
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
        assert_eq!(bob.failed(&["fetch"]).0, "damaged-data");
    }
}

#[test]
fn a_pack_range_must_match_its_index_and_body() {
    let s = Sandbox::new();
    let (_, ann, _) = shared(&s, false);
    ann.commit("a", "bytes", "base");
    let server = Server::start(&s.0);
    let root = desk(&s, "", BOB);
    let url = server.url("ann");
    let sw = &server.switches;
    *sw.range_total.lock().unwrap() = Some("1".into());
    assert_eq!(root.failed(&["clone", &url, "wrong"]).0, "remote-failed");
    // A server can omit the total length but must still send the exact range.
    *sw.range_total.lock().unwrap() = Some("*".into());
    server.set(&sw.long, true);
    assert_eq!(root.failed(&["clone", &url, "long"]).0, "remote-failed");
    server.set(&sw.long, false);
    root.ok(&["clone", &url, "copy"]);
    assert_eq!(root.read("copy/a"), "bytes");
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
    // With no ranges, the complete pack is open when the process exits.
    // Check the repository's temporary files before reopening it for the retry.
    server.set(&sw.whole, true);
    let tmp = stop_client(&dan, &["fetch"], "http-whole-pack");
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);
    let records = incoming_records(&dan);
    dan.ok(&["gc"]);
    assert!(!records.exists());
    assert_eq!(dan.ids(), before);
    assert_eq!(dan.end(&["pull"])["commits"], 1);
    assert_eq!(dan.read("big.csv"), second);
    server.set(&sw.whole, false);
    dan.ok(&["gc"]);
    dan.ok(&["fsck"]);
    // A server that gives its files to nobody gives nothing.
    server.refuse_prefix(Some("/"));
    let out = root.run(&["clone", &url, "eve"]);
    assert_eq!(out.status.code(), Some(5));
    assert!(String::from_utf8_lossy(&out.stderr).contains("answered 403"));
    assert_eq!(dan.failed(&["fetch"]), ("remote-failed".into(), 5));
    server.refuse_prefix(None);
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

/// A push through a web server that ends at any point, here or in the program that the
/// server started, moves no branch by halves, and the same push again completes it.
#[test]
fn a_push_over_a_web_server_that_is_interrupted_harms_nothing() {
    let open = [("DVN_HTTP_RECEIVE", "1")];
    // Where the program at the server ends, and whether the branch has moved by then.
    let there = [
        ("http-push-buffered", false),
        ("incoming-record", false),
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
            let tmp = stop_client(&ann, &["push", "--tags"], point);
            assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0, "{point}");
        } else {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().to_str().unwrap();
            server.variables(&[
                open[0],
                ("DVN_TEST_STOP", point),
                ("TMP", path),
                ("TEMP", path),
                ("TMPDIR", path),
            ]);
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
            server.variables(&open);
            assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0, "{point}");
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
        assert_eq!(
            fs::read_dir(hub.dir.join("tmp")).unwrap().count(),
            0,
            "{point}"
        );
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
