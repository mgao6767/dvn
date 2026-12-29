use super::*;

#[test]
#[ignore = "capacity fixture writes two exports over 4 GiB; run explicitly on a volume with 12 GiB free"]
fn restores_every_byte_beyond_4gib() {
    use std::io::{Read, Seek, SeekFrom, Write};
    const BOUNDARY: u64 = 1u64 << 32;
    let s = Sandbox::new();
    s.ok(&["init"]);
    let path = s.0.join("large");
    let mut f = fs::File::create_new(&path).unwrap();
    f.set_len(BOUNDARY + 113).unwrap();
    f.seek(SeekFrom::Start(BOUNDARY - 2)).unwrap();
    f.write_all(b"ABCD").unwrap();
    drop(f);
    s.ok(&["add", "--", "large"]);
    s.ok(&["commit", "-a", "-m", "A", "--threads", "4"]);
    let mut f = fs::OpenOptions::new().write(true).open(&path).unwrap();
    f.seek(SeekFrom::Start(BOUNDARY - 2)).unwrap();
    f.write_all(b"WXYZ").unwrap();
    drop(f);
    s.ok(&["commit", "-a", "-m", "B"]);
    s.remove("large");
    for (rev, marker) in [("HEAD~1", b"ABCD"), ("HEAD", b"WXYZ")] {
        s.ok(&["checkout", rev, "--output", "out", "--", "large"]);
        let mut f = fs::File::open(s.0.join("out")).unwrap();
        assert_eq!(f.metadata().unwrap().len(), BOUNDARY + 113);
        let mut buf = vec![0; 1 << 20];
        let mut offset = 0u64;
        loop {
            let n = f.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            for (i, &expected) in marker.iter().enumerate() {
                let at = BOUNDARY - 2 + i as u64;
                if (offset..offset + n as u64).contains(&at) {
                    let k = (at - offset) as usize;
                    assert_eq!(buf[k], expected);
                    buf[k] = 0
                }
            }
            assert!(buf[..n].iter().all(|&b| b == 0));
            offset += n as u64;
        }
        assert_eq!(offset, BOUNDARY + 113);
        drop(f);
        s.remove("out");
    }
    s.ok(&["verify"]);
}

#[test]
fn cdc_insertion_reuses_content_and_recovers_after_gc() {
    let s = Sandbox::new();
    s.ok(&["init", "--profile", "cdc"]);
    let mut x = 42u64;
    let mut bytes = vec![0u8; 4 << 20];
    for word in bytes.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        word.copy_from_slice(&x.to_le_bytes());
    }
    s.write("data", &bytes);
    s.ok(&["add", "--", "data"]);
    s.ok(&["commit", "-a", "-m", "before"]);
    let mut inserted = vec![123];
    inserted.extend_from_slice(&bytes);
    let count = bytes.iter().zip(&inserted).filter(|(a, b)| a != b).count() + 1;
    s.write("data", &inserted);
    let diff = s.ok(&["diff", "--regions", "--bytes", "--json", "--limit", "1"]);
    assert!(diff.contains(&format!("\"positional_bytes_changed\":{count}")));
    let covered: u64 = diff
        .split("\"aligned_reused_bytes\":")
        .nth(1)
        .unwrap()
        .split(',')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    assert!(covered >= 2 << 20, "{diff}");
    s.ok(&["commit", "-a", "-m", "insert"]);
    assert_eq!(
        diff.replace("\"repository_misses\":1", "\"repository_misses\":0"),
        s.ok(&[
            "diff",
            "HEAD~1",
            "HEAD",
            "--regions",
            "--bytes",
            "--json",
            "--limit",
            "1"
        ])
    );
    s.remove("data");
    s.ok(&["gc"]);
    s.ok(&["checkout", "--force", "HEAD~1", "--", "."]);
    assert_eq!(s.read("data"), bytes);
    s.ok(&["checkout", "HEAD", "--output", "out", "--", "data"]);
    assert_eq!(s.read("out"), inserted);
}

