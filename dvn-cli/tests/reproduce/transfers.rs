use super::*;
use crate::http::{Listener, Request, cgi};
use std::{
    io::Write,
    sync::{Arc, atomic::AtomicBool},
};

fn corrected_merge(p: &Folder) -> Vec<(String, &'static str)> {
    p.git(&["switch", "-c", "review"]);
    p.write("data/a.csv", A2);
    p.save("theirs");
    p.git(&["switch", "main"]);
    p.write("data/a.csv", A3);
    p.save("ours");
    assert_eq!(p.run_git(&["merge", "review"]).code, Some(1));
    p.git(&["checkout", "--ours", "--", "dvn.lock"]);
    p.git(&["add", "dvn.lock"]);
    let mut corrections = Vec::new();
    for (text, message) in [(A1, "original"), (PRECIOUS, "try again"), (A1, "withdraw")] {
        p.write("data/a.csv", text);
        p.ok(&["commit", "-m", message]);
        corrections.push((
            p.json(&["log"])[0]["id"].as_str().unwrap().to_string(),
            text,
        ));
    }
    p.record("resolve");
    let commits = history(p);
    assert!(corrections.iter().all(|(id, _)| commits.contains_key(id)));
    corrections
}

fn history(folder: &Folder) -> BTreeMap<String, (Value, Value)> {
    folder
        .json(&["log"])
        .into_iter()
        .filter(|line| line["type"] == "commit")
        .map(|line| {
            (
                line["id"].as_str().unwrap().to_string(),
                (line["parent"].clone(), line["merged"].clone()),
            )
        })
        .collect::<BTreeMap<_, _>>()
}

fn check_corrections(r: &Folder, corrections: Vec<(String, &'static str)>) {
    for (id, text) in corrections {
        assert_eq!(
            r.ok(&["checkout", &id, "--output", "-", "--", "data/a.csv"])
                .out,
            text
        );
    }
}

#[test]
fn interrupted_transfers_keep_every_correction_of_a_git_merge() {
    let w = World::new();
    let p = share(&w);
    p.ok(&["push"]);
    let hub = w.folder("data.dvn");
    let old = hub.read("HEAD");
    let corrections = corrected_merge(&p);
    let expected = history(&p);
    assert_eq!(expected.len(), 7);
    let stop = |folder: &Folder, command: &str, point: &str| {
        let out = folder.with("DVN_TEST_STOP", point).run(&[command]);
        assert_eq!(out.code, Some(86), "{command} at {point}: {}", out.all);
    };
    for point in ["before-head", "after-head"] {
        stop(&p, "push", point);
        assert_eq!(hub.read("HEAD") == old, point == "before-head");
        hub.ok(&["recover"]);
    }
    p.ok(&["push"]);
    hub.ok(&["fsck"]);

    let r = reader(&w);
    r.write("code.py", "print(2)\n");
    r.git(&["add", "code.py"]);
    let index = r.git(&["write-tree"]).out;
    r.write("code.py", "print(3)\n");
    r.write("data/b.csv", B3);
    let unchanged = || {
        assert_eq!(r.git(&["write-tree"]).out, index);
        assert_eq!(r.read("code.py"), "print(3)\n");
        assert_eq!(r.read("data/b.csv"), B3);
        assert!(!r.exists("data/a.csv"));
        assert_eq!(r.read("dvn.lock"), p.read("dvn.lock"));
    };
    for point in ["before-head", "after-head"] {
        stop(&r, "fetch", point);
        r.ok(&["recover"]);
        unchanged();
        if point == "before-head" {
            r.refused(&["log"], "not-held");
        } else {
            assert_eq!(history(&r), expected);
        }
    }
    assert_eq!(r.json(&["fetch"]).pop().unwrap()["bytes"], 0);
    unchanged();
    r.remove("data/b.csv");
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.data(), p.data());
    assert_eq!(history(&r), expected);
    check_corrections(&r, corrections);
    r.ok(&["verify"]);
}

#[test]
fn a_stopped_transfer_keeps_the_previous_state() {
    let w = World::new();
    let p = share(&w);
    p.ok(&["push"]);
    let r = reader(&w);
    for point in ["receive-chunks", "receive-records", "fetch-lock"] {
        let stopped = r.with("DVN_TEST_STOP", point).run(&["fetch"]);
        assert_eq!(stopped.code, Some(86), "{}", stopped.all);
        r.ok(&["recover"]);
        assert!(!r.held("data/a.csv"));
        assert!(!r.exists("data/a.csv"));
    }
    r.ok(&["fetch"]);
    r.ok(&["checkout", "--lock"]);
    assert_eq!(r.read("data/a.csv"), A1);
}

#[test]
fn a_retry_after_a_lost_merge_reply_preserves_the_next_push() {
    let w = World::new();
    let p = share(&w);
    p.ok(&["push"]);
    let hub = w.folder("data.dvn");
    let corrections = corrected_merge(&p);
    let expected = history(&p);
    assert_eq!(expected.len(), 7);
    let index = p.git(&["write-tree"]).out;

    // Chunk uploads also use receive-pack. Cut the connection only once
    // the new tip can be read from the repository behind the server.
    let merge = p.json(&["log"])[0]["id"].clone();
    let remote = hub.clone();
    let root = w.0.clone();
    let lose_reply = Arc::new(AtomicBool::new(true));
    let cut = lose_reply.clone();
    let (lost, reply) = mpsc::channel();
    let server = Listener::start(move |mut stream| {
        let mut pending = Vec::new();
        while let Some(request) = Request::next(&mut stream, &mut pending) {
            assert!(request.login.is_none() && request.range.is_none());
            let response = cgi(&root, &request, Some("ann"), &[]);
            if cut.load(Ordering::SeqCst)
                && request.method == "POST"
                && request.path.ends_with("/dvn-receive-pack")
                && remote.json(&["log"])[0]["id"] == merge
            {
                lost.send(()).unwrap();
                return;
            }
            if stream.write_all(&response).is_err() {
                return;
            }
        }
    });
    let url = server.url("data.dvn");
    p.ok(&["remote", "set-url", "origin", &url]);
    p.refused(&["push"], "remote-failed");
    reply
        .try_recv()
        .expect("the server dropped the merge reply");
    lose_reply.store(false, Ordering::SeqCst);
    assert_eq!(history(&hub), expected);

    let r = reader(&w);
    r.ok(&["remote", "set-url", "origin", &url]);
    r.ok(&["fetch"]);
    r.ok(&["checkout", "--lock"]);
    assert_eq!(history(&r), expected);
    r.write("data/b.csv", B3);
    r.save("co-author");
    r.ok(&["push"]);
    let advanced = history(&r);
    assert_eq!(advanced.len(), 8);
    p.refused(&["push"], "not-fast-forward");
    assert_eq!(history(&hub), advanced);
    assert_eq!(
        hub.ok(&["checkout", "HEAD", "--output", "-", "--", "data/b.csv"])
            .out,
        B3
    );
    p.ok(&["fetch"]);
    assert_eq!(history(&p), expected);
    assert_eq!(p.read("data/b.csv"), B1);
    assert_eq!(p.git(&["write-tree"]).out, index);
    check_corrections(&r, corrections);
    hub.ok(&["fsck"]);
    r.ok(&["verify"]);
}
