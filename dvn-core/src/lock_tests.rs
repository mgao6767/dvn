//! The lock and tags in whole repositories. Git is played by writing the lock by hand.

#[path = "lock_tests/branches.rs"]
mod branches;
#[path = "lock_tests/tags.rs"]
mod tags;

use super::*;
use crate::{DiffItem, DiffOptions, FileState, Recovery, ShowOptions};
use crate::{Limits, scan};
use branches::branches;
use std::{ops::ControlFlow, path::PathBuf};

struct Sandbox(PathBuf);

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Sandbox {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("dvn-lock-{}", unique()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    /// A repository with these files in one commit.
    fn with(files: &[(&str, &str)]) -> Self {
        let s = Self::new();
        Repo::init(&s.0).unwrap();
        for (path, text) in files {
            s.write(path, text)
        }
        let names: Vec<String> = files.iter().map(|(p, _)| p.to_string()).collect();
        let mut repo = s.open();
        repo.track(&names, true).unwrap();
        repo.commit("first").unwrap();
        s
    }
    fn open(&self) -> Repo {
        Repo::open(&self.0, true).unwrap()
    }
    fn write(&self, path: &str, text: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap()
    }
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap()
    }
    fn has(&self, path: &str) -> bool {
        self.0.join(path).exists()
    }
    /// The lock as it is on the disk.
    fn lock(&self) -> String {
        self.read(Lock::NAME)
    }
    /// What Git does to the lock at a switch.
    fn switch(&self, lock: &str) {
        self.write(Lock::NAME, lock)
    }
    /// Everything but the repository, with its content.
    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        let items = fs::read_dir(&self.0).unwrap().map(|item| item.unwrap());
        let files = items.filter(|item| item.file_type().unwrap().is_file());
        let read = |path: PathBuf| fs::read(path).unwrap();
        files
            .map(|f| (f.file_name().into_string().unwrap(), read(f.path())))
            .collect()
    }
}

/// The lock of files with these contents, wherever they are.
fn lock_of(files: &[(&str, &str)]) -> String {
    let s = Sandbox::new();
    let mut lock = Lock::default();
    for (path, text) in files {
        s.write(path, text);
        let found = scan::file_id(&s.0, path, Profile::Gear, (1, 0), None);
        let id = hex(&found.unwrap().unwrap().0);
        let bytes = text.len() as u64;
        lock.files.insert(
            path.to_string(),
            Locked {
                id,
                bytes,
                table: None,
            },
        );
    }
    lock.to_string()
}
fn states(repo: &Repo) -> Vec<(String, &'static str, bool)> {
    let all = repo.lock_status(false).unwrap();
    // Reading everything never says something else.
    assert_eq!(all, repo.lock_status(true).unwrap());
    let one = |f: LockedFile| (f.path, f.state.name(), f.held);
    all.into_iter().map(one).collect()
}
fn state(repo: &Repo, path: &str) -> Option<FileState> {
    let status = repo.status(false).unwrap();
    assert_eq!(status, repo.status(true).unwrap());
    status.of(path)
}
fn at_tip(repo: &Repo, files: &[(&str, &str)]) -> String {
    let mut lock = Lock::parse(&lock_of(files)).unwrap();
    lock.commit = repo.state.tip.as_ref().map(hex);
    lock.to_string()
}
fn head(repo: &Repo) -> Tree {
    repo.tree(repo.state.tip).unwrap()
}

/// A hint must only ever say that a file is as it is in the last commit.
fn hints_are_true(repo: &Repo) {
    let head = head(repo);
    for (p, hint) in &repo.state.tracked {
        let now = scan::stamp(&repo.root, p).unwrap();
        if hint.is_some() && now.is_some_and(|now| now.hint() == *hint) {
            assert_eq!(repo.working_id(p, None).unwrap().as_ref(), head.get(p));
        }
    }
}
fn next(e: &Error) -> Vec<&str> {
    e.next.iter().map(|(_, command)| &command[..]).collect()
}
fn paths_of(list: &[&str]) -> Vec<String> {
    list.iter().map(|p| p.to_string()).collect()
}
fn nothing(_: crate::CommitProgress<'_>) -> ControlFlow<()> {
    ControlFlow::Continue(())
}

