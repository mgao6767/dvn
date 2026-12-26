//! What other programs use of the library: rows as data, watches, opening, and commits of
//! chosen files.
use super::{Sandbox, numbers, packed_rds, sas, sas_char, stata};
use dvn_core::{
    DiffItem, DiffOptions, ErrorKind, Limits, OpenOptions, Profile, Repo, RowDiff, ShowItem,
    ShowOptions, Watch, diff_files, diff_files_items, show_file, show_file_items,
};
use serde_json::{Value, json};
use std::{fs, ops::ControlFlow, path::Path, time::Duration};

fn value(value: &dvn_core::Value) -> Value {
    match value {
        dvn_core::Value::Missing => Value::Null,
        dvn_core::Value::Text(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => text.into(),
            Err(_) => "base64".into(),
        },
        dvn_core::Value::NotRead(why) => json!({ "not_read": why }),
        _ => unreachable!(),
    }
}
fn values(row: &dvn_core::Row) -> Value {
    row.values.iter().map(value).collect()
}
/// Lines of JSON, without how they name rows and without base64.
fn lines(out: &[u8]) -> Vec<Value> {
    fn plain(v: &mut Value) {
        match v {
            Value::Object(o) if o.contains_key("base64") => *v = "base64".into(),
            Value::Array(all) => all.iter_mut().for_each(plain),
            _ => {}
        }
    }
    let text = std::str::from_utf8(out).unwrap();
    let mut all: Vec<Value> = text
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    for line in &mut all {
        let line = line.as_object_mut().unwrap();
        ["old", "new", "values"]
            .iter()
            .for_each(|side| line.get_mut(*side).into_iter().for_each(plain))
    }
    all
}
fn same_row(row: &RowDiff, line: &Value) {
    assert_eq!(line["n"], row.n);
    assert_eq!(line["change"], row.change.name());
    for (side, held) in [("old", &row.old), ("new", &row.new)] {
        let place = match &line[format!("{side}_line")] {
            Value::Null => &line[format!("{side}_row")],
            place => place,
        };
        assert_eq!(*place, json!(held.as_ref().map(|r| r.number)));
        assert_eq!(line[side], held.as_ref().map_or(Value::Null, values));
    }
    assert_eq!(line["irregular"] == true, row.irregular);
    let differs = line.get("differs").cloned().unwrap_or(json!([]));
    assert_eq!(differs, json!(row.differs));
    assert_eq!(line.get("line_break").is_some(), row.line_break.is_some());
}
#[test]
fn the_library_reports_the_same_ids_for_both_profiles() {
    let mut random = super::Random(1778);
    let bytes: Vec<_> = (0..2_100_013).map(|_| random.next(256) as u8).collect();
    let sizes = [
        0,
        1,
        65535,
        65536,
        65537,
        262143,
        262144,
        262145,
        1048575,
        1048576,
        1048577,
        bytes.len() - 1,
    ];
    let mut expected = None;
    for profile in ["cdc", "fixed"] {
        let s = Sandbox::new();
        s.ok(&["init", "--profile", profile]);
        for n in sizes {
            fs::write(s.0.join(format!("{n}.bin")), &bytes[..n]).unwrap();
        }
        s.ok(&["add", "."]);
        s.ok(&["commit", "-m", "first"]);
        for n in sizes {
            fs::write(s.0.join(format!("{n}.bin")), &bytes[..=n]).unwrap();
        }
        let repo = Repo::open(&s.0, false).unwrap();
        let commit = repo.log(None, &[]).unwrap().commits.remove(0);
        assert_eq!(commit.data_profile, dvn_core::Profile::Gear);
        let data = commit.data;
        let mut ids = Vec::new();
        repo.diff_items(&[], &[], &DiffOptions::default(), |item| {
            if let DiffItem::File(file) = item {
                assert_eq!(file.old_id_profile, Some(dvn_core::Profile::Gear));
                assert_eq!(file.new_id_profile, Some(dvn_core::Profile::Gear));
                ids.push((file.path, file.old_id.unwrap(), file.new_id.unwrap()));
            }
            ControlFlow::Continue(())
        })
        .unwrap();
        assert_eq!(ids.len(), sizes.len());
        let got = (data, ids);
        assert_eq!(expected.get_or_insert_with(|| got.clone()), &got);
    }
}

