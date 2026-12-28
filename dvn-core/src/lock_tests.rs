//! The lock and tags in whole repositories. Git is played by writing the lock by hand.
use super::*;
use crate::{DiffItem, DiffOptions, FileState, Recovery, ShowOptions};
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

/// Two commits with a lock each, as two branches have them. The newer one is there.
fn branches() -> (Sandbox, String, String) {
    let s = Sandbox::with(&[("a.csv", "1\n"), ("b.csv", "1\n"), ("old.csv", "o\n")]);
    let mut repo = s.open();
    repo.start_lock().unwrap();
    let one = s.lock();
    s.write("a.csv", "2\n");
    s.write("new.csv", "n\n");
    repo.track(&["old.csv".into()], false).unwrap();
    fs::remove_file(s.0.join("old.csv")).unwrap();
    repo.track(&["new.csv".into()], true).unwrap();
    repo.commit("second").unwrap();
    let two = s.lock();
    (s, one, two)
}
#[test]
fn a_switch_brings_the_files_of_the_lock() {
    let (s, one, two) = branches();
    s.switch(&one);
    let mut repo = s.open();
    let found = states(&repo);
    let expected = [
        ("a.csv", "other", true),
        ("b.csv", "same", true),
        ("new.csv", "other", true),
        ("old.csv", "missing", true),
    ];
    assert_eq!(found, expected.map(|(p, s, h)| (p.to_string(), s, h)));
    assert_eq!(state(&repo, "a.csv"), Some(FileState::Modified));
    assert_eq!(state(&repo, "b.csv"), Some(FileState::Unchanged));
    let done = repo.checkout_lock(&[], false).unwrap();
    assert_eq!(done.from, Lock::NAME);
    assert_eq!(
        done.text().lines().next().unwrap(),
        "restored from dvn.lock: 3 files changed"
    );
    assert_eq!(repo.tracked(), ["a.csv", "b.csv", "old.csv"]);
    assert_eq!((s.read("a.csv"), s.has("new.csv")), ("1\n".into(), false));
    assert_eq!(s.lock(), one);
    assert!(states(&repo).iter().all(|(_, state, _)| *state == "same"));
    assert!(repo.status(false).unwrap().text(None).starts_with("clean"));
    hints_are_true(&repo);
    // Nothing is read again now: every file is known by its size and time.
    let known = repo.known().unwrap();
    for (p, id) in repo.base_tree().unwrap() {
        let now = scan::stamp(&s.0, &p).unwrap().unwrap().hint();
        assert_eq!(known.id(&p, now), Some(id), "{p}");
    }
    drop(known);
    let state_id = repo.state_id;
    assert!(repo.checkout_lock(&[], false).unwrap().files.is_empty());
    assert_eq!(repo.state_id, state_id);
    // An older branch goes on from its own tip.
    let tip = repo.history_tip().unwrap();
    assert_ne!(tip, repo.state.tip);
    assert!(!repo.commit("none").unwrap().new);
    s.write("b.csv", "3\n");
    let done = repo.commit_files("b", &["b.csv".into()], nothing).unwrap();
    assert_eq!((done.added, done.modified, done.removed), (0, 1, 0));
    let three = [("a.csv", "1\n"), ("b.csv", "3\n"), ("old.csv", "o\n")];
    assert_eq!(s.lock(), at_tip(&repo, &three));
    assert_eq!(head(&repo), repo.base_tree().unwrap());
    assert_eq!(
        repo.commit_obj(repo.state.tip.unwrap()).unwrap().parent,
        tip
    );
    hints_are_true(&repo);
    assert!(repo.status(false).unwrap().text(None).starts_with("clean"));
    drop(repo);
    s.switch(&two);
    s.open().checkout_lock(&[], false).unwrap();
    assert_eq!((s.read("a.csv"), s.has("old.csv")), ("2\n".into(), false));
    s.open().verify().unwrap();
}
#[test]
fn hints_mean_the_last_commit_whatever_the_lock_says() {
    let (s, one, _) = branches();
    // The files are those of the last commit, and the lock is the older one.
    s.switch(&one);
    let mut repo = s.open();
    repo.commit_files("b", &["b.csv".into()], nothing).unwrap();
    // b.csv was as in the lock, so there was nothing to commit.
    assert_eq!(repo.log(None, &[]).unwrap().all, 1);
    hints_are_true(&repo);
    s.write("b.csv", "3\n");
    repo.commit_files("b", &["b.csv".into()], nothing).unwrap();
    // The last commit has the older a.csv now, and the working file has not.
    assert_eq!(repo.state.tracked["a.csv"], None);
    assert_eq!(state(&repo, "a.csv"), Some(FileState::Modified));
    hints_are_true(&repo);
    let now = scan::stamp(&s.0, "a.csv").unwrap().unwrap().hint();
    assert!(repo.known().unwrap().id("a.csv", now).is_some());
    // Without what was noted, everything is the same.
    for damage in [&b"damaged"[..], b""] {
        fs::write(s.0.join(".dvn/seen"), damage).unwrap();
        assert_eq!(state(&repo, "a.csv"), Some(FileState::Modified));
    }
    // Without the lock, too.
    drop(repo);
    fs::remove_file(s.0.join(Lock::NAME)).unwrap();
    assert_eq!(state(&s.open(), "a.csv"), Some(FileState::Modified));
}
#[test]
fn nothing_that_no_commit_holds_is_replaced() {
    let (s, one, _) = branches();
    let refuse = |name: &str, about: &str| {
        let (before, mut repo) = (s.files(), s.open());
        let (state, tip) = (repo.state_id, repo.state.tip);
        let e = repo.checkout_lock(&[], false).unwrap_err();
        assert_eq!((e.name, e.path.as_deref()), (name, Some(about)));
        assert_eq!((repo.state_id, repo.state.tip), (state, tip));
        assert_eq!(s.files(), before);
        e
    };
    s.switch(&one);
    s.write("a.csv", "mine\n");
    let e = refuse("pending-changes", "a.csv");
    assert_eq!(next(&e)[1], "dvn checkout --force --lock -- a.csv");
    let found = states(&s.open());
    assert_eq!(found[0], ("a.csv".into(), "changed", true));
    // The same for a file that would go.
    s.write("a.csv", "2\n");
    s.write("new.csv", "mine\n");
    refuse("pending-changes", "new.csv");
    // A file in the way that nobody tracks, unless it is the right one.
    s.write("new.csv", "n\n");
    s.write("old.csv", "mine\n");
    refuse("destination-exists", "old.csv");
    s.write("old.csv", "o\n");
    s.open().checkout_lock(&[], false).unwrap();
    assert!(!s.has("new.csv") && s.read("a.csv") == "1\n");
    assert_eq!(s.open().tracked(), ["a.csv", "b.csv", "old.csv"]);
    // A choice of files leaves the others alone, and force takes what is asked for.
    s.write("a.csv", "mine\n");
    s.write("b.csv", "mine\n");
    let mut repo = s.open();
    let e = repo.checkout_lock(&["x".into()], false).unwrap_err();
    assert_eq!(e.name, "unknown-path");
    repo.checkout_lock(&["b.csv".into()], true).unwrap();
    assert_eq!(
        (s.read("a.csv"), s.read("b.csv")),
        ("mine\n".into(), "1\n".into())
    );
    // An ordinary checkout goes by the lock as well.
    let e = repo.checkout("HEAD", &[], false).unwrap_err();
    assert_eq!(
        (e.name, e.path.as_deref()),
        ("pending-changes", Some("a.csv"))
    );
    repo.checkout_lock(&["a.csv".into()], true).unwrap();
    repo.checkout("HEAD", &[], false).unwrap();
    assert_eq!(s.read("a.csv"), "1\n");
    repo.checkout("main", &[], false).unwrap();
    assert_eq!(s.read("a.csv"), "2\n");
}
#[test]
fn an_edit_that_hides_from_size_and_time_is_not_lost() {
    let (s, one, two) = branches();
    let hide = |text: &str| {
        let path = s.0.join("a.csv");
        let time = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, text).unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(time).unwrap()
    };
    // Once the hint of the last commit is deceived, and once what was noted at a checkout.
    for (lock, right) in [(&one, "1\n"), (&two, "2\n")] {
        let mut repo = s.open();
        repo.checkout_lock(&[], false).unwrap();
        drop(repo);
        s.switch(lock);
        let old = s.read("a.csv");
        hide("x\n");
        let e = s.open().checkout_lock(&[], false).unwrap_err();
        assert_eq!(
            (e.name, e.path.as_deref()),
            ("pending-changes", Some("a.csv"))
        );
        assert_eq!(s.read("a.csv"), "x\n");
        s.write("a.csv", &old);
        s.open().checkout_lock(&[], false).unwrap();
        assert_eq!(s.read("a.csv"), right);
    }
    // A missing file is put back without force.
    fs::remove_file(s.0.join("a.csv")).unwrap();
    s.open().checkout_lock(&[], false).unwrap();
    assert_eq!(s.read("a.csv"), "2\n");
}
#[test]
fn what_a_failed_commit_left_is_not_held() {
    let (s, one, _) = branches();
    s.write("a.csv", "mine\n");
    let mut repo = s.open();
    let id = repo.working_id("a.csv", None).unwrap().unwrap();
    // It fails after the lists of chunks are written, because the lock was replaced.
    let result = repo.commit_files("x", &[], |_| {
        s.switch(&one);
        ControlFlow::Continue(())
    });
    assert_eq!(result.unwrap_err().name, "file-changed-during-read");
    assert!(repo.db.join("manifests").join(hex(&id)).is_file());
    drop(repo);
    let mut repo = s.open();
    assert_eq!(states(&repo)[0], ("a.csv".into(), "changed", true));
    let e = repo.checkout_lock(&[], false).unwrap_err();
    assert_eq!(e.name, "pending-changes");
    // Nor does a lock that names it make it so.
    drop(repo);
    s.switch(&lock_of(&[
        ("a.csv", "mine\n"),
        ("b.csv", "1\n"),
        ("new.csv", "n\n"),
    ]));
    let mut repo = s.open();
    assert_eq!(states(&repo)[0], ("a.csv".into(), "same", false));
    let e = repo.checkout("HEAD", &[], false).unwrap_err();
    assert_eq!(
        (e.name, e.path.as_deref()),
        ("pending-changes", Some("a.csv"))
    );
    // What the lock names is committed then, although nothing differs from it.
    let done = repo.commit("x").unwrap();
    assert!(done.new && !done.lock_written);
    assert_eq!(states(&repo)[0], ("a.csv".into(), "same", true));
    repo.verify().unwrap();
    repo.checkout("HEAD~1", &[], false).unwrap();
    repo.checkout_lock(&[], false).unwrap();
    assert_eq!(s.read("a.csv"), "mine\n")
}
#[test]
fn a_lock_may_name_what_is_not_here() {
    let big: String = (0..60_000).map(|n| format!("{n},{}\n", n * 7)).collect();
    let more = big.replacen("\n9,", "\n9,1", 1);
    let s = Sandbox::with(&[("a.csv", "1\n"), ("b.csv", &big)]);
    s.open().start_lock().unwrap();
    // It came by `git pull`, and a.csv and b.csv are newer there.
    s.switch(&lock_of(&[("a.csv", "new\n"), ("b.csv", &more)]));
    let before = s.files();
    let mut repo = s.open();
    let found = states(&repo);
    assert!(
        found
            .iter()
            .all(|(_, state, held)| *state == "other" && !held)
    );
    let e = repo.checkout_lock(&[], true).unwrap_err();
    assert_eq!((e.name, e.path.as_deref()), ("not-held", Some("a.csv")));
    let opts = DiffOptions::default();
    let e = repo.diff(&[], &[], &opts, Vec::new()).unwrap_err();
    assert_eq!((e.name, e.path.as_deref()), ("not-held", Some("a.csv")));
    let e = repo.commit("all").unwrap_err();
    assert_eq!((e.name, e.path.as_deref()), ("not-held", Some("a.csv")));
    assert_eq!(s.files(), before);
    // One file can be committed. The lock goes on naming the other, which nobody has here.
    let own = big.replacen("\n7,", "\n7,7", 1);
    s.write("b.csv", &own);
    let done = repo.commit_files("b", &["b.csv".into()], nothing).unwrap();
    assert_eq!((done.new, done.modified, done.removed), (true, 1, 0));
    assert_eq!(s.lock(), lock_of(&[("a.csv", "new\n"), ("b.csv", &own)]));
    assert!(lock_of(&[("a.csv", "1\n")]).contains(&hex(&head(&repo)["a.csv"])));
    assert_eq!(repo.commit("all").unwrap_err().name, "not-held");
    hints_are_true(&repo);
    drop(repo);
    s.switch(&lock_of(&[("a.csv", "new\n"), ("b.csv", &more)]));
    let mut repo = s.open();
    // The files come from elsewhere. Then all of them are stored.
    s.write("a.csv", "new\n");
    s.write("b.csv", &more);
    repo.diff(&[], &[], &opts, Vec::new()).unwrap();
    assert_eq!(state(&repo, "b.csv"), Some(FileState::Unchanged));
    let done = repo.commit("pulled").unwrap();
    assert!(done.new && done.stored_bytes > 0);
    // It builds on the last commit, as the version in the lock is not here.
    assert!(done.stored_bytes < 20_000, "{}", done.stored_bytes);
    repo.verify().unwrap();
    assert!(states(&repo).iter().all(|f| f.1 == "same" && f.2));
    let mut out = Vec::new();
    repo.write_revision_file("HEAD", "b.csv", &mut out).unwrap();
    assert_eq!(out, more.as_bytes());
}
#[test]
fn a_file_that_came_with_the_lock_is_not_dropped_by_accident() {
    let s = Sandbox::with(&[("a.csv", "1\n")]);
    let both = lock_of(&[("a.csv", "1\n"), ("c.csv", "c\n")]);
    s.switch(&both);
    let mut repo = s.open();
    s.write("a.csv", "2\n");
    let e = repo.commit("a").unwrap_err();
    assert_eq!((e.name, e.path.as_deref()), ("not-held", Some("c.csv")));
    assert_eq!(s.lock(), both);
    // It does not keep a checkout from its work, since nothing of it is here.
    repo.checkout_lock(&["a.csv".into()], true).unwrap();
    repo.checkout("HEAD", &[], false).unwrap();
    // The file is there: take it. Its content is stored with the next commit.
    s.write("c.csv", "c\n");
    let done = repo.checkout_lock(&["c.csv".into()], false).unwrap();
    assert!(done.files.is_empty());
    assert_eq!(repo.tracked(), ["a.csv", "c.csv"]);
    assert!(repo.commit("c").unwrap().new);
    // Or leave it out on purpose.
    drop(repo);
    s.switch(&lock_of(&[("a.csv", "1\n"), ("c.csv", "c\n"), ("z", "z")]));
    let mut repo = s.open();
    assert!(repo.commit("z").is_err());
    repo.commit_files("z", &["z".into()], nothing).unwrap();
    assert_eq!(
        s.lock(),
        at_tip(&repo, &[("a.csv", "1\n"), ("c.csv", "c\n")])
    );
    // A new clone of the Git repository has a lock and no commit yet.
    let s = Sandbox::new();
    Repo::init(&s.0).unwrap();
    s.switch(&both);
    s.write("a.csv", "1\n");
    s.write("c.csv", "c\n");
    let mut repo = s.open();
    // What is there by the name of the lock is taken, unless it is something else.
    s.write("a.csv", "3\n");
    assert_eq!(repo.commit("x").unwrap_err().name, "not-held");
    s.write("a.csv", "1\n");
    assert!(repo.commit("x").unwrap().new);
    assert_eq!(s.lock(), both);
    assert!(states(&repo).iter().all(|f| f.1 == "same" && f.2));
}
#[test]
fn a_lock_that_git_replaces_meanwhile_is_kept() {
    let (s, one, two) = branches();
    let mut repo = s.open();
    s.write("b.csv", "3\n");
    let tip = repo.state.tip;
    s.switch(&one);
    let e = repo.commit("b").unwrap_err();
    assert_eq!((e.name, e.code), ("file-changed-during-read", 3));
    let e = repo.checkout_lock(&[], true).unwrap_err();
    assert_eq!(e.name, "file-changed-during-read");
    assert_eq!((repo.state.tip, s.lock()), (tip, one));
    assert!(!s.has(".dvn/transactions/active"));
    // It goes on once the lock is as it was.
    s.switch(&two);
    repo.commit("b").unwrap();
    // After the commit is made, only the lock is left as it is.
    let tree = head(&repo);
    let mut seen = repo.known().unwrap().seen;
    seen.followed = Some(Lock::parse(&two).unwrap().tree().unwrap());
    s.switch(&two);
    let e = repo
        .follow(&tree, repo.state.tip, seen, tree.clone())
        .unwrap_err();
    assert!(e.message.contains("is made, but dvn.lock"));
    assert_eq!(s.lock(), two);
    // The next commit writes it, although nothing else is new.
    drop(repo);
    let done = s.open().commit("again").unwrap();
    assert!(!done.new && done.lock_written);
    assert!(s.lock().contains(&hex(&tree["b.csv"])));
}
#[test]
#[cfg(windows)]
fn a_commit_stands_if_the_lock_cannot_be_written() {
    let (s, _, two) = branches();
    let path = s.0.join(Lock::NAME);
    let protect = |on| {
        let mut access = fs::metadata(&path).unwrap().permissions();
        access.set_readonly(on);
        fs::set_permissions(&path, access).unwrap()
    };
    protect(true);
    s.write("b.csv", "3\n");
    let mut repo = s.open();
    let e = repo.commit("b").unwrap_err();
    assert!(e.message.contains("is made, but dvn.lock"), "{}", e.message);
    assert_eq!(repo.log(None, &[]).unwrap().all, 2);
    assert_eq!(repo.before(&[repo.state.tip.unwrap()]).unwrap().len(), 3);
    assert_eq!(s.lock(), two);
    protect(false);
    let left = s
        .files()
        .into_keys()
        .filter(|name| name.starts_with(".dvn-"));
    assert_eq!(left.count(), 0);
    let done = repo.commit("b").unwrap();
    assert!(!done.new && done.lock_written);
}
#[test]
fn an_interrupted_checkout_of_the_lock_is_undone() {
    let (s, one, _) = branches();
    let repo = s.open();
    crate::checkout::tests::interrupt(&repo, "b.csv", "1\n");
    assert!(!s.has("b.csv"));
    drop(repo);
    // Git replaces the lock before dvn runs again.
    s.switch(&one);
    let mut repo = s.open();
    assert!(matches!(repo.recovery(), Recovery::Undone));
    assert_eq!(s.read("b.csv"), "1\n");
    hints_are_true(&repo);
    repo.checkout_lock(&[], false).unwrap();
    assert_eq!(s.read("a.csv"), "1\n");
}
#[test]
fn a_named_version_cannot_stage_files_never_stored_here() {
    let s = Sandbox::with(&[("a.csv", "one\n")]);
    let mut repo = s.open();
    let far = Lock::parse(&lock_of(&[("a.csv", "two\n")])).unwrap();
    repo.name_version("git:far", &far).unwrap();
    let before = repo.state_id;
    let path = paths_of(&["a.csv"]);
    let error = repo.unstage(Some("git:far"), &path).unwrap_err();
    assert_eq!(error.name, "not-held");
    s.write("a.csv", "two\n");
    let error = repo.checkout("git:far", &path, true).unwrap_err();
    assert_eq!(error.name, "not-held");
    assert_eq!(repo.state_id, before);
    repo.verify().unwrap();
}