#[test]
fn a_lock_has_one_text_and_reads_it_again() {
    let id = "ab".repeat(32);
    let file = |bytes| Locked {
        id: id.clone(),
        bytes,
        table: None,
    };
    let mut lock = Lock::default();
    assert_eq!(lock.to_string(), "version = 1\n");
    for (path, bytes) in [("data/ü b'c.csv", 3), ("a#=[x].csv", 0), ("version", 7)] {
        lock.files.insert(path.into(), file(bytes));
    }
    let text = lock.to_string();
    assert_eq!(
        text,
        format!(
            "version = 1\n\n[\"a#=[x].csv\"]\nid = \"{id}\"\nbytes = 0\n\n[\"data/ü b'c.csv\"]\nid = \"{id}\"\nbytes = 3\n\n[\"./version\"]\nid = \"{id}\"\nbytes = 7\n"
        )
    );
    for text in [
        text.clone(),
        text.replace('\n', "\r\n"),
        text.replace("bytes = 3", "bytes = 3\nrows = 9"),
    ] {
        assert_eq!(Lock::parse(&text).unwrap(), lock);
    }
}

#[test]
fn a_merge_already_shared_by_080_keeps_its_id() {
    let s = Sandbox::with(&[("a.csv", "1\n")]);
    let mut repo = s.open();
    repo.start_lock().unwrap();
    let first = repo.lock().unwrap().clone();
    s.write("a.csv", "2\n");
    repo.commit("correct").unwrap();
    let resolved = repo.lock().unwrap().clone();
    let merge = |repo: &mut Repo, lock: &Lock| {
        repo.git_merge(lock, &[&first], 1, "merge".into(), BTreeMap::new())
            .unwrap()
            .unwrap()
    };
    // 0.8.0 used only the files of the resolution. Simulate an interrupted
    // push first. An unreferenced object must not select the old history.
    let mut files = resolved.clone();
    files.commit = None;
    let old = merge(&mut repo, &files);
    repo.store_merges().unwrap();
    drop(repo);
    let mut repo = s.open();
    assert_eq!(Some(merge(&mut repo, &resolved)), resolved.commit);
    repo.set(|state| {
        state
            .refs
            .insert("refs/remotes/origin/main".into(), parse(&old).unwrap());
    })
    .unwrap();
    drop(repo);
    assert_eq!(merge(&mut s.open(), &resolved), old);
}

#[test]
fn a_new_commit_must_not_orphan_corrections_omitted_by_080() {
    for (advance, tagged) in [(false, false), (false, true), (true, false), (true, true)] {
        let s = Sandbox::with(&[("a.csv", "1\n")]);
        let mut repo = s.open();
        repo.start_lock().unwrap();
        let first = s.lock();
        repo.git_branch(Some("review".into()));
        s.write("a.csv", "2\n");
        repo.commit("theirs").unwrap();
        let theirs = repo.lock().unwrap().clone();
        drop(repo);
        s.switch(&first);
        let mut repo = s.open();
        repo.checkout_lock(&[], false).unwrap();
        repo.git_branch(Some("main".into()));
        s.write("a.csv", "3\n");
        repo.commit("ours").unwrap();
        let ours = repo.lock().unwrap().clone();
        let mut saves = Vec::new();
        for (message, data) in [
            ("original", "1\n"),
            ("try again", "4\n"),
            ("withdraw", "1\n"),
        ] {
            s.write("a.csv", data);
            saves.push((repo.commit(message).unwrap().id, data));
        }
        let lock = repo.lock().unwrap().clone();
        let last = lock.commit.as_deref().unwrap();
        // Publish the merge as 0.8.0 did, with just the Git parents.
        let merge = |r: &mut Repo, l: &Lock| {
            r.git_merge(l, &[&ours, &theirs], 1, "resolve".into(), BTreeMap::new())
                .unwrap()
                .unwrap()
        };
        let mut files = lock.clone();
        files.commit = None;
        let old = merge(&mut repo, &files);
        repo.store_merges().unwrap();
        repo.set(|state| {
            state
                .refs
                .insert("refs/remotes/origin/main".into(), parse(&old).unwrap());
        })
        .unwrap();
        drop(repo);
        let mut repo = s.open();
        repo.git_branch(Some("main".into()));
        assert_eq!(merge(&mut repo, &lock), old);
        repo.git_merged(&old).unwrap();
        assert_eq!(repo.log(None, &[]).unwrap().commits.len(), 4);
        if tagged {
            repo.tag("saved", last).unwrap();
        }
        if advance {
            s.write("a.csv", "5\n");
            if !tagged {
                let head = repo.state_id;
                let before = s.files();
                let e = repo.commit("next").unwrap_err();
                assert_eq!(e.name, "unprotected-corrections");
                assert_eq!(next(&e), [format!("dvn tag saved-corrections {last}")]);
                assert_eq!(s.files(), before);
                assert_eq!(repo.state_id, head);
                repo.tag("saved-corrections", last).unwrap();
            }
            let tip = repo.commit("next").unwrap().id;
            assert_eq!(
                repo.commit_obj(parse(&tip).unwrap()).unwrap().parent,
                Some(parse(&old).unwrap())
            );
        }
        repo.reflog_expire(crate::Expire::Now).unwrap();
        repo.gc(false).unwrap();
        for (id, data) in saves {
            repo.export(&id, "a.csv", &s.0.join(&id)).unwrap();
            assert_eq!(s.read(&id), data);
        }
        repo.verify().unwrap();
    }
}

