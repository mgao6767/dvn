use super::*;

#[test]
fn subdirectory_paths_revision_prefixes_and_format_rejection() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    fs::create_dir(s.0.join("資料")).unwrap();
    s.write("資料/test file", b"");
    let call = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(args)
            .current_dir(s.0.join("資料"))
            .output()
            .unwrap()
    };
    assert_eq!(call(&["init"]).status.code(), Some(3));
    assert!(call(&["add", "--", "test file"]).status.success());
    let done = s.ok(&["commit", "-a", "-m", "empty file"]);
    let tip = done.strip_prefix("committed ").unwrap();
    assert!(
        s.ok(&["status", "--exact", "--json"])
            .contains("\"path\":\"資料/test file\",\"state\":\"unchanged\"")
    );
    let out = call(&["checkout", &tip[..8], "--output", "new", "--", "test file"]);
    assert!(out.status.success(), "{:?}", out.stderr);
    assert_eq!(s.read("資料/new"), b"");
    for path in ["../escape", ".dvn/HEAD", "NUL", "bad:name"] {
        assert_eq!(s.run(&["add", "--", path]).status.code(), Some(2));
    }
    s.write(
        ".dvn/FORMAT",
        b"DVN 2\nrequired=raw,pages\nprofile=gear-262144-v1\n",
    );
    assert_eq!(s.run(&["verify"]).status.code(), Some(4));
}

#[test]
fn cleanup_compares_live_state_and_pack_ids_by_value() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("data", b"original");
    s.ok(&["add", "data"]);
    s.ok(&["commit", "-m", "base"]);
    s.ok(&["gc"]);
    let db = s.0.join(".dvn");
    let head = String::from_utf8(s.read(".dvn/HEAD")).unwrap();
    let mut names = vec![db.join("states").join(&head)];
    for entry in fs::read_dir(db.join("packs")).unwrap() {
        names.push(entry.unwrap().path());
    }
    assert_eq!(names.len(), 3);
    for path in &mut names {
        let name = path.file_name().unwrap().to_str().unwrap();
        let (id, suffix) = name.split_at(head.len());
        let upper = path.with_file_name(format!("{}{suffix}", id.to_ascii_uppercase()));
        fs::rename(&*path, &upper).unwrap();
        // A case-sensitive filesystem needs the canonical name as well.
        if !path.exists() {
            fs::copy(&upper, &*path).unwrap();
        }
        *path = upper;
    }
    s.ok(&["verify"]);
    assert_eq!(s.ok(&["gc", "--dry-run"]), "nothing to remove\n");
    s.ok(&["gc"]);
    for path in &names {
        assert!(path.is_file(), "{}", path.display());
    }
    s.ok(&["verify"]);
    s.write("data", b"edit");
    s.ok(&["restore", "data"]);
    assert_eq!(s.read("data"), b"original");
    // Publication keeps the preceding state. A later sweep can collect it.
    assert!(names[0].is_file());
    s.ok(&["gc"]);
    assert!(!names[0].exists());
    s.ok(&["fsck"]);
}

#[test]
fn diff_and_orphan_gc_contracts() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("x", b"12345");
    s.ok(&["add", "--", "x"]);
    assert!(
        s.ok(&["diff", "--staged", "--json"])
            .contains("\"change\":\"added\"")
    );
    s.ok(&["commit", "-a", "-m", "first"]);
    assert_eq!(s.run(&["diff", "--exit-code"]).status.code(), Some(0));
    s.write("x", b"1x3yy6");
    let out = s.run(&[
        "diff",
        "--bytes",
        "--regions",
        "--json",
        "--limit",
        "1",
        "--exit-code",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let json = String::from_utf8(out.stdout).unwrap();
    for field in [
        "\"positional_bytes_changed\":4",
        "\"positional_ranges\":[[1,2]]",
        "\"positional_ranges_truncated\":true",
        "\"old\":[0,5]",
        "\"byte_edits\":[{\"old\":[1,5],\"new\":[1,6]}]",
        "\"new\":[0,6]",
    ] {
        assert!(json.contains(field), "{json}")
    }
    crash(&s, &["commit", "-a", "-m", "unpublished"], "before-head");
    let before = s.read(".dvn/HEAD");
    let dry = s.ok(&["gc", "--dry-run"]);
    let done = s.ok(&["gc"]);
    assert_eq!(dry.replace("removable", "removed"), done);
    assert_eq!(s.read(".dvn/HEAD"), before);
    assert_eq!(s.ok(&["gc", "--dry-run"]), "nothing to remove\n");
    s.ok(&["verify"]);
    s.write("x", b"12345");
    s.ok(&["commit", "-a", "-m", "noop"]);
}

/// rdv was the name of dvn up to 0.3.0, and its projects keep their history in `.rdv`.
/// The format is the same. Such a project is named as what it is, no second history is
/// started beside it, and it works once the folder has the new name.
#[test]
fn a_project_of_the_earlier_name_is_named_and_works_once_renamed() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    s.write("x", b"12345");
    s.ok(&["add", "x"]);
    s.ok(&["commit", "-a", "-m", "first"]);
    let log = s.ok(&["log"]);
    fs::rename(s.0.join(".dvn"), s.0.join(".rdv")).unwrap();
    fs::create_dir(s.0.join("deeper")).unwrap();
    for args in [&["status"][..], &["log"], &["init"], &["git", "off"]] {
        for folder in [s.0.clone(), s.0.join("deeper")] {
            let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
                .args(args)
                .current_dir(folder)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{args:?}");
            assert!(said.contains("the earlier name of dvn"), "{args:?}: {said}");
            assert!(said.contains("Rename its folder .rdv to .dvn"), "{said}");
        }
    }
    assert!(!s.0.join(".dvn").exists() && !s.0.join("deeper/.dvn").exists());
    fs::rename(s.0.join(".rdv"), s.0.join(".dvn")).unwrap();
    assert_eq!(s.ok(&["log"]), log);
    s.ok(&["verify"]);
}