#[test]
fn rows_as_data_are_the_rows_of_the_lines() {
    let s = Sandbox::new();
    let old = numbers(3000);
    let mut new = numbers(3000);
    for (_, column) in &mut new {
        column.remove(1200);
    }
    new[0].1[7] += 1.0;
    new[2].1[2500] += 1.0;
    let csv = |n: u32| -> Vec<u8> {
        let rows = (0..3000).filter(|r| r % 700 != n).map(|r| match r % 900 {
            5 => format!("{r},{n}\r\n"),
            6 => format!("{r}\n"),
            _ => format!("{r},x\n"),
        });
        let mut out = format!("id,name\n{}", rows.collect::<String>()).into_bytes();
        out.extend_from_slice(b"9999,Jos\xe9\n");
        out
    };
    let text = |n: u32| {
        (0..200)
            .map(|r| format!("line {}\n", r * n))
            .collect::<String>()
    };
    for (name, old, new) in [
        ("t.csv", csv(3), csv(4)),
        ("t.txt", text(1).into_bytes(), text(3).into_bytes()),
        ("t.sas7bdat", sas(&old), sas(&new)),
        ("p.sas7bdat", sas_char(&old), sas_char(&new)),
        ("t.dta", stata(&old), stata(&new)),
        ("t.rds", packed_rds(&old), packed_rds(&new)),
        ("t.bin", vec![0; 99], vec![0, 1, 2]),
    ] {
        let (a, b) = (s.0.join(format!("old-{name}")), s.0.join(name));
        fs::write(&a, old).unwrap();
        fs::write(&b, new).unwrap();
        for limit in [None, Some(3)] {
            let mut opts = DiffOptions::default();
            opts.limit = limit;
            let mut items = Vec::new();
            let limits = Limits::with_threads(3);
            let found = diff_files_items(&a, &b, limits, &opts, |item| {
                items.push(item);
                ControlFlow::Continue(())
            })
            .unwrap();
            opts.json = true;
            let mut out = Vec::new();
            assert_eq!(diff_files(&a, &b, limits, &opts, &mut out).unwrap(), found);
            let lines = lines(&out);
            assert_eq!(lines.len(), items.len() + 1, "{name}");
            let DiffItem::File(file) = &items[0] else {
                panic!("{name} starts with a row")
            };
            let shown = file.counts.map_or(0, |c| c.shown);
            assert_eq!(shown as usize, items.len() - 1);
            assert_eq!(lines[0]["added"], json!(file.counts.map(|c| c.added)));
            assert_eq!(lines[0]["format"], json!(file.format));
            assert_eq!(
                name == "t.bin",
                file.counts.is_none() && !file.notes.is_empty()
            );
            for (item, line) in items[1..].iter().zip(&lines[1..]) {
                let DiffItem::Row(row) = item else {
                    panic!("{name} has two files")
                };
                same_row(row, line)
            }
        }
        let mut opts = ShowOptions::default();
        opts.rows = Some((2, 900));
        let mut items = Vec::new();
        show_file_items(&b, Limits::default(), &opts, |item| {
            items.push(item);
            ControlFlow::Continue(())
        })
        .unwrap();
        opts.json = true;
        let mut out = Vec::new();
        show_file(&b, Limits::default(), &opts, &mut out).unwrap();
        let lines = lines(&out);
        assert_eq!(lines.len(), items.len() + 1, "{name}");
        for (item, line) in items.iter().zip(&lines) {
            match item {
                ShowItem::File(file) => {
                    assert_eq!(line["bytes"], file.bytes);
                    assert_eq!(
                        line["columns"].as_array().unwrap().len(),
                        file.columns.len()
                    )
                }
                ShowItem::Row { row, irregular } => {
                    assert_eq!(line["values"], values(row));
                    assert_eq!(line["irregular"] == true, *irregular)
                }
                _ => unreachable!(),
            }
        }
    }
    // Whoever has seen enough says so.
    let mut seen = 0;
    let (a, b) = (s.0.join("old-t.csv"), s.0.join("t.csv"));
    let done = diff_files_items(&a, &b, Limits::default(), &DiffOptions::default(), |_| {
        seen += 1;
        match seen {
            3 => ControlFlow::Break(()),
            _ => ControlFlow::Continue(()),
        }
    });
    assert_eq!((done.unwrap_err().kind(), seen), (ErrorKind::Cancelled, 3))
}