#[test]
fn a_lock_keeps_the_ids_of_tables_if_it_says_so() {
    let id = "ab".repeat(32);
    let table = format!("t1:{}", "cd".repeat(32));
    let file = |table: Option<&String>| Locked {
        id: id.clone(),
        bytes: 5,
        table: table.cloned(),
    };
    let mut lock = Lock {
        tables: true,
        ..Lock::default()
    };
    lock.files.insert("a.dta".into(), file(Some(&table)));
    lock.files.insert("notes.bin".into(), file(None));
    lock.files.insert("tables".into(), file(None));
    let text = lock.to_string();
    assert_eq!(
        text,
        format!(
            "version = 2\ntables = \"t1\"\n\n[\"a.dta\"]\nid = \"{id}\"\nbytes = 5\ntable = \"{table}\"\n\n[\"notes.bin\"]\nid = \"{id}\"\nbytes = 5\n\n[\"./tables\"]\nid = \"{id}\"\nbytes = 5\n"
        )
    );
    assert_eq!(Lock::parse(&text).unwrap(), lock);
    // A lock that does not keep them is written as it always was, also with a file of
    // that name, and what a file says more there is passed over as before.
    lock.tables = false;
    let plain = lock.to_string();
    assert!(plain.starts_with("version = 1\n\n[\"a.dta\"]"), "{plain}");
    assert!(
        plain.contains("\n[\"tables\"]\n") && !plain.contains("table ="),
        "{plain}"
    );
    let read = Lock::parse(&plain.replace("bytes = 5", "bytes = 5\ntable = 7")).unwrap();
    assert!(!read.tables && read.files.values().all(|file| file.table.is_none()));
    // What is no such ID, another definition, and either half without the other.
    for bad in [
        text.replace(&table, "t1:abc"),
        text.replace(&table, &table.replace("t1:", "t2:")),
        text.replace("tables = \"t1\"", "tables = \"t2\""),
        text.replace("tables = \"t1\"\n", ""),
        text.replace("version = 2", "version = 1"),
        text.replace("version = 2", "version = 3"),
    ] {
        let e = Lock::parse(&bad).unwrap_err();
        assert_eq!(e.name, "bad-lock", "{bad}")
    }
    // A lock of a later dvn is in order. No side of a merge is to be taken for it.
    for later in [
        text.replace("version = 2", "version = 3"),
        text.replace("tables = \"t1\"", "tables = \"t2\""),
    ] {
        let e = Lock::parse(&later).unwrap_err();
        assert!(e.message.contains("install that one"), "{}", e.message);
        assert!(next(&e).is_empty(), "{:?}", next(&e))
    }
}

