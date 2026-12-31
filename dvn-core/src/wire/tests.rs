use super::send::word;
use super::*;
use std::collections::HashMap;

use crate::remote::{Source, Where, place};
use std::fs;

use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
struct Sent(Arc<Mutex<Vec<u8>>>);

impl Write for Sent {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn message(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend((body.len() as u32).to_le_bytes());
    out.extend(body);
    out
}

fn put(out: &mut Vec<u8>, word: &str) {
    out.extend((word.len() as u32).to_le_bytes());
    out.extend(word.as_bytes())
}

#[test]
fn a_push_of_a_lock_refuses_requests_outside_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    Repo::init(root).unwrap();
    let mut repo = Repo::open(root, true).unwrap();
    fs::write(root.join("a"), "draft").unwrap();
    repo.track(&["a".into()], true).unwrap();
    repo.commit("draft").unwrap();
    let draft = repo.state.tip.unwrap();
    let tree = repo.commit_obj(draft).unwrap().tree;
    let file = repo.tree(Some(draft)).unwrap()["a"];
    let chunk = repo.manifest(file).unwrap().chunks[0].0;
    // The draft is from an unrelated branch.
    repo.state.set_head(Some("main".into()), None);
    repo.start_lock().unwrap();
    repo.git_branch(Some("main".into()));
    fs::write(root.join("a"), "revised").unwrap();
    repo.commit("ready").unwrap();
    Repo::init_bare(&root.join("data.dvn"), repo.profile, repo.compact).unwrap();
    repo.remote_add("origin", "data.dvn", root).unwrap();
    let sent = repo.push(None, None, Default::default()).unwrap();
    let ask = PushAsk {
        branch: sent.branch,
        tip: Some(parse(&sent.new.unwrap()).unwrap()),
        force: false,
        tags: vec![],
    };
    for (tag, body) in [
        (HISTORY, history(&[draft], &[])),
        (TREES, tree.to_vec()),
        (FILES, files(&[(file, true)])),
        (CHUNKS, chunk.to_vec()),
    ] {
        let out = Sent::default();
        let mut peer = Session {
            child: None,
            pipe: Pipe::new(std::io::Cursor::new(message(tag, &body)), out.clone()),
            info: Info::default(),
            web: None,
        };
        assert!(peer.push(&repo, &ask).is_err());
        peer.pipe.flush().unwrap();
        // Only the push itself, then either a refusal or the end.
        let bytes = out.0.lock().unwrap();
        assert!(
            matches!(
                bytes.get(message(PUSH, &ask.encode()).len()),
                None | Some(&FAILED)
            ),
            "request {}",
            tag as char
        );
    }
}

#[test]
fn chunk_requests_are_bounded_before_lookup() {
    let dir = tempfile::tempdir().unwrap();
    Repo::init(dir.path()).unwrap();
    let repo = Repo::open(dir.path(), false).unwrap();
    let store = repo.store().unwrap();
    let mut pipe = Pipe::new(std::io::empty(), std::io::sink());
    let body = vec![0; (MANY + 1) * size_of::<Id>()];
    // A request at the limit reaches the empty store. One ID more
    // is a protocol error, even when all the IDs are the same.
    let full = &body[..MANY * size_of::<Id>()];
    let missing = answer(&repo, &store, &mut pipe, CHUNKS, full).unwrap_err();
    assert_eq!(missing.name, "damaged-data");
    let long = answer(&repo, &store, &mut pipe, CHUNKS, &body).unwrap_err();
    assert_eq!(long.name, "remote-failed");
    // Other lists, such as the bases of those chunks, have no such limit.
    assert_eq!(read_ids(&body).unwrap().len(), MANY + 1);
}

#[test]
fn a_chunk_message_keeps_the_decoded_length_separate_from_the_payload() {
    let key = [7; 32];
    let mut body = key.to_vec();
    body.extend([2, 1, 0, 0]);
    for end in 0..body.len() {
        assert_eq!(read_chunk(&body[..end]).unwrap_err().name, "remote-failed");
    }
    body.extend(b"stored");
    assert_eq!(read_chunk(&body).unwrap(), (key, 258, &b"stored"[..]));
}

#[test]
fn the_decoder_borrows_the_ids_in_the_message() {
    let body = [[3; 32], [4; 32], [3; 32]];
    let decoded = read_ids(body.as_flattened()).unwrap();
    assert_eq!(decoded, body);
    assert_eq!(decoded.as_ptr(), body.as_ptr());
}