#[test]
fn simultaneous_writers_publish_one_changed_snapshot() {
    use std::process::Stdio;
    let s = two_versions();
    s.write("a", &vec![99; 2 * 1024 * 1024]);
    let mut children = Vec::new();
    for message in ["one", "two"] {
        children.push(
            Command::new(env!("CARGO_BIN_EXE_dvn"))
                .args(["commit", "-a", "-m", message])
                .current_dir(&s.0)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    }
    let mut unchanged = 0;
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{:?}", out.stderr);
        unchanged += usize::from(out.stdout.starts_with(b"unchanged "));
    }
    assert_eq!(unchanged, 1);
    assert!(s.ok(&["verify"]).contains("3 commits"));
}

#[test]
fn interrupted_file_addition_and_removal() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("added by checkout", b"A");
    s.ok(&["add", "--", "added by checkout"]);
    s.ok(&["commit", "-a", "-m", "first"]);
    s.ok(&["rm", "--cached", "--", "added by checkout"]);
    s.remove("added by checkout");
    s.write("removed by checkout", b"B");
    s.ok(&["add", "--", "removed by checkout"]);
    s.ok(&["commit", "-a", "-m", "second"]);
    crash(&s, &["checkout", "HEAD~1", "--", "."], "backup-1");
    s.ok(&["recover"]);
    assert!(!s.0.join("added by checkout").exists());
    assert_eq!(s.read("removed by checkout"), b"B");
    crash(&s, &["checkout", "HEAD~1", "--", "."], "after-head");
    s.ok(&["recover"]);
    assert!(!s.0.join("removed by checkout").exists());
    assert_eq!(s.read("added by checkout"), b"A");
}

#[cfg(unix)]
#[test]
fn linked_parent_rejected_during_forced_checkout() {
    let s = Sandbox::new();
    let outside = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("dir")).unwrap();
    s.write("dir/data", b"inside");
    s.ok(&["add", "--", "dir/data"]);
    s.ok(&["commit", "-a", "-m", "inside"]);
    fs::rename(s.0.join("dir"), s.0.join("original")).unwrap();
    outside.write("data", b"outside");
    std::os::unix::fs::symlink(&outside.0, s.0.join("dir")).unwrap();
    assert_eq!(
        s.run(&["checkout", "--force", "HEAD", "--", "."])
            .status
            .code(),
        Some(3)
    );
    assert_eq!(outside.read("data"), b"outside");
}

#[cfg(unix)]
#[test]
fn fsck_never_takes_repair_bytes_through_a_link() {
    let s = Sandbox::new();
    let outside = Sandbox::new();
    s.ok(&["init"]);
    s.write("a", b"original");
    s.ok(&["add", "a"]);
    damage_pack(&s, 1, 8);
    outside.write("a", b"original");
    fs::remove_file(s.0.join("a")).unwrap();
    std::os::unix::fs::symlink(outside.0.join("a"), s.0.join("a")).unwrap();
    assert_eq!(s.run(&["fsck", "--repair"]).status.code(), Some(3));
    assert_eq!(s.run(&["fsck"]).status.code(), Some(4));
    assert_eq!(outside.read("a"), b"original");
}

#[cfg(unix)]
#[test]
fn a_file_is_saved_in_a_linked_folder_but_never_through_a_link() {
    use std::os::unix::fs::symlink;
    let (s, outside) = (two_versions(), Sandbox::new());
    let save = |to: &str| s.run(&["checkout", "HEAD", "--output", to, "--", "a"]);
    symlink(&outside.0, s.0.join("folder")).unwrap();
    assert!(save("folder/out").status.success());
    assert_eq!(outside.read("out"), s.read("a"));
    // Neither a file nor a link is replaced, and nothing is written where the link leads.
    assert_eq!(save("folder/out").status.code(), Some(3));
    symlink(outside.0.join("nowhere"), s.0.join("link")).unwrap();
    assert_eq!(save("link").status.code(), Some(3));
    assert!(!outside.0.join("nowhere").exists());
    // A link is no way into the history, of this repository or another one.
    symlink(s.0.join(".dvn"), s.0.join("own")).unwrap();
    fs::create_dir(outside.0.join(".dvn")).unwrap();
    symlink(outside.0.join(".dvn"), s.0.join("other")).unwrap();
    for to in ["own/out", "other/out"] {
        assert_eq!(save(to).status.code(), Some(2), "{to}");
    }
    assert!(!s.0.join(".dvn/out").exists() && !outside.0.join(".dvn/out").exists());
}

