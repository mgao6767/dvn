use super::*;

fn pause_before_head(s: &Sandbox, args: &[&str]) -> std::process::Child {
    pause_command(
        Command::new(env!("CARGO_BIN_EXE_dvn"))
            .current_dir(&s.0)
            .args(args),
        "before-head",
    )
}

#[test]
fn a_paused_rollback_cannot_retire_a_later_checkout() {
    let s = two_versions();
    s.ok(&["rm", "a"]);
    s.ok(&["commit", "-m", "removed"]);
    let head = s.read(".dvn/HEAD");
    let checkout = ["checkout", "HEAD~1", "--", "a"];
    crash(&s, &checkout, "install-0");
    let child = pause_command(
        Command::new(env!("CARGO_BIN_EXE_dvn"))
            .current_dir(&s.0)
            .arg("recover"),
        "withdrawn",
    );
    drop(replace_lock(&s.0));
    s.ok(&["recover"]);
    s.write("b", b"draft");
    crash(&s, &["restore", "--", "b"], "backup-0");
    let journal = s.read(".dvn/transactions/active");
    put_lock_back(&s.0);
    let out = resume(child);
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(s.read(".dvn/transactions/active"), journal);
    s.ok(&["recover"]);
    s.ok(&["recover"]);
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(s.read("b"), b"draft");
    s.ok(&["fsck"]);
}