/// Every message of version 1, byte for byte. docs/protocol.md describes these, and
/// a program of any later version still reads and writes them.
#[test]
fn the_messages_are_pinned() {
    let (a, b, c) = ([0x11; 32], [0x22; 32], [0x33; 32]);
    let info = Info {
        profile: Profile::Gear,
        compact: true,
        bare: true,
        follows_git: false,
        head: Some("main".into()),
        detached: None,
        heads: vec![("main".into(), a), ("side".into(), b)],
        tags: vec![("v1".into(), a)],
    };
    let mut told = vec![2, 1, 1, 0];
    told.extend(0u32.to_le_bytes());
    told.push(1);
    put(&mut told, "main");
    told.extend(2u32.to_le_bytes());
    for (name, id) in [("main", a), ("side", b)] {
        put(&mut told, name);
        told.extend(id)
    }
    told.extend(1u32.to_le_bytes());
    put(&mut told, "v1");
    told.extend(a);
    assert_eq!(info.encode(), told);
    assert_eq!(Info::decode(&told).unwrap().encode(), told);
    // What a later version adds at the end is passed over.
    let mut longer = told.clone();
    longer.extend([7; 9]);
    assert_eq!(Info::decode(&longer).unwrap().encode(), told);

    let detached = Info {
        detached: Some(a),
        ..Default::default()
    };
    let mut encoded = vec![2, 1, 0, 0, 1, 0, 0, 0];
    put(&mut encoded, &format!("detached={}", hex(&a)));
    encoded.extend([0; 9]);
    assert_eq!(detached.encode(), encoded);
    assert_eq!(Info::decode(&encoded).unwrap().detached, Some(a));
    let ambiguous = Info {
        head: Some("main".into()),
        ..detached
    };
    assert!(Info::decode(&ambiguous.encode()).is_err());

    let ask = PushAsk {
        branch: "main".into(),
        tip: Some(c),
        force: false,
        tags: vec![("v1".into(), c)],
    };
    let mut asked = Vec::new();
    put(&mut asked, "main");
    asked.push(1);
    asked.extend(c);
    asked.push(0);
    asked.extend(1u32.to_le_bytes());
    put(&mut asked, "v1");
    asked.extend(c);
    assert_eq!(ask.encode(), asked);
    assert_eq!(PushAsk::decode(&asked).unwrap().encode(), asked);

    let done = Accepted {
        copied: Copied::counted([1, 2, 3, 4, 5]),
        tags: vec!["v1".into()],
    };
    let mut accepted = Vec::new();
    for n in 1u64..=5 {
        accepted.extend(n.to_le_bytes())
    }
    accepted.extend(1u32.to_le_bytes());
    put(&mut accepted, "v1");
    assert_eq!(done.encode(), accepted);
    assert_eq!(Accepted::decode(&accepted).unwrap().encode(), accepted);

    let refused = Error::conflict("the branch main has commits here")
        .named("not-fast-forward")
        .next("bring them", "dvn pull");
    let mut failed = 3u32.to_le_bytes().to_vec();
    put(&mut failed, "not-fast-forward");
    put(&mut failed, "the branch main has commits here");
    failed.extend(1u32.to_le_bytes());
    put(&mut failed, "bring them");
    put(&mut failed, "dvn pull");
    let heard = failure(&failed);
    assert_eq!((heard.code, heard.name), (3, "not-fast-forward"));
    assert_eq!(
        heard.message,
        "the other repository says: the branch main has commits here"
    );
    assert_eq!(heard.next, vec![("bring them", "dvn pull".to_string())]);

    // One of each, as one side writes them.
    let sent = Sent::default();
    let mut pipe = Pipe::new(&MAGIC[..], sent.clone());
    pipe.greet().unwrap();
    let mut history = 1u32.to_le_bytes().to_vec();
    history.extend([a, b].concat());
    let mut file = c.to_vec();
    file.push(1);
    let mut record = vec![b'T'];
    record.extend(b"a tree");
    let mut chunk = c.to_vec();
    chunk.extend(5u32.to_le_bytes());
    chunk.extend(b"bytes");
    let all: [(u8, &[u8]); 16] = [
        (b'o', &[1]),
        (b'i', &told),
        (b'h', &history),
        (b't', &a),
        (b'f', &file),
        (b'r', &record),
        (b'g', &c),
        (b'k', &c),
        (b'q', &b),
        (b'd', &[255]),
        (b'c', &chunk),
        (b'.', &[]),
        (b'p', &asked),
        (b'w', &accepted),
        (b'x', &[]),
        (b'e', &failed),
    ];
    let mut written = MAGIC.to_vec();
    for (tag, body) in &all[..15] {
        pipe.send(*tag, body).unwrap();
        written.extend(message(*tag, body))
    }
    pipe.fail(&refused);
    written.extend(message(all[15].0, all[15].1));
    assert_eq!(*sent.0.lock().unwrap(), written);
    let hex: String = written.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        include_str!("../../tests/fixtures/protocol-v1.hex").trim()
    );
}