#[test]
fn a_named_version_works_like_a_revision() {
    let (s, one, _) = branches();
    let mut repo = s.open();
    let far = lock_of(&[("a.csv", "far\n"), ("b.csv", "1\n"), ("far.csv", "f\n")]);
    let far = Lock::parse(&far).unwrap();
    repo.name_version("git:one", &Lock::parse(&one).unwrap())
        .unwrap();
    repo.name_version("git:far", &far).unwrap();
    let diff = |revs: &[&str], opts: &DiffOptions| {
        let mut out = Vec::new();
        let done = repo.diff(&paths_of(revs), &[], opts, &mut out).unwrap();
        (done, String::from_utf8(out).unwrap())
    };
    let plain = DiffOptions::default();
    assert_eq!(
        diff(&["git:one", "HEAD"], &plain),
        diff(&["HEAD~1", "HEAD"], &plain)
    );
    assert_eq!(diff(&["git:one"], &plain), diff(&["HEAD~1"], &plain));
    // What is not held is told, and the rest is compared.
    let (done, out) = diff(&["git:one", "git:far"], &plain);
    assert_eq!((done.different, done.compared), (3, 4));
    assert!(
        out.contains("modified  a.csv  not held here (2 -> 4 bytes)"),
        "{out}"
    );
    assert!(
        out.contains("added  far.csv  not held here (2 bytes)"),
        "{out}"
    );
    assert!(out.contains("removed  old.csv  2 bytes"), "{out}");
    let (_, out) = diff(&["git:far", "git:far"], &plain);
    assert_eq!(out, "identical: 3 files\n");
    let mut views = [plain.clone(), plain.clone(), plain.clone(), plain.clone()];
    views[1].stat = true;
    views[2].regions = true;
    views[3].bytes = true;
    for mut view in views {
        diff(&["git:far", "HEAD"], &view);
        diff(&["git:far"], &view);
        view.json = true;
        let (_, out) = diff(&["git:far", "HEAD"], &view);
        assert_eq!(out.matches("\"not_held\":\"old\"").count(), 2, "{out}");
    }
    let mut sides = Vec::new();
    repo.diff_items(&paths_of(&["HEAD", "git:far"]), &[], &plain, |item| {
        if let DiffItem::File(file) = item {
            sides.push((file.path, file.not_held, file.new_bytes))
        }
        ControlFlow::Continue(())
    })
    .unwrap();
    assert_eq!(
        sides,
        [
            ("a.csv".into(), Some("new"), 4),
            ("far.csv".into(), Some("new"), 2),
            ("new.csv".into(), None, 0)
        ]
    );
    // One file, and a checkout.
    let show = |rev, path| repo.show(rev, path, &ShowOptions::default(), Vec::new());
    show("git:one", "old.csv").unwrap();
    assert_eq!(show("git:far", "a.csv").unwrap_err().name, "not-held");
    assert_eq!(show("git:far", "none").unwrap_err().name, "unknown-path");
    assert_eq!(
        show("git:none", "a.csv").unwrap_err().name,
        "unknown-revision"
    );
    let between = |a, b| repo.diff_between(a, b, &plain, Vec::new());
    between(("git:one", "a.csv"), ("HEAD", "a.csv")).unwrap();
    assert!(between(("git:far", "a.csv"), ("HEAD", "a.csv")).is_err());
    let to = s.0.join("copy");
    assert_eq!(
        repo.export("git:far", "a.csv", &to).unwrap_err().name,
        "not-held"
    );
    assert_eq!(repo.export("git:one", "a.csv", &to).unwrap(), 2);
    let e = repo.tag("t", "git:one").unwrap_err();
    assert_eq!(e.name, "unknown-revision");
    let before = s.files();
    let e = repo.checkout("git:far", &[], true).unwrap_err();
    assert_eq!((e.name, e.path.as_deref()), ("not-held", Some("a.csv")));
    assert_eq!(s.files(), before);
    let done = repo.checkout("git:one", &[], false).unwrap();
    assert_eq!(done.from, "git:one");
    assert!(done.text().starts_with("restored from git:one: "));
    assert_eq!(s.read("a.csv"), "1\n");
    // The lock did not follow, so an ordinary checkout asks for force now.
    let e = repo.checkout("HEAD", &[], false).unwrap_err();
    assert_eq!(e.name, "pending-changes");
    repo.checkout_lock(&[], false).unwrap();
    assert_eq!(s.read("a.csv"), "2\n");
}
#[test]
fn a_folder_is_compared_without_a_repository() {
    let big = "x".repeat(700_000);
    let files = [
        ("a", "1"),
        ("b", "2"),
        ("big", &big[..]),
        ("c", "3"),
        ("d/e", "4"),
    ];
    let lock = Lock::parse(&lock_of(&files)).unwrap();
    let s = Sandbox::new();
    s.write("a", "1");
    s.write("b", "x");
    s.write("big", &big);
    s.write("d/e", "longer");
    s.write("other", "");
    let found = check_lock(&s.0, &lock, Limits::default()).unwrap();
    let found: Vec<_> = found
        .iter()
        .map(|f| (&f.path[..], f.state.name()))
        .collect();
    assert_eq!(
        found,
        [
            ("a", "same"),
            ("b", "different"),
            ("big", "same"),
            ("c", "missing"),
            ("d/e", "different")
        ]
    );
}
#[test]
fn tags_name_commits() {
    let s = Sandbox::with(&[("a.csv", "1\n")]);
    let mut repo = s.open();
    assert_eq!(repo.tags().unwrap(), []);
    let log = repo.log(None, &[]).unwrap().json();
    assert!(!log.contains("tags"));
    s.write("a.csv", "2\n");
    repo.commit("second").unwrap();
    let first = repo.tag("v1-sent", "HEAD~1").unwrap();
    assert_eq!((&first.name[..], &first.message[..]), ("v1-sent", "first"));
    repo.tag("tmp-1-2-3", "HEAD").unwrap();
    for (name, error) in [
        ("v1-sent", "tag-exists"),
        ("V1-Sent", "tag-exists"),
        ("", "usage"),
        ("head", "usage"),
        ("abcdef01", "usage"),
        ("a.lock", "usage"),
        ("a.", "usage"),
        ("-a", "usage"),
        ("a/b", "usage"),
        ("a~1", "usage"),
        ("com1", "usage"),
        ("ü", "usage"),
        (&"a".repeat(101)[..], "usage"),
    ] {
        assert_eq!(repo.tag(name, "HEAD").unwrap_err().name, error, "{name}");
    }
    repo.tag("abcdef0", "tmp-1-2-3~1").unwrap();
    for rev in ["v1-sent", "tmp-1-2-3~1", "abcdef0", "v1-sent~0"] {
        assert_eq!(hex(&repo.resolve(rev).unwrap()), first.commit);
    }
    for rev in ["v1-sent~1", "V1-sent", "v1-sent~x", "none", "v1-sent~"] {
        assert_eq!(repo.resolve(rev).unwrap_err().name, "unknown-revision");
    }
    repo.gc(false).unwrap();
    repo.verify().unwrap();
    let log = repo.log(None, &[]).unwrap();
    assert_eq!(log.commits[1].tags, ["abcdef0", "v1-sent"]);
    assert!(log.json().contains("\"tags\":[\"abcdef0\",\"v1-sent\"]"));
    assert!(log.text().contains("0 removed  tags: abcdef0, v1-sent\n"));
    assert_eq!(repo.tags().unwrap()[2], first.clone());
    assert_eq!(
        repo.checkout("v1-sent", &[], false).unwrap().from,
        first.commit
    );
    assert_eq!(s.read("a.csv"), "1\n");
    assert_eq!(repo.untag("v1-sent").unwrap(), first);
    assert_eq!(repo.untag("v1-sent").unwrap_err().name, "unknown-revision");
    // A damaged one says so, and can go.
    fs::write(s.0.join(".dvn/tags/abcdef0"), "x").unwrap();
    assert_eq!(repo.resolve("abcdef0").unwrap_err().name, "damaged-data");
    repo.untag("abcdef0").unwrap();
    assert_eq!(repo.tags().unwrap().len(), 1);
}