/// A folder that a service copies to other computers is warned of when a project starts
/// there, and the project starts all the same.
#[test]
fn a_project_in_a_synced_folder_starts_with_a_warning() {
    let s = Sandbox::new();
    let start = |folder: &str, args: &[&str]| {
        let folder = s.0.join(folder);
        fs::create_dir_all(&folder).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(args)
            .current_dir(&folder)
            .output()
            .unwrap();
        assert!(out.status.success() && folder.join(".dvn").is_dir());
        String::from_utf8(out.stderr).unwrap()
    };
    let said = start("Dropbox/paper", &["init"]);
    assert!(said.contains("warning[synced-folder]"), "{said}");
    assert!(said.contains("this folder is in Dropbox"), "{said}");
    let said = start("OneDrive - A University/paper", &["--json", "init"]);
    assert!(
        said.contains("\"type\":\"warning\",\"warning\":\"synced-folder\""),
        "{said}"
    );
    assert!(said.contains("\"command\":\"dvn fsck\""), "{said}");
    // What a service keeps at the top of its folder tells as much as a name.
    fs::create_dir_all(s.0.join("shared/.stfolder")).unwrap();
    let said = start("shared/paper", &["init"]);
    assert!(said.contains("this folder is in Syncthing"), "{said}");
    assert_eq!(start("elsewhere/paper", &["init"]), "");
}

#[test]
fn many_paths_and_cross_file_reuse_after_return_to_earlier_state() {
    let s = Sandbox::new();
    s.ok(&["init", "--profile", "fixed"]);
    let source: Vec<u8> = (0..4 * 262144).map(|i| (i % 251) as u8).collect();
    s.write("source", &source);
    let paths: Vec<_> = (0..100).map(|i| format!("échantillon {i}")).collect();
    let mut add = vec!["add", "--", "source"];
    for (index, path) in paths.iter().enumerate() {
        s.write(path, if index == 0 { &[] } else { &source[..index] });
        add.push(path);
    }
    s.ok(&add);
    s.ok(&["commit", "-a", "-m", "many small files"]);
    let interval = &source[262144..3 * 262144];
    s.write("duplicate", interval);
    s.ok(&["add", "--", "duplicate"]);
    assert!(
        s.ok(&["commit", "-a", "-m", "copy interval"])
            .contains("; 0 bytes stored")
    );
    s.ok(&["rm", "--cached", "--", "duplicate"]);
    assert!(
        s.ok(&["commit", "-a", "-m", "back to initial"])
            .contains("; 0 bytes stored")
    );
    assert!(s.ok(&["diff", "HEAD~2", "HEAD"]).starts_with("identical: "));
    s.remove("duplicate");
    s.remove("source");
    for path in &paths {
        s.remove(path);
    }
    s.ok(&["gc"]);
    s.ok(&["checkout", "--force", "HEAD~1", "--", "."]);
    assert_eq!(s.read("duplicate"), interval);
    assert_eq!(s.read("source"), source);
    for (index, path) in paths.iter().enumerate() {
        assert_eq!(s.read(path), source[..index]);
    }
    s.ok(&["verify"]);
}