/// The two messages that only HTTP has, byte for byte, and how a request ends.
#[test]
fn the_messages_over_http_are_pinned() {
    let (a, b, c) = ([0x11; 32], [0x22; 32], [0x33; 32]);
    let ask = PushAsk {
        branch: "main".into(),
        tip: Some(c),
        force: true,
        tags: Vec::new(),
    };
    let mut pushed = Vec::new();
    put(&mut pushed, "main");
    pushed.push(1);
    pushed.extend(c);
    pushed.push(1);
    pushed.extend(0u32.to_le_bytes());
    let mut seen = pushed.clone();
    seen.push(1);
    seen.extend(a);
    let mut unseen = pushed.clone();
    unseen.push(0);
    for (body, saw) in [(&seen, Some(a)), (&unseen, None)] {
        let info = Info {
            heads: saw.map(|id| ("main".into(), id)).into_iter().collect(),
            ..Default::default()
        };
        assert_eq!(&ask.encode_seen(&info).unwrap(), body);
        let (read, was) = PushAsk::decode_seen(body).unwrap();
        assert_eq!(was.branch, saw);
        assert!(was.tags.is_empty());
        assert_eq!(&read.encode_seen(&info).unwrap(), body);
    }
    assert!(PushAsk::decode_seen(&pushed).is_err());
    let mut depths = a.to_vec();
    depths.push(0);
    depths.extend(b);
    depths.push(3);
    // A request as a client writes it, which the reader takes apart again.
    let sent = Sent::default();
    let mut pipe = Pipe::turns(std::io::empty(), sent.clone());
    let mut written = MAGIC.to_vec();
    pipe.say().unwrap();
    for (tag, body) in [(b'P', &seen), (b'k', &c.to_vec()), (b'D', &depths)] {
        pipe.send(tag, body).unwrap();
        written.extend(message(tag, body))
    }
    pipe.flush().unwrap();
    assert_eq!(*sent.0.lock().unwrap(), written);
    let hex: String = written.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(
        hex,
        include_str!("../../tests/fixtures/protocol-v1-http.hex").trim()
    );
    let mut pipe = Pipe::new(std::io::Cursor::new(written), std::io::sink());
    pipe.hear().unwrap();
    let mut kinds = Vec::new();
    while let Some((tag, _)) = pipe.maybe_next().unwrap() {
        kinds.push(tag)
    }
    assert_eq!(kinds, b"PkD");
    // A request that ends inside a message is none.
    let mut pipe = Pipe::new(&b"k\x20\0\0"[..], std::io::sink());
    assert_eq!(pipe.maybe_next().unwrap_err().name, "remote-failed");
    assert_eq!(
        known(vec![a, b], &[255, 2]).unwrap(),
        HashMap::from([(b, 2)])
    );
    assert!(known(vec![a], &[]).is_err());
}