#[cfg(windows)]
#[test]
fn windows_aliases_and_open_writer() {
    use std::os::windows::fs::OpenOptionsExt;
    let s = two_versions();
    assert_eq!(s.run(&["add", "--", "A"]).status.code(), Some(3));
    // A case alias is caught in a parent directory and in a name too long for MAX_PATH.
    let long = ["segment".repeat(30), "segment".repeat(30)].join("/");
    fs::create_dir_all(s.0.join(&long)).unwrap();
    s.write(&format!("{long}/data"), b"deep");
    s.ok(&["add", "--", &format!("{long}/data")]);
    s.ok(&["commit", "-a", "-m", "deep"]);
    for alias in [
        format!("{long}/DATA"),
        format!("{}/data", long.to_uppercase()),
    ] {
        assert_eq!(s.run(&["add", "--", &alias]).status.code(), Some(3));
    }
    let head = s.read(".dvn/HEAD");
    let open = fs::File::options()
        .write(true)
        .share_mode(0)
        .open(s.0.join("a"))
        .unwrap();
    assert!(!s.run(&["commit", "-a", "-m", "locked"]).status.success());
    drop(open);
    assert_eq!(s.read(".dvn/HEAD"), head);
    s.ok(&["verify"]);
}

#[test]
fn compact_sparse_history_survives_every_gc_publication_phase() {
    for point in ["gc-sealed", "before-head", "after-head", "gc-sweep"] {
        let s = Sandbox::new();
        s.ok(&["init"]);
        let mut x = 913u64;
        let mut first = vec![0; 262144];
        for w in first.chunks_mut(8) {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            w.copy_from_slice(&x.to_le_bytes())
        }
        let mut versions = vec![first];
        s.write("rows", &versions[0]);
        s.ok(&["add", "--", "rows"]);
        s.ok(&["commit", "-a", "-m", "v0"]);
        for n in 1..=3 {
            let mut data = versions[n - 1].clone();
            data[n * 1023] ^= 255;
            s.write("rows", &data);
            let result = s.ok(&["commit", "--json", "-a", "-m", &format!("v{n}")]);
            if n <= 2 {
                let size: usize = result
                    .split("\"stored_bytes\":")
                    .nth(1)
                    .unwrap()
                    .split(',')
                    .next()
                    .unwrap()
                    .parse()
                    .unwrap();
                assert!(size < 64, "{result}");
            }
            versions.push(data);
        }
        let history = s.ok(&["log"]);
        let head = s.read(".dvn/HEAD");
        s.remove("rows");
        assert!(s.ok(&["gc", "--dry-run"]).contains("3 fewer packs"));
        crash(&s, &["gc"], point);
        let was_published = matches!(point, "after-head" | "gc-sweep");
        assert_eq!(s.read(".dvn/HEAD") != head, was_published);
        s.ok(&["verify"]);
        s.ok(&["gc"]);
        s.ok(&["verify"]);
        assert_eq!(s.ok(&["log"]), history);
        assert_eq!(fs::read_dir(s.0.join(".dvn/packs")).unwrap().count(), 2);
        for (n, data) in versions.iter().rev().enumerate() {
            let dest = format!("export-{n}");
            s.ok(&[
                "checkout",
                &format!("HEAD~{n}"),
                "--output",
                &dest,
                "--",
                "rows",
            ]);
            assert_eq!(s.read(&dest), *data);
        }
    }
}