#[test]
fn a_lock_that_makes_no_sense_is_refused() {
    let good = lock_of(&[("a.csv", "1")]);
    let id = Lock::parse(&good).unwrap().files["a.csv"].id.clone();
    let file = |path: &str| format!("version = 1\n[\"{path}\"]\nid = \"{id}\"\nbytes = 1\n");
    Lock::parse(&file("b/a.csv")).unwrap();
    for text in [
        String::new(),
        good.replace("version = 1", ""),
        good.replace("version = 1", "version = 0"),
        good.replace("version = 1", "version = \"1\""),
        good.replace("version = 1", "version = 1\nother = 3"),
        good.replace(&id, &id[1..]),
        good.replace(&id, &"x".repeat(64)),
        good.replace("bytes = 1", ""),
        good.replace("bytes = 1", "bytes = -1"),
        good.replace("bytes = 1", "bytes = 99999999999999999999"),
        format!("{good}{}", good.replace("version = 1", "")),
        format!("<<<<<<< HEAD\n{good}=======\n>>>>>>> other\n"),
        file("../a"),
        file("/a"),
        file("a//b"),
        file(".dvn/HEAD"),
        file("nul"),
        file("Dvn.lock"),
        format!("{}{}", file("a"), &file("A")[12..]),
        format!("{}{}", file("a"), &file("a/b")[12..]),
    ] {
        let e = Lock::parse(&text).expect_err(&text);
        assert_eq!((e.name, e.code), ("bad-lock", 2), "{text}");
        assert!(e.message.contains("only the other side added"));
        assert_eq!(
            next(&e),
            [
                "git checkout --theirs -- dvn.lock",
                "git checkout --ours -- dvn.lock"
            ]
        );
    }
}

#[test]
fn a_bad_lock_stops_only_what_needs_it() {
    let s = Sandbox::with(&[("a.csv", "1\n")]);
    s.switch("<<<<<<< ours\n");
    let before = s.files();
    let mut repo = s.open();
    assert!(repo.lock().is_none());
    let name = |e: Option<Error>| e.unwrap().name;
    assert_eq!(name(repo.status(false).err()), "bad-lock");
    assert_eq!(name(repo.lock_status(false).err()), "bad-lock");
    assert_eq!(name(repo.commit("x").err()), "bad-lock");
    assert_eq!(name(repo.start_lock().err()), "bad-lock");
    assert_eq!(name(repo.checkout_lock(&[], true).err()), "bad-lock");
    assert_eq!(name(repo.checkout("HEAD", &[], true).err()), "bad-lock");
    assert_eq!(name(repo.revert("HEAD").err()), "bad-lock");
    let opts = DiffOptions::default();
    let diff = |revs: &[&str]| repo.diff(&paths_of(revs), &[], &opts, Vec::new());
    assert_eq!(name(diff(&[]).err()), "bad-lock");
    diff(&["HEAD"]).unwrap();
    assert_eq!(repo.log(None, &[]).unwrap().all, 1);
    repo.verify().unwrap();
    repo.gc(false).unwrap();
    assert_eq!(s.files(), before);
}

#[test]
fn a_lock_needs_the_usual_profile() {
    let s = Sandbox::new();
    Repo::init_with_profile(&s.0, Profile::Fixed).unwrap();
    let mut repo = s.open();
    assert_eq!(repo.start_lock().unwrap_err().name, "unsupported");
    assert!(repo.name_version("git:x", &Lock::default()).is_err());
    s.switch("version = 1\n");
    drop(repo);
    let repo = s.open();
    assert!(repo.lock().is_none());
    assert_eq!(repo.status(false).unwrap_err().name, "unsupported");
}

#[test]
fn without_a_lock_nothing_is_written() {
    let s = Sandbox::with(&[("a.csv", "1\n")]);
    let mut repo = s.open();
    s.write("a.csv", "2\n");
    let done = repo.commit("second").unwrap();
    assert!(done.new && !done.lock_written);
    repo.checkout("HEAD~1", &[], false).unwrap();
    assert!(!s.has(Lock::NAME) && !s.has(".dvn/seen") && !s.has(".dvn/tags"));
    assert_eq!(repo.lock_status(false).unwrap_err().name, "no-lock");
    assert_eq!(repo.checkout_lock(&[], false).unwrap_err().name, "no-lock");
}