fn random(seed: &[u8], len: usize) -> Vec<u8> {
    let mut x = seed.iter().fold(541u64, |x, b| x * 31 + u64::from(*b)) | 1;
    let next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x >> 32) as u8
    };
    std::iter::repeat_with(next).take(len).collect()
}
/// All files below a folder with their content.
fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut all = Vec::new();
    for item in fs::read_dir(dir).unwrap() {
        let path = item.unwrap().path();
        match path.is_dir() {
            true => all.extend(tree(&path)),
            false => all.push((
                path.display().to_string(),
                fs::read(&path).unwrap_or_default(),
            )),
        }
    }
    all.sort();
    all
}
#[test]
fn untracking_cannot_drop_the_only_copy_of_a_staged_file() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let file = s.0.join("data.csv");
    fs::write(&file, b"staged").unwrap();
    s.ok(&["add", "data.csv"]);
    fs::write(&file, b"edited").unwrap();
    {
        let mut repo = Repo::open(&s.0, true).unwrap();
        let error = repo.track(&["data.csv".into()], false).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Conflict);
    }
    assert_eq!(fs::read(&file).unwrap(), b"edited");
    s.ok(&["gc"]);
    s.ok(&["restore", "data.csv"]);
    assert_eq!(fs::read(&file).unwrap(), b"staged");
}