#[test]
fn data_and_file_ids_outlive_the_choice_of_chunks() {
    // The same file and tree as dvn 0.6.1 wrote with each profile.
    let file = "e325a1d4bc6d496599d7ffddb2d1b3126e240f4eb01af93d9d6ea45442e5a0fc";
    let data = "0f20058adaa20bdfab43995e874ab2b336228840c6e76fca36d931bf876885db";
    let fixed = "a9ac47c3612437a47f40393e5a0c50ffc040c6ab72d65ade7450120f09cd16e1";
    for profile in ["fixed", "cdc"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        s.write("a.csv", b"id,x\n1,2\n");
        s.ok(&["add", "a.csv"]);
        s.ok(&["commit", "-m", "first"]);
        assert_eq!(index::json(&s, &["log"])[0]["data"], data);
        s.write("a.csv", b"id,x\n1,3\n");
        let edited = index::json(&s, &["diff"]);
        assert_eq!(edited[0]["old_id"], file);
        assert_eq!(
            edited[0]["new_id"],
            "768f49ff2acb03eb9b5ee72b646f0275b7ce5fac2854fd8ee01af5b026f84c00"
        );
        s.ok(&["add", "a.csv"]);
        assert_eq!(index::json(&s, &["diff", "--staged"]), edited);
        s.ok(&["commit", "-m", "second"]);
        s.ok(&["gc"]);
        let log = index::json(&s, &["log"]);
        assert_ne!(log[0]["data"], data);
        assert_eq!(log[1]["data"], data);
        let legacy = (profile == "fixed").then_some(fixed);
        for id in std::iter::once(data).chain(legacy) {
            let rev = format!("data:{id}");
            assert_eq!(
                s.ok(&["checkout", &rev, "--output", "-", "--", "a.csv"]),
                "id,x\n1,2\n"
            );
            assert_eq!(index::json(&s, &["diff", &rev[..13], "HEAD"]), edited);
        }
        if profile == "fixed" {
            s.ok(&["forget", "--force", "--", "a.csv"]);
            let stored = "a544830eb3b8bfd80ce9eb6577661ca78f5c96dd4c9fb132d300f5f29ac51166";
            let path = format!(".dvn/forgotten-{stored}");
            let mut record = s.read(&path);
            let bytes: String = record.iter().map(|b| format!("{b:02x}")).collect();
            let check = "4c7c01a6af91f1de3f1f9247decda4c8e568afe158370c3ce31c4abffe82cec4";
            assert_eq!(
                bytes,
                format!("52445600014400004000000000000000{stored}{file}{check}")
            );
            record[48] ^= 1;
            s.write(&path, &record);
            for command in ["log", "fsck"] {
                assert_eq!(s.run(&[command]).status.code(), Some(4));
            }
            // An older dvn forgot the file without keeping the second ID. The
            // same page is the root of both profiles for so short a file.
            s.remove(&path);
            assert_eq!(index::json(&s, &["log"])[1]["data"], data);
            let diff = index::json(&s, &["diff", &format!("data:{fixed}"), "HEAD"]);
            assert_eq!(diff[0]["old_id"], file);
            assert_eq!(
                index::json(&s, &["diff", &format!("data:{data}"), "HEAD"]),
                diff
            );
        }
        s.ok(&["fsck"]);
    }
}

#[test]
fn hash_workers_and_storage_codecs_preserve_file_ids() {
    let bytes: Vec<u8> = (0..2_000_011u32).map(|n| (n % 241) as u8).collect();
    let mut data = None;
    for profile in ["fixed", "cdc"] {
        let mut expected = None;
        for (storage, threads) in [
            ("raw", "1"),
            ("compact", "1"),
            ("compact", "4"),
            ("raw", "7"),
            ("compact", "64"),
        ] {
            let s = Sandbox::new();
            s.ok(&["init", "--profile", profile, "--storage", storage]);
            s.write("x", &bytes);
            s.ok(&["add", "--", "x"]);
            s.ok(&[
                "commit",
                "--threads",
                threads,
                "--memory",
                "128MiB",
                "-m",
                "identical",
            ]);
            let shown = index::json(&s, &["log", "--memory", "32MiB"]);
            let id = shown[0]["data"].as_str().unwrap();
            assert_eq!(data.get_or_insert_with(|| id.to_string()), id);
            let mut names: Vec<_> = fs::read_dir(s.0.join(".dvn/manifests"))
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            names.sort();
            if let Some(ref previous) = expected {
                assert_eq!(previous, &names)
            } else {
                expected = Some(names)
            }
            s.remove("x");
            s.ok(&["checkout", "--force", "HEAD", "--", "."]);
            assert_eq!(s.read("x"), bytes);
            s.ok(&["verify"]);
        }
    }
}