#[test]
fn an_interrupted_checkout_prevents_another_writers_publication_or_cleanup() {
    for point in ["before-head", "after-head"] {
        let s = two_versions();
        s.write("a", b"draft");
        let child = pause_command(
            Command::new(env!("CARGO_BIN_EXE_dvn"))
                .current_dir(&s.0)
                .args(["branch", "topic"]),
            point,
        );
        let head = s.read(".dvn/HEAD");
        drop(replace_lock(&s.0));
        crash(&s, &["restore", "--", "a"], "before-head");
        let states = tree_of(&s.0.join(".dvn/states"));
        assert_eq!(s.read("a"), b"updated");
        put_lock_back(&s.0);
        let out = resume(child);
        assert_eq!(out.status.code(), Some(3), "{point}: {out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(tree_of(&s.0.join(".dvn/states")), states);
        s.ok(&["recover"]);
        s.ok(&["recover"]);
        assert_eq!(s.read("a"), b"draft");
        s.ok(&["fsck"]);
    }
}

fn prepared_state(s: &Sandbox, before: &std::collections::BTreeMap<String, Vec<u8>>) -> PathBuf {
    let states = s.0.join(".dvn/states");
    let mut after = tree_of(&states);
    after.retain(|name, _| !before.contains_key(name));
    assert_eq!(after.len(), 1);
    states.join(after.into_keys().next().unwrap())
}

#[test]
fn publication_requires_the_exact_prepared_state() {
    for damage in ["collected", "edited"] {
        let s = two_versions();
        s.ok(&["gc"]);
        let head = s.read(".dvn/HEAD");
        let states = s.0.join(".dvn/states");
        let before = tree_of(&states);
        s.write("a", b"draft");
        let child = pause_before_head(&s, &["add", "a"]);
        let candidate = prepared_state(&s, &before);
        if damage == "collected" {
            drop(replace_lock(&s.0));
            s.ok(&["gc"]);
            put_lock_back(&s.0);
            assert!(!candidate.exists());
        } else {
            let mut bytes = fs::read(&candidate).unwrap();
            *bytes.last_mut().unwrap() ^= 1;
            fs::write(candidate, bytes).unwrap();
        }
        let out = resume(child);
        assert_eq!(out.status.code(), Some(4), "{damage}: {out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(s.read("a"), b"draft");
        s.ok(&["fsck"]);
        s.ok(&["gc"]);
        s.ok(&["add", "a"]);
        s.write("a", b"another edit");
        s.ok(&["restore", "--", "a"]);
        assert_eq!(s.read("a"), b"draft");
    }
}

#[test]
fn changed_checkout_records_stop_installation_and_publication() {
    for (point, damage_state) in [
        ("staged-0", false),
        ("before-head", false),
        ("staged-0", true),
    ] {
        let s = two_versions();
        let before = tree_of(&s.0.join(".dvn/states"));
        let head = s.read(".dvn/HEAD");
        s.write("a", b"draft");
        let child = pause_command(
            Command::new(env!("CARGO_BIN_EXE_dvn"))
                .current_dir(&s.0)
                .args(["restore", "--", "a"]),
            point,
        );
        let record = if damage_state {
            prepared_state(&s, &before)
        } else {
            s.0.join(".dvn/transactions/active")
        };
        let original = fs::read(&record).unwrap();
        let mut edited = original.clone();
        *edited.last_mut().unwrap() ^= 1;
        fs::write(&record, &edited).unwrap();
        let out = resume(child);
        assert_eq!(out.status.code(), Some(4), "{point}: {out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        assert_eq!(fs::read(&record).unwrap(), edited);
        if point == "staged-0" {
            assert_eq!(s.read("a"), b"draft");
        }
        fs::write(&record, &original).unwrap();
        s.ok(&["recover"]);
        s.ok(&["recover"]);
        assert_eq!(s.read("a"), b"draft");
        s.ok(&["fsck"]);
    }
}

#[test]
fn a_recovered_checkout_cannot_publish_its_abandoned_state() {
    let s = two_versions();
    let head = s.read(".dvn/HEAD");
    s.write("a", b"draft");
    let child = pause_before_head(&s, &["restore", "--", "a"]);
    assert_eq!(s.read("a"), b"updated");
    drop(replace_lock(&s.0));
    s.ok(&["recover"]);
    assert_eq!(s.read("a"), b"draft");
    put_lock_back(&s.0);
    let out = resume(child);
    assert_eq!(out.status.code(), Some(3), "{out:?}");
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(s.read("a"), b"draft");
    s.ok(&["recover"]);
    s.ok(&["fsck"]);
}

#[test]
fn stale_cleanup_cannot_collect_the_next_writers_published_state() {
    for restore_lock in [false, true] {
        let s = two_versions();
        s.write("a", b"change");
        let child = pause_command(
            Command::new(env!("CARGO_BIN_EXE_dvn"))
                .current_dir(&s.0)
                .args(["add", "a"]),
            "after-head",
        );
        drop(replace_lock(&s.0));
        s.ok(&["commit", "-m", "later"]);
        let head = s.read(".dvn/HEAD");
        if restore_lock {
            // Restoring the original lock cannot make an old generation current.
            put_lock_back(&s.0);
        }
        let out = resume(child);
        assert_eq!(out.status.code(), Some(3), "{out:?}");
        assert_eq!(s.read(".dvn/HEAD"), head);
        s.ok(&["fsck"]);
        s.write("a", b"new edit");
        s.ok(&["restore", "--source", "HEAD", "--", "a"]);
        assert_eq!(s.read("a"), b"change");
    }
}

/// Let another writer claim a name at the exact publication boundary.
/// Close stdin to interrupt the command, or send '+' to let it finish.
fn claim_name(s: &Sandbox, args: &[&str], point: &str, fault: &str, dir: &str) -> PathBuf {
    use std::{
        io::{BufRead, BufReader, Write},
        process::Stdio,
    };

    let mut child = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .current_dir(&s.0)
        .args(args)
        .env("DVN_TEST_STOP", point)
        .env("DVN_TEST_WAIT", "1")
        .env("DVN_TEST_IO", fault)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    BufReader::new(child.stderr.as_mut().unwrap())
        .read_line(&mut ready)
        .unwrap();
    let (stopped, name) = ready
        .trim()
        .split_once(' ')
        .unwrap_or_else(|| panic!("{ready}"));
    assert_eq!(stopped, point);
    let tmp = s.0.join(dir).join(name);
    let before = point == "export-ready";
    let claimed = if before {
        s.0.join("copy")
    } else {
        tmp.clone()
    };
    fs::File::create_new(&claimed)
        .unwrap()
        .write_all(b"independent")
        .unwrap();
    // A worker can publish another record from this batch at the same time.
    child.stdin.take().unwrap().write_all(&[b'+'; 128]).unwrap();
    let out = child.wait_with_output().unwrap();
    let code = if before {
        3
    } else if fault.is_empty() || fault == "exclusive-rename" {
        0
    } else {
        5
    };
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert_eq!(
        fs::read(&claimed).unwrap_or_else(|e| panic!("{point}: {e}")),
        b"independent"
    );
    if before {
        assert!(!tmp.exists());
    }
    claimed
}

#[test]
fn export_leaves_a_reclaimed_name_alone() {
    let check = |fault| {
        let s = two_versions();
        let args = ["checkout", "HEAD", "--output", "copy", "--", "a"];
        claim_name(&s, &args, "export-ready", fault, ".");
        fs::rename(s.0.join("copy"), s.0.join("saved")).unwrap();
        claim_name(&s, &args, "export-renamed", fault, ".");
        assert_eq!(s.read("copy"), b"updated");
        assert_eq!(s.read("saved"), b"independent");
        s.ok(&["verify"]);
    };
    check("");
    // Also exercise publication by hard link on Unix.
    #[cfg(unix)]
    check("exclusive-rename");
}

#[test]
fn repair_leaves_a_reclaimed_name_alone() {
    let s = two_versions();
    let packs = tree_of(&s.0.join(".dvn/packs"));
    damage_pack(&s, 1, 7);
    claim_name(&s, &["fsck", "--repair"], "repair-renamed", "", ".dvn/tmp");
    assert_eq!(tree_of(&s.0.join(".dvn/packs")), packs);
    s.ok(&["verify"]);
}

fn failed_staging(point: &str, fault: &str, dir: &str) {
    let s = two_versions();
    let head = s.read(".dvn/HEAD");
    s.write("a", b"third");
    s.write("b", b"fourth");
    let status = s.ok(&["status", "-s"]);
    let args = ["add", "a", "b"];
    let claimed = claim_name(&s, &args, point, fault, dir);
    assert_eq!(s.read(".dvn/HEAD"), head);
    assert_eq!(s.ok(&["status", "-s"]), status);
    s.ok(&args);
    s.ok(&["commit", "-m", "retry"]);
    s.ok(&["verify"]);
    for (path, expected) in [("a", "third"), ("b", "fourth")] {
        assert_eq!(
            s.ok(&["checkout", "HEAD", "--output", "-", "--", path]),
            expected
        );
    }
    assert_eq!(fs::read(claimed).unwrap(), b"independent");
}

#[test]
fn failed_pack_index_leaves_a_reclaimed_name_alone() {
    failed_staging("pack-renamed", "pack-index", ".dvn/tmp");
}

#[test]
fn failed_record_batch_leaves_a_reclaimed_name_alone() {
    failed_staging("record-renamed", "first-record-sync", ".dvn/manifests");
}

/// Every file below a folder, by its path from there.
fn tree_of(root: &std::path::Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    fn walk(
        root: &std::path::Path,
        at: &std::path::Path,
        all: &mut std::collections::BTreeMap<String, Vec<u8>>,
    ) {
        for entry in fs::read_dir(at).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, all)
            } else {
                let name = path.strip_prefix(root).unwrap().to_str().unwrap();
                all.insert(name.replace('\\', "/"), fs::read(&path).unwrap());
            }
        }
    }
    let mut all = std::collections::BTreeMap::new();
    walk(root, root, &mut all);
    all
}