#[test]
fn usage_scenario() {
    let s = Sandbox::new();
    let name = "loans sample.dta";
    s.ok(&["init"]);
    s.write(name, b"original");
    s.ok(&["add", "--", name]);
    s.ok(&["commit", "-a", "-m", "Initial loan sample"]);
    s.write(name, b"corrected");
    assert!(s.ok(&["diff"]).contains(name));
    s.ok(&["commit", "-a", "-m", "Correct borrower identifiers"]);
    assert!(s.ok(&["diff", "HEAD~1", "HEAD", "--", name]).contains(name));
    s.ok(&["checkout", "HEAD~1", "--", name]);
    assert_eq!(s.read(name), b"original");
    assert!(s.ok(&["diff", "--staged"]).contains(name));
    s.ok(&["commit", "-a", "-m", "Restore original sample"]);
    s.ok(&["revert", "HEAD"]);
    assert_eq!(s.read(name), b"corrected");
    s.ok(&["verify"]);
    assert!(s.ok(&["log"]).contains("Initial loan sample"));
    s.ok(&["diff", "HEAD~3", "HEAD"]);
    assert!(!s.run(&["diff", "HEAD~4", "HEAD"]).status.success());
}

#[test]
fn recover_both_versions_without_working_data() {
    let s = Sandbox::new();
    let a: Vec<u8> = (0..600_019).map(|i| (i % 251) as u8).collect();
    let mut b = a.clone();
    b[262144] ^= 0xff;
    b.extend(b"tail");
    s.ok(&["init"]);
    s.write("data", &a);
    s.ok(&["add", "--", "data"]);
    s.ok(&["commit", "-a", "-m", "A"]);
    s.write("data", &b);
    s.ok(&["commit", "-a", "-m", "B"]);
    s.remove("data");
    for (rev, dest, expected) in [("HEAD~1", "a", a), ("HEAD", "b", b)] {
        s.ok(&["checkout", rev, "--output", dest, "--", "data"]);
        assert_eq!(s.read(dest), expected);
    }
    assert!(!s.0.join("data").exists());
    s.ok(&["verify"]);
}

#[test]
fn shared_content_noop_and_interrupted_commit() {
    let s = Sandbox::new();
    let data = vec![13; 262144];
    s.ok(&["init"]);
    for name in ["a", "b"] {
        s.write(name, &data);
    }
    s.ok(&["add", "--", "a", "b"]);
    s.ok(&["commit", "-a", "-m", "shared"]);
    let pack = fs::read_dir(s.0.join(".dvn/packs"))
        .unwrap()
        .map(Result::unwrap)
        .find(|e| e.path().extension().is_some_and(|v| v == "pack"))
        .unwrap();
    assert!(pack.metadata().unwrap().len() < 263000);
    let before = s.read(".dvn/HEAD");
    s.ok(&["commit", "-a", "-m", "noop"]);
    assert_eq!(s.read(".dvn/HEAD"), before);
    s.write("b", b"unpublished");
    let interrupted = Command::new(env!("CARGO_BIN_EXE_dvn"))
        .args(["commit", "-a", "-m", "interrupt"])
        .env("DVN_TEST_STOP", "before-head")
        .current_dir(&s.0)
        .output()
        .unwrap();
    assert!(!interrupted.status.success());
    assert_eq!(s.read(".dvn/HEAD"), before);
    s.ok(&["verify"]);
    s.ok(&["checkout", "HEAD", "--output", "old", "--", "b"]);
    assert_eq!(s.read("old"), data);
    s.ok(&["commit", "-a", "-m", "retry"]);
    s.ok(&["verify"]);
}

#[test]
fn every_command_takes_limits() {
    let s = two_versions();
    for args in [
        &["--threads", "2", "--memory", "32", "status", "--exact"][..],
        &["verify", "--memory", "1GiB", "--drive", "hdd"],
        &["diff", "--bytes", "--threads", "1", "HEAD~1", "HEAD"],
        &["checkout", "--memory=64MiB", "HEAD", "--", "."],
        &["checkout", "--memory", "64MiB", "HEAD~1", "--", "."],
        &["--drive", "ssd", "checkout", "--force", "HEAD", "--", "."],
        &["gc", "--memory", "32MiB"],
        &["log", "--threads", "256"],
    ] {
        assert!(s.run(args).status.success(), "{args:?}");
    }
    for args in [
        &["status", "--threads", "0"][..],
        &["status", "--threads", "257"],
        &["status", "--threads", "many"],
        &["status", "--threads"],
        &["status", "--memory", "31"],
        &["status", "--memory", "64KiB"],
        &["status", "--memory", "99999999999999999GiB"],
        &["status", "--drive", "tape"],
        &["--threads", "2"],
    ] {
        assert_eq!(s.run(args).status.code(), Some(2), "{args:?}");
    }
    // Values of other options and paths after -- are not limits.
    s.write("a", b"third");
    s.ok(&["commit", "-a", "-m", "--threads"]);
    assert!(s.ok(&["log"]).contains("--threads"));
    s.write("--memory", b"a file");
    s.ok(&["add", "--threads", "1", "--", "--memory"]);
    assert!(s.ok(&["status"]).contains("--memory"));
    // The environment sets the same limits, and options win over it.
    let with = |name: &str, value: &str, args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
        command.args(args).env(name, value).current_dir(&s.0);
        command.output().unwrap().status.code()
    };
    assert_eq!(with("DVN_THREADS", "3", &["verify"]), Some(0));
    assert_eq!(with("DVN_THREADS", "", &["verify"]), Some(0));
    assert_eq!(with("DVN_THREADS", "x", &["verify"]), Some(2));
    assert_eq!(with("DVN_MEMORY", "1", &["verify"]), Some(2));
    assert_eq!(
        with("DVN_MEMORY", "1", &["verify", "--memory", "64"]),
        Some(0)
    );
    assert_eq!(with("DVN_DRIVE", "tape", &["verify"]), Some(2));
}