#[test]
fn starting_a_lock_preserves_the_staged_version() {
    let s = Sandbox::with(&[("a.csv", "1\n")]);
    let mut repo = s.open();
    s.write("a.csv", "2\n");
    repo.add(
        &s.0,
        &["a.csv".into()],
        crate::AddOptions::default(),
        |_| ControlFlow::Continue(()),
    )
    .unwrap();
    s.write("a.csv", "3\n");
    assert_eq!(repo.start_lock().unwrap_err().name, "pending-changes");
    assert!(!s.has(Lock::NAME));
    repo.commit_staged("second").unwrap();
    assert!(repo.start_lock().unwrap());
    assert_eq!(s.lock(), at_tip(&repo, &[("a.csv", "2\n")]));
    assert_eq!(s.read("a.csv"), "3\n");
}

#[test]
fn the_lock_follows_commits_and_is_no_data() {
    let s = Sandbox::with(&[("a.csv", "1\n"), ("d/b.csv", "1\n")]);
    let mut repo = s.open();
    assert!(repo.start_lock().unwrap());
    assert!(!repo.start_lock().unwrap());
    let one = at_tip(&repo, &[("a.csv", "1\n"), ("d/b.csv", "1\n")]);
    assert_eq!(s.lock(), one);
    assert_eq!(repo.lock().unwrap().to_string(), one);
    assert!(!repo.commit("none").unwrap().lock_written);
    // Adding the folder takes the new file and not the lock.
    s.write("c.csv", "3\n");
    let (found, _) = repo.find(&s.0, &[".".into()]).unwrap();
    assert_eq!(found, ["a.csv", "c.csv", "d/b.csv"]);
    let e = repo.track(&[Lock::NAME.into()], true).unwrap_err();
    assert_eq!(e.name, "unsupported-path");
    repo.track(&found, true).unwrap();
    s.write("a.csv", "2\n");
    let done = repo.commit("second").unwrap();
    assert_eq!((done.added, done.modified, done.removed), (1, 1, 0));
    assert!(done.lock_written);
    let two = [("a.csv", "2\n"), ("c.csv", "3\n"), ("d/b.csv", "1\n")];
    assert_eq!(s.lock(), at_tip(&repo, &two));
    // Leaving one out, and only naming one.
    repo.track(&["c.csv".into()], false).unwrap();
    assert_eq!(state(&repo, "c.csv"), Some(FileState::Removed));
    s.write("a.csv", "4\n");
    s.write("d/b.csv", "4\n");
    repo.commit_files("b", &["d/b.csv".into()], nothing)
        .unwrap();
    let three = [("a.csv", "2\n"), ("c.csv", "3\n"), ("d/b.csv", "4\n")];
    assert_eq!(s.lock(), at_tip(&repo, &three));
    repo.commit("all").unwrap();
    assert_eq!(
        s.lock(),
        at_tip(&repo, &[("a.csv", "4\n"), ("d/b.csv", "4\n")])
    );
    // Undoing the last commit makes one, which the lock follows as well.
    fs::remove_file(s.0.join("c.csv")).unwrap();
    repo.revert("HEAD").unwrap();
    assert_eq!(s.lock(), at_tip(&repo, &three));
    assert_eq!(state(&repo, "a.csv"), Some(FileState::Unchanged));
    hints_are_true(&repo)
}

#[test]
fn an_equal_lock_stays_as_it_is_written() {
    let s = Sandbox::with(&[("a.csv", "1\n")]);
    let crlf = lock_of(&[("a.csv", "1\n")]).replace('\n', "\r\n") + "later = 1\r\n";
    s.switch(&crlf);
    let mut repo = s.open();
    assert!(!repo.commit("none").unwrap().lock_written);
    assert_eq!(s.lock(), crlf);
    // A wrong size is put right.
    drop(repo);
    s.switch(&crlf.replace("bytes = 2", "bytes = 3"));
    let done = s.open().commit("none").unwrap();
    assert!(!done.new && done.lock_written);
    assert_eq!(s.lock(), lock_of(&[("a.csv", "1\n")]));
    assert!(done.text().ends_with("; dvn.lock is updated\n"));
}