#[test]
fn a_watch_follows_and_stops_everything_slow() {
    let s = Sandbox::new();
    let (big, small) = (s.0.join("big"), s.0.join("small"));
    Repo::init(&s.0).unwrap();
    fs::write(&big, random(b"a", 3 << 20)).unwrap();
    fs::write(&small, b"a,b\n1,2\n").unwrap();
    let mut repo = Repo::open(&s.0, true).unwrap();
    repo.track(&["big".into(), "small".into()], true).unwrap();
    repo.commit("one").unwrap();
    fs::write(&big, random(b"b", 3 << 20)).unwrap();
    fs::write(&small, b"a,b\n1,3\n").unwrap();
    repo.commit("two").unwrap();
    let plain = DiffOptions::default();
    let revs = ["HEAD~1".to_string(), "HEAD".to_string()];
    type Job<'a> = (&'a str, Box<dyn Fn(&mut Repo) -> dvn_core::Result<()> + 'a>);
    let out = s.0.join("out");
    let jobs: Vec<Job> = vec![
        ("verify", Box::new(|r| r.verify().map(drop))),
        ("damage", Box::new(|r| r.damage().map(drop))),
        ("status", Box::new(|r| r.status(true).map(drop))),
        (
            "diff",
            Box::new(|r| r.diff(&revs, &[], &plain, Vec::new()).map(drop)),
        ),
        ("gc", Box::new(|r| r.gc(false).map(drop))),
        (
            "export",
            Box::new(|r| r.export("HEAD~1", "big", &out).map(drop)),
        ),
        (
            "checkout",
            Box::new(|r| r.checkout("HEAD~1", &[], false).map(drop)),
        ),
        ("commit", Box::new(|r| r.commit("three").map(drop))),
        (
            "files",
            Box::new(|_| diff_files(&big, &small, Limits::default(), &plain, Vec::new()).map(drop)),
        ),
        (
            "show",
            Box::new(|_| {
                show_file(
                    &small,
                    Limits::default(),
                    &ShowOptions::default(),
                    Vec::new(),
                )
            }),
        ),
    ];
    for (name, job) in &jobs {
        let watch = Watch::new();
        watch.cancel();
        let before = tree(&s.0.join(".dvn"));
        let e = watch.run(|| job(&mut repo)).unwrap_err();
        assert_eq!(
            (e.kind(), e.name, e.code),
            (ErrorKind::Cancelled, "cancelled", 5),
            "{name}"
        );
        assert!(!out.exists(), "{name}");
        assert_eq!(fs::read(&small).unwrap(), b"a,b\n1,3\n", "{name}");
        // What a stopped job left behind belongs to nothing.
        let head = |all: &[(String, Vec<u8>)]| {
            let head = all.iter().find(|(p, _)| p.ends_with("HEAD"));
            head.unwrap().1.clone()
        };
        let after = tree(&s.0.join(".dvn"));
        assert_eq!(head(&before), head(&after), "{name}");
        assert!(!s.0.join(".dvn/transactions/active").exists(), "{name}");
        // Nobody else is stopped.
        repo.verify().unwrap();
    }
    for (name, job) in &jobs {
        let watch = Watch::new();
        watch.run(|| job(&mut repo)).unwrap();
        assert!(watch.bytes() > 0, "{name}");
    }
    assert_eq!(fs::read(&small).unwrap(), b"a,b\n1,2\n");
    // The other thread may stop what runs already.
    let watch = Watch::new();
    let other = watch.clone();
    let done = std::thread::scope(|scope| {
        scope.spawn(move || {
            while other.bytes() == 0 {
                std::thread::yield_now()
            }
            other.cancel()
        });
        watch.run(|| {
            loop {
                if let Err(e) = repo.verify() {
                    return e.kind();
                }
            }
        })
    });
    assert_eq!(done, ErrorKind::Cancelled);
}