#[test]
fn rows_removed_everywhere_cost_little_commit_after_commit() {
    // Every chunk changes in every commit, so no chunk tells the scan how far the content
    // has moved. The old chunks at the place of a new one then include a neighbour that
    // holds none of it, and what those build on must not crowd out what holds it all.
    let s = Sandbox::new();
    s.ok(&["init"]);
    let mut rows = text_rows(110_000);
    let bytes = |rows: &[String]| rows.concat().into_bytes();
    s.write("table", &bytes(&rows));
    s.ok(&["add", "--", "table"]);
    s.ok(&["commit", "-a", "-m", "rows"]);
    let mut versions = vec![bytes(&rows)];
    for round in 0..6 {
        // One row in every 500 goes, which is several in every chunk.
        let mut n = 0;
        rows.retain(|_| {
            n += 1;
            n % 500 != 100 + round * 37
        });
        let data = bytes(&rows);
        s.write("table", &data);
        let before = pack_bytes(&s);
        s.ok(&["commit", "-a", "-m", "fewer rows"]);
        let added = pack_bytes(&s) - before;
        assert!(added < 48 << 10, "commit {round} added {added} bytes");
        versions.push(data);
    }
    exports(&s, &versions);
    s.ok(&["verify"]);
}

#[test]
fn the_command_line_follows_the_usual_rules() {
    let s = two_versions();
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    // Help and the version go to standard output and are no errors.
    for args in [&[][..], &["--help"], &["-h"], &["help"]] {
        let out = s.run(args);
        assert!(out.status.success(), "{args:?}");
        let help = text(&out.stdout);
        assert!(
            help.contains("Usage:") && help.contains("checkout"),
            "{args:?}"
        );
    }
    assert!(s.ok(&["help", "diff"]).contains("--stat"));
    assert!(s.ok(&["gc", "--help"]).contains("--dry-run"));
    assert_eq!(
        s.ok(&["--version"]).trim(),
        concat!("dvn ", env!("CARGO_PKG_VERSION"))
    );
    // What is not understood changes nothing, says what to do and exits with 2.
    let before = s.ok(&["status"]);
    for args in [
        &["frobnicate"][..],
        &["status", "--sideways"],
        &["commit"],
        &["commit", "-a", "-m"],
        &["add"],
        &["rm"],
        &["rm", "--cached"],
        &["checkout"],
        &["checkout", "HEAD", "--"],
        &["checkout", "HEAD", "--output", "out"],
        &["checkout", "HEAD", "--output", "out", "--", "a", "b"],
        &["checkout", "--force", "HEAD", "--output", "out", "--", "a"],
        // A destination after the paths is a path, and no such file is tracked.
        &["checkout", "HEAD", "--", "a", "--output", "out"],
        &["revert"],
        &["diff", "--limit", "few"],
        &["init", "--profile", "round"],
        &["commit", "-a", "-m", "x", "--device", "abacus"],
    ] {
        let out = s.run(args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(!out.stderr.is_empty(), "{args:?}");
    }
    assert!(!s.0.join("out").exists());
    assert_eq!(s.read("a"), b"updated");
    assert_eq!(s.ok(&["status"]), before);
    // Options are written in either of the usual ways.
    s.write("a", b"third");
    s.ok(&["commit", "-a", "--message=in one word"]);
    assert!(s.ok(&["log"]).contains("in one word"));
    s.ok(&["checkout", "HEAD~1", "--output=out", "--", "a"]);
    assert_eq!(s.read("out"), b"updated");
    assert!(
        s.ok(&["diff", "--stat", "--limit=3", "HEAD~1", "HEAD", "--", "a"])
            .contains('a')
    );
}