#[test]
fn a_forced_http_push_names_the_old_tags_in_request_order() {
    let (old, new) = ([1; 32], [2; 32]);
    let info = Info {
        heads: vec![("main".into(), new)],
        tags: vec![("Release".into(), old), ("other".into(), new)],
        ..Default::default()
    };
    let ask = PushAsk {
        branch: "main".into(),
        tip: Some(new),
        force: true,
        tags: vec![("release".into(), new), ("extra".into(), old)],
    };
    let mut expected = ask.encode();
    let start = expected.len();
    expected.extend([2, 1]);
    expected.extend(new);
    expected.push(1);
    expected.extend(old);
    expected.push(0);
    assert_eq!(ask.encode_seen(&info).unwrap(), expected);
    let (_, seen) = PushAsk::decode_seen(&expected).unwrap();
    assert_eq!(seen.branch, Some(new));
    assert_eq!(seen.tags.len(), 1);
    assert_eq!(seen.tags["release"], old);
    for end in start..expected.len() {
        assert!(PushAsk::decode_seen(&expected[..end]).is_err());
    }
    expected.push(0);
    assert!(PushAsk::decode_seen(&expected).is_err());

    // A version 1 client without tag IDs has seen no tag it can replace.
    let mut legacy = ask.encode();
    legacy.push(1);
    legacy.extend(new);
    let (_, seen) = PushAsk::decode_seen(&legacy).unwrap();
    assert_eq!(seen.branch, Some(new));
    assert!(seen.tags.is_empty());
}

/// Whatever the other side sends, it is an error and nothing else.
#[test]
fn what_is_no_message_is_refused() {
    let greet = |theirs: &'static [u8]| Pipe::new(theirs, std::io::sink()).greet();
    assert!(greet(b"DVNP1\n").is_ok());
    for theirs in [&b""[..], b"DVNP2\n", b"Welcome to this machine\n"] {
        assert_eq!(greet(theirs).unwrap_err().name, "remote-failed")
    }
    // A length beyond what a message may have is not waited for.
    let mut long = vec![b'r'];
    long.extend(u32::MAX.to_le_bytes());
    let mut pipe = Pipe::new(std::io::Cursor::new(long), std::io::sink());
    assert_eq!(pipe.next().unwrap_err().name, "remote-failed");
    let mut pipe = Pipe::new(&b"r\x09\0\0\0cut"[..], std::io::sink());
    assert_eq!(pipe.next().unwrap_err().name, "remote-failed");
    assert!(read_ids(&[0; 33]).is_err());
    assert!(Info::decode(&[9, 0, 0, 0]).is_err());
    assert_eq!(failure(b"??").name, "remote-failed");
    // An exit code is one of those that an error of dvn has.
    let mut odd = 0u32.to_le_bytes().to_vec();
    put(&mut odd, "x");
    put(&mut odd, "y");
    odd.extend(0u32.to_le_bytes());
    assert_eq!(failure(&odd).code, 2);
}

#[test]
fn an_address_names_a_folder_or_another_machine() {
    let ssh = |address: &str| match place(address) {
        Ok(Where::Ssh(ssh)) => Some((ssh.host, ssh.port, ssh.path)),
        _ => None,
    };
    let is = |host: &str, port, path: &str| Some((host.to_string(), port, path.to_string()));
    assert_eq!(
        ssh("ssh://host/srv/data.dvn"),
        is("host", None, "/srv/data.dvn")
    );
    assert_eq!(
        ssh("ssh://ann@host.example.org:2222/srv/my%20data"),
        is("ann@host.example.org", Some(2222), "/srv/my data")
    );
    assert_eq!(ssh("ssh://host/~/data"), is("host", None, "~/data"));
    assert_eq!(ssh("host:data/loans"), is("host", None, "data/loans"));
    assert_eq!(ssh("ann@host:/srv/data"), is("ann@host", None, "/srv/data"));
    assert_eq!(ssh("ann@host:~/my data"), is("ann@host", None, "~/my data"));
    // A folder, also with a drive or with a colon further on.
    for folder in [
        "data", "../data", "C:\\data", "C:/data", "./a:b", "/srv/a:b",
    ] {
        assert!(matches!(place(folder), Ok(Where::Folder(_))), "{folder}")
    }
    assert!(matches!(place("file:///srv/data"), Ok(Where::Folder(_))));
    // Nothing that ssh would take for an option, and no other way to another machine.
    for wrong in [
        "ssh://-oProxyCommand=x/srv",
        "-oProxyCommand=x:srv",
        "ssh://host",
        "ssh://host/",
        "ssh://host:port/srv",
        "ssh://ho st/srv",
        "host:",
        "ftp://example.org/data.dvn",
        "https://ann@example.org/data.dvn",
        "https:///data.dvn",
        "https://example.org/data.dvn?x=1",
    ] {
        assert!(place(wrong).is_err(), "{wrong}")
    }
    // What a web server gives out.
    for web in ["https://example.org/data.dvn", "http://127.0.0.1:8080/a/b/"] {
        assert!(matches!(place(web), Ok(Where::Web(_))), "{web}")
    }
    assert_eq!(word("/srv/my data/50%.dvn"), "/srv/my%20data/50%25.dvn");
    assert_eq!(unescaped(&word("C:\\a b\\é")).unwrap(), "C:\\a b\\é");
}