fn at(store: &Path, writable: bool) -> OpenOptions {
    let mut options = OpenOptions::default();
    options.store = Some(store.into());
    options.writable = writable;
    options
}
#[test]
fn the_history_can_be_outside_the_working_folder() {
    let s = Sandbox::new();
    let (work, store) = (s.0.join("work"), s.0.join("kept/here/store"));
    fs::create_dir(&work).unwrap();
    let init = |work: &Path, store: &Path| Repo::init_apart(work, store, Profile::Gear, true);
    for (work, store) in [
        (work.clone(), work.clone()),
        (work.clone(), work.join("new/store")),
        (work.clone(), work.join(".dvn")),
        (s.0.join("work"), s.0.clone()),
    ] {
        let e = init(&work, &store).unwrap_err();
        assert!(
            ["unsupported-path", "destination-exists"].contains(&e.name),
            "{}",
            e.name
        );
    }
    assert_eq!(fs::read_dir(&work).unwrap().count(), 0);
    let e = Repo::open_by(&work, &at(&store, true)).err().unwrap();
    assert_eq!(e.name, "not-a-repository");
    init(&work, &store).unwrap();
    assert_eq!(init(&work, &store).unwrap_err().name, "destination-exists");
    fs::write(work.join("a.csv"), "a\n1\n").unwrap();
    {
        let mut repo = Repo::open_by(&work, &at(&store, true)).unwrap();
        let (files, _) = repo.find(&work, &[".".into()]).unwrap();
        repo.track(&files, true).unwrap();
        repo.commit("one").unwrap();
        fs::write(work.join("a.csv"), "a\n2\n").unwrap();
        repo.commit("two").unwrap();
        repo.checkout("HEAD~1", &[], false).unwrap();
        assert_eq!(fs::read(work.join("a.csv")).unwrap(), b"a\n1\n");
        repo.gc(false).unwrap();
        repo.verify().unwrap();
        assert_eq!(fs::read_dir(store.join("transactions")).unwrap().count(), 0);
    }
    assert_eq!(fs::read_dir(&work).unwrap().count(), 1);
    // The folder may move, and the history stays usable.
    let moved = s.0.join("moved");
    fs::rename(&work, &moved).unwrap();
    let mut repo = Repo::open_by(&moved, &at(&store, true)).unwrap();
    assert_eq!(repo.log(None, &[]).unwrap().commits.len(), 2);
    repo.checkout("HEAD", &[], true).unwrap();
    assert_eq!(fs::read(moved.join("a.csv")).unwrap(), b"a\n2\n");
}
#[test]
fn a_busy_repository_is_told_at_once_or_after_a_while() {
    let s = Sandbox::new();
    Repo::init(&s.0).unwrap();
    let open = |writable, wait| {
        let mut options = OpenOptions::default();
        options.writable = writable;
        options.wait = wait;
        Repo::open_by(&s.0, &options)
    };
    let now = Some(Duration::ZERO);
    // On Unix, a program that another test starts just now holds the lock of init a moment
    // longer.
    let reader = open(false, Some(Duration::from_secs(60))).unwrap();
    drop(open(false, now).unwrap());
    for wait in [Duration::ZERO, Duration::from_millis(50)] {
        let e = open(true, Some(wait)).err().unwrap();
        assert_eq!(
            (e.kind(), e.name, e.code),
            (ErrorKind::Busy, "repository-busy", 3)
        );
    }
    // Who waits can give up.
    let watch = Watch::new();
    watch.cancel();
    let e = watch.run(|| open(true, None)).err().unwrap();
    assert_eq!(e.kind(), ErrorKind::Cancelled);
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(reader)
        });
        open(true, Some(Duration::from_secs(60))).unwrap();
    })
}
#[test]
fn a_commit_can_take_only_some_files() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    // Git leaves the data alone, whoever adds the folder.
    assert_eq!(fs::read(s.0.join(".dvn/.gitignore")).unwrap(), b"*\n");
    let write = |name: &str, text: &str| fs::write(s.0.join(name), text).unwrap();
    for name in ["a", "b", "c"] {
        write(name, "1")
    }
    s.ok(&["add", "a", "b", "c"]);
    s.ok(&["commit", "-a", "-m", "one"]);
    write("a", "2");
    write("b", "2");
    fs::remove_file(s.0.join("c")).unwrap();
    // The missing file does not matter here.
    let done: Value = serde_json::from_str(
        s.ok(&["commit", "-m", "two", "--json", "--", "a"])
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        (&done["modified"], &done["removed"]),
        (&json!(1), &json!(0))
    );
    let shown = |rev: &str| s.ok(&["checkout", rev, "--output", "-", "--", "b"]);
    assert_eq!(shown("HEAD"), "1");
    let state = |name: &str| {
        let out = s.ok(&["status", "--exact", "--json"]);
        let mut lines = out
            .lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap());
        lines.find(|l| l["path"] == name).unwrap()["state"].clone()
    };
    assert_eq!(
        [state("a"), state("b"), state("c")],
        ["unchanged", "modified", "missing"]
    );
    // Nothing new in these files is no commit.
    assert!(
        s.ok(&["commit", "-m", "x", "--json", "--", "a"])
            .contains("\"new\":false")
    );
    s.ok(&["rm", "--cached", "--", "c"]);
    s.ok(&["commit", "-m", "three", "--", "b"]);
    assert_eq!((shown("HEAD"), state("c")), ("2".into(), json!("removed")));
    s.ok(&["commit", "-m", "four", "--", "c"]);
    assert!(!s.ok(&["status", "--json"]).contains("\"path\":\"c\""));
    s.ok(&["gc"]);
    s.ok(&["verify"]);
    assert!(s.0.join(".dvn/.gitignore").exists());
}