/// A service that syncs a folder copies its files one by one, in an order of its own, so
/// another computer can have a history that is partly of one moment and partly of a later
/// one. dvn is not made for that. Whatever it finds there, it must not give wrong data
/// for right: a version comes back as it was committed, or with an error.
#[test]
fn a_history_that_was_copied_at_two_moments_gives_no_wrong_data() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let text = |file: &str, version: usize| -> Vec<u8> {
        let line = |n: usize| format!("{file},{n},{}\n", n * (version + 1) % 97);
        let rows = 2_000 + 500 * version;
        format!(
            "file,row,value\n{}",
            (0..rows).map(line).collect::<String>()
        )
        .into_bytes()
    };
    let mut moments = vec![tree_of(&s.0.join(".dvn"))];
    let mut commits = Vec::new();
    for version in 0..5 {
        for file in ["a.csv", "b.csv"] {
            s.write(file, &text(file, version))
        }
        if version == 0 {
            s.ok(&["add", "--", "a.csv", "b.csv"]);
        }
        s.ok(&["commit", "-a", "-m", &format!("version {version}")]);
        let log = s.ok(&["--json", "log", "--limit", "1"]);
        let line: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        commits.push(line["id"].as_str().unwrap().to_string());
        if version == 2 {
            s.ok(&["gc"]);
        }
        moments.push(tree_of(&s.0.join(".dvn")))
    }
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    let (mut right, mut refused, mut whole) = (0, 0, 0);
    for trial in 0..120 {
        let early = next(moments.len() as u64 - 1) as usize;
        let late = early + 1 + next((moments.len() - early - 1) as u64) as usize;
        // More and more of the later moment, so that some copies are nearly whole.
        let share = 1 + trial % 9;
        let other = Sandbox::new();
        let names: std::collections::BTreeSet<&String> =
            moments[early].keys().chain(moments[late].keys()).collect();
        for name in names {
            let from = if next(10) < share as u64 { late } else { early };
            if let Some(bytes) = moments[from].get(name) {
                let path = other.0.join(".dvn").join(name);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, bytes).unwrap()
            }
        }
        for (version, commit) in commits.iter().enumerate() {
            for file in ["a.csv", "b.csv"] {
                let got = other.run(&["checkout", commit, "--output", "-", "--", file]);
                let said = String::from_utf8_lossy(&got.stderr).to_string();
                match got.status.code() {
                    Some(0) => {
                        assert!(
                            got.stdout == text(file, version),
                            "trial {trial}, moments {early} and {late}: {file} of version {version} came back wrong"
                        );
                        right += 1
                    }
                    Some(2..=5) => {
                        assert!(said.contains("error["), "trial {trial}: {said}");
                        refused += 1
                    }
                    code => panic!("trial {trial}, moments {early} and {late}: {code:?}: {said}"),
                }
            }
        }
        let verified = other.run(&["verify"]);
        let code = verified.status.code();
        assert!(matches!(code, Some(0 | 2..=5)), "trial {trial}: {code:?}");
        if code != Some(0) {
            continue;
        }
        // A history that verify finds whole gives every version that its log lists.
        whole += 1;
        let log = other.ok(&["--json", "log"]);
        for line in log.lines() {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            let Some(id) = line["id"].as_str().filter(|_| line["type"] == "commit") else {
                continue;
            };
            let version = commits.iter().position(|commit| commit == id).unwrap();
            for file in ["a.csv", "b.csv"] {
                let got = other.ok(&["checkout", id, "--output", "-", "--", file]);
                assert!(
                    got.as_bytes() == text(file, version),
                    "trial {trial}: verify passed, and {file} of version {version} is wrong"
                )
            }
        }
    }
    // All of these happen, or the test shows nothing.
    assert!(
        right > 100 && refused > 100 && whole > 5,
        "{right} right, {refused} refused, {whole} whole"
    )
}