#[test]
fn a_buffered_request_rewinds_on_both_sides_of_the_memory_limit() {
    let limits = Limits {
        memory_mib: 32,
        ..Limits::default()
    };
    let room = limits.ahead() - Incoming::ROOM;
    for len in [0, room, room + 1] {
        let bytes: Vec<_> = (0..len).map(|i| (i % 251) as u8).collect();
        let mut pipe = Pipe::new(std::io::Cursor::new(bytes.clone()), std::io::sink());
        let mut body = pipe.buffer_request(limits, len as u64).unwrap();
        assert_eq!(body.is_rolled(), len > room);
        let mut read = Vec::new();
        body.read_to_end(&mut read).unwrap();
        assert_eq!(read, bytes);
        // Reserving space must never supply missing bytes to the receiver.
        let mut pipe = Pipe::new(std::io::Cursor::new(bytes), std::io::sink());
        assert!(pipe.buffer_request(limits, len as u64 + 1).is_err());
    }
}

#[test]
fn incoming_pages_share_a_bounded_budget_and_spill_by_content_id() {
    let tmp = tempfile::tempdir().unwrap();
    let mut incoming = Incoming::new(tmp.path()).unwrap();
    let file = b"first";
    let page = vec![7; Incoming::ROOM - 2 * 256 - file.len()];
    for _ in 0..3 {
        incoming.put(b'F', file).unwrap();
    }
    incoming.put(b'L', &page).unwrap();
    assert_eq!(incoming.loaded.len(), 2);
    assert_eq!(fs::read_dir(incoming.dir.path()).unwrap().count(), 0);
    let next = b"next";
    incoming.put(b'N', next).unwrap();
    assert_eq!(incoming.loaded.len(), 2);
    let key = crate::format::id(b'N', next);
    assert_eq!(
        crate::format::get(incoming.dir.path(), b'N', key).unwrap(),
        next
    );
}

#[test]
fn overlapping_transfers_have_private_folders() {
    // Keep them all live until the last has opened. Dropping one must
    // leave all later transfers intact.
    let tmp = tempfile::tempdir().unwrap();
    let transfers = crate::parallel::map(16, &[(); 64], |_| Incoming::new(tmp.path()));
    for transfer in transfers {
        let transfer = transfer.unwrap();
        let root = transfer.dir.path().to_owned();
        assert!(root.is_dir());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&root).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        drop(transfer);
        assert!(!root.exists());
    }
}

#[test]
fn a_tree_answer_cannot_mark_a_file_forgotten() {
    let file = [1; 32];
    let reply = [message(FORGOTTEN, &file), message(END, &[])].concat();
    let mut pipe = Pipe::new(std::io::Cursor::new(reply), std::io::sink());
    let tmp = tempfile::tempdir().unwrap();
    let mut far = Far::new(&mut pipe, tmp.path()).unwrap();
    let err = far.trees(&[[2; 32]]).unwrap_err();
    assert_eq!(err.name, "remote-failed");
    assert!(!far.forgotten(&file));
}

#[test]
fn forgotten_files_belong_to_one_complete_file_answer() {
    let (first, second) = ([1; 32], [2; 32]);
    let reply = message(FORGOTTEN, [second, first].as_flattened());
    let complete = [reply.clone(), message(END, &[])].concat();
    for (bytes, files, valid) in [
        (reply, vec![(first, true), (second, true)], false),
        (complete.clone(), vec![(first, true)], false),
        (complete, vec![(first, true), (second, true)], true),
    ] {
        let mut pipe = Pipe::new(std::io::Cursor::new(bytes), std::io::sink());
        let tmp = tempfile::tempdir().unwrap();
        let mut far = Far::new(&mut pipe, tmp.path()).unwrap();
        let dir = far.commits().to_owned();
        assert_eq!(far.files(&files).is_ok(), valid);
        assert_eq!(far.forgotten(&first), valid);
        assert_eq!(far.forgotten(&second), valid);
        drop(far);
        assert!(!dir.exists());
    }
}
