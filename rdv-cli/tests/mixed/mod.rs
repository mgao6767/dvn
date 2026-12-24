//! Git and rdv in one folder, used in any order.
//!
//! Whatever is done, and whichever of the two refuses it, these things hold afterwards:
//!
//! - Every byte that rdv stores is whole, and every file of every commit that rdv ever made
//!   comes back as it was. The one exception is content that `rdv forget` took out on
//!   purpose, which is refused by that name.
//! - Git changes nothing in the history of rdv, and takes nothing of `.rdv` into a commit.
//! - rdv ends with an answer or a refusal that has a name, never with damage or a crash.
//! - After a command of rdv that did its work, `git clean -x` and `git stash --all` leave
//!   `.rdv` alone.
//!
//! The actions are drawn from a seed, so every run does the same. A failure names the seed
//! and lists what was done. To try other seeds: `RDV_MIXED=1000-1100 cargo test --release
//! -p rdv-cli --test git more_mixed -- --ignored`.
use super::{A1, Answer, Folder, World};
use serde_json::Value;
use std::{env, fs, thread, time::Duration};

const FILES: [&str; 3] = ["data/a.csv", "data/b.csv", "data/more/c d.csv"];

struct Random(u64);
impl Random {
    fn next(&mut self, below: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut x = self.0;
        x = (x ^ x >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        x = (x ^ x >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        (x ^ x >> 31) % below
    }
    fn one_in(&mut self, n: u64) -> bool {
        self.next(n) == 0
    }
}
/// Whether Git takes `.rdv` for a repository of its own, which it leaves alone.
fn marked(p: &Folder) -> bool {
    let db = p.dir.join(".rdv");
    let Ok(text) = fs::read_to_string(db.join(".git")) else {
        return false;
    };
    let Some(to) = text.strip_prefix("gitdir: ") else {
        return false;
    };
    let to = db.join(to.trim_end());
    to.join("HEAD").is_file() && to.join("objects").is_dir() && to.join("refs").is_dir()
}
fn lines(answer: &Answer) -> Vec<Value> {
    let lines = answer.out.lines();
    lines
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

/// One folder and what was done in it.
struct Story<'a> {
    w: &'a World,
    p: Folder,
    seed: u64,
    random: Random,
    done: Vec<String>,
    /// The commits of rdv, the oldest first.
    commits: Vec<String>,
    /// Files of these commits and what they held.
    held: Vec<(String, &'static str, String)>,
    /// Contents that `rdv forget` may have taken out. Only these may fail to come back,
    /// and only as forgotten.
    forgotten: Vec<String>,
    branches: Vec<String>,
    count: usize,
}
impl<'a> Story<'a> {
    fn new(w: &'a World, seed: u64) -> Self {
        Self {
            w,
            p: w.folder(&format!("paper {seed}")),
            seed,
            random: Random(seed),
            done: Vec::new(),
            commits: Vec::new(),
            held: Vec::new(),
            forgotten: Vec::new(),
            branches: Vec::new(),
            count: 0,
        }
    }
    fn sure(&self, holds: bool, what: impl FnOnce() -> String) {
        if !holds {
            let done = self.done.join("\n  ");
            panic!("seed {}: {}\nafter:\n  {done}", self.seed, what())
        }
    }
    fn has_rdv(&self) -> bool {
        self.p.exists(".rdv")
    }
    fn has_git(&self) -> bool {
        self.p.dir.join(".git").is_dir()
    }
    fn next(&mut self) -> usize {
        self.count += 1;
        self.count
    }
    /// Run rdv. It may refuse, but not break, and it notes the commits that it makes.
    fn rdv(&mut self, args: &[&str]) -> Answer {
        self.done.push(format!("rdv {}", args.join(" ")));
        let answer = self.p.run(&[&["--json"], args].concat());
        let all = format!("{}{}", answer.out, answer.err);
        let broken = ["panicked", "damaged", "git-failed"];
        self.sure(
            matches!(answer.code, Some(0..=3)) && !broken.iter().any(|word| all.contains(word)),
            || answer.all.clone(),
        );
        let whole = args[0] == "commit" && !args.contains(&"--");
        // Only rdv adds to its history: what is new in the log comes from this command.
        let log = match self.has_rdv() {
            true => lines(&self.p.run(&["--json", "log"])),
            false => Vec::new(),
        };
        let ids = log.iter().filter(|line| line["type"] == "commit");
        let ids = ids.filter_map(|line| line["id"].as_str().map(String::from));
        let new: Vec<String> = ids.filter(|id| !self.commits.contains(id)).collect();
        for id in new.into_iter().rev() {
            {
                self.commits.push(id.clone());
                for path in FILES {
                    let got = self.p.run(&["checkout", &id, "--output", "-", "--", path]);
                    if got.code == Some(0) {
                        // A commit of everything holds what is on the disk. One of some
                        // files does not read the others.
                        let same = !self.p.exists(path) || self.p.read(path) == got.out;
                        self.sure(!whole || same, || {
                            format!("{path} in the new commit {id} is not the file")
                        });
                        // A commit holds it again, whatever was forgotten before.
                        self.forgotten.retain(|text| *text != got.out);
                        self.held.push((id.clone(), path, got.out))
                    }
                }
            }
        }
        if answer.code == Some(0) && self.has_git() && self.has_rdv() {
            self.sure(marked(&self.p), || {
                format!("Git does not leave .rdv alone: {}", answer.all)
            })
        }
        answer
    }
    /// Run Git. It may fail, but not because of what rdv put in its way.
    fn git(&mut self, args: &[&str]) -> Answer {
        self.done.push(format!("git {}", args.join(" ")));
        let answer = self.p.run_git(args);
        let broken = [
            "panicked",
            "damaged",
            "does not have a commit checked out",
            "embedded git repository",
            "unknown repository extension",
        ];
        self.sure(
            answer.code.is_some() && !broken.iter().any(|word| answer.err.contains(word)),
            || answer.all.clone(),
        );
        answer
    }
    /// What has to hold after anything.
    fn check(&mut self, all: bool) {
        if self.has_git() {
            let tracked = self.p.run_git(&["ls-files"]);
            let inside = |line: &str| line.starts_with(".rdv/") || line.contains("/.rdv/");
            self.sure(!tracked.out.lines().any(inside), || tracked.all.clone());
            let status = self.p.run_git(&["status", "--porcelain"]);
            self.sure(!status.out.contains(".rdv"), || status.all.clone());
        }
        if self.commits.is_empty() && !self.has_rdv() {
            return;
        }
        self.sure(self.p.exists(".rdv/FORMAT"), || {
            "the history is gone".into()
        });
        let verified = self.p.run(&["verify"]);
        self.sure(verified.code == Some(0), || verified.all.clone());
        let log = self.p.run(&["--json", "log"]);
        self.sure(log.code == Some(0), || log.all.clone());
        let log = lines(&log);
        let ids = log.iter().filter(|line| line["type"] == "commit");
        let ids: Vec<&str> = ids.filter_map(|line| line["id"].as_str()).collect();
        self.sure(
            ids.first().copied() == self.commits.last().map(|id| &id[..])
                && ids
                    .iter()
                    .all(|id| self.commits.iter().any(|known| known == id)),
            || {
                format!(
                    "the log {ids:?} is not that of the commits {:?}",
                    self.commits
                )
            },
        );
        let some = match (all, self.held.len()) {
            (_, 0) => 0..0,
            (true, n) => 0..n,
            (false, n) => {
                let at = self.random.next(n as u64) as usize;
                at..at + 1
            }
        };
        for (id, path, text) in &self.held[some] {
            let got = self.p.run(&["checkout", id, "--output", "-", "--", path]);
            let back = got.code == Some(0) && got.out == *text;
            let gone = got.code == Some(2)
                && got.err.contains("error[forgotten]")
                && self.forgotten.contains(text);
            self.sure(back || gone, || {
                format!("{path} of the commit {id} did not come back: {}", got.all)
            })
        }
    }
    fn table(&mut self) -> String {
        let rows = 1 + self.random.next(40);
        let row = |n| format!("{n},{},{}\n", self.random.next(1000), self.random.next(7));
        "id,x,group\n".to_string() + &(0..rows).map(row).collect::<String>()
    }
    fn branch(&mut self) -> String {
        match self.branches.len() {
            0 => "main".into(),
            n => self.branches[self.random.next(n as u64) as usize].clone(),
        }
    }
    fn init_git(&mut self) {
        self.git(&["init", "-q", "-b", "main"]);
        self.branches = vec!["main".into()];
        // Most keep their data out of Git from the start. Every fourth leaves it to chance
        // which of the two gets a file first.
        if !self.seed.is_multiple_of(4) {
            self.done.push("write .gitignore".into());
            self.p.write(".gitignore", "/data/\n")
        }
    }
    /// One action, drawn from the seed.
    fn act(&mut self) {
        if !self.has_rdv() && self.random.one_in(3) {
            self.rdv(&["init"]);
            return;
        }
        if !self.has_git() && self.random.one_in(3) {
            return self.init_git();
        }
        let n = self.next();
        match self.random.next(40) {
            0..=4 => {
                let path = FILES[self.random.next(3) as usize];
                let text = self.table();
                self.done.push(format!("write {path}"));
                self.p.write(path, &text)
            }
            5 => {
                self.rdv(&["add", "data"]);
            }
            6..=9 => {
                if !self.random.one_in(4) {
                    let path = FILES[self.random.next(3) as usize];
                    let text = self.table();
                    self.done.push(format!("write {path}"));
                    self.p.write(path, &text);
                    self.rdv(&["add", "data"]);
                }
                self.rdv(&["commit", "-m", &format!("commit {n}")]);
            }
            10 => {
                let all = [
                    &["status"][..],
                    &["diff", "--limit", "0"],
                    &["status", "--lock"],
                ];
                let which = self.random.next(3) as usize;
                self.rdv(all[which]);
            }
            11 => {
                self.rdv(&["checkout", "HEAD~1"]);
            }
            12 => {
                self.rdv(&["checkout", "--force", "HEAD"]);
            }
            13 => {
                self.rdv(&["checkout", "--lock"]);
            }
            14 => {
                self.rdv(&["tag", &format!("tag-{n}")]);
            }
            15 => {
                if self.random.one_in(2) {
                    self.rdv(&["gc"]);
                    return;
                }
                // Old versions of one file go for good. Those of the last commit stay.
                let path = FILES[self.random.next(3) as usize];
                if self.rdv(&["forget", "--force", "--", path]).code == Some(0) {
                    let last = self.commits.last().cloned().unwrap_or_default();
                    let stays = |text: &String| {
                        let held = self.held.iter();
                        held.filter(|(id, _, _)| *id == last)
                            .any(|(_, _, held)| held == text)
                    };
                    let old = self.held.iter().filter(|(_, held, _)| *held == path);
                    let old: Vec<String> = old.map(|(_, _, text)| text.clone()).collect();
                    let gone: Vec<String> = old.into_iter().filter(|text| !stays(text)).collect();
                    self.forgotten.extend(gone)
                }
            }
            16 | 17 => {
                self.rdv(&["git", "on"]);
            }
            18 => {
                self.rdv(&["git", "off"]);
            }
            19 => {
                self.rdv(&["revert", "HEAD"]);
            }
            20..=23 => {
                if self.random.one_in(2) {
                    self.done.push("write code.py".into());
                    self.p.write("code.py", &format!("print({n})\n"))
                }
                self.git(&["add", "-A", "."]);
                self.git(&[
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    &format!("record {n}"),
                ]);
            }
            24 => {
                let name = format!("branch-{n}");
                if self.git(&["switch", "-q", "-c", &name]).code == Some(0) {
                    self.branches.push(name)
                }
            }
            25 | 26 => {
                let to = self.branch();
                self.git(&["switch", "-q", &to]);
            }
            27 | 28 => {
                let other = self.branch();
                let merged = self.git(&["merge", "-q", "--no-edit", &other]);
                if merged.code != Some(0) && self.random.one_in(2) {
                    self.git(&["merge", "--abort"]);
                }
            }
            29 | 30 => {
                // Without the mark, --all takes the history along, as the guide says.
                let kinds = [&["stash"][..], &["stash", "-u"], &["stash", "--all"]];
                let kind = self.random.next(if self.sheltered() { 3 } else { 2 });
                self.git(kinds[kind as usize]);
            }
            31 => {
                self.git(&["stash", "pop"]);
            }
            32 | 33 => {
                let kinds = [
                    &["clean", "-fdq"][..],
                    &["clean", "-fdxq"],
                    &["clean", "-fdXq"],
                ];
                let kind = self.random.next(if self.sheltered() { 3 } else { 1 });
                self.git(kinds[kind as usize]);
            }
            34 => {
                let to = ["HEAD", "HEAD~1"][self.random.next(2) as usize];
                self.git(&["reset", "-q", "--hard", to]);
            }
            35 => {
                self.git(&["checkout", "-q", "--detach", "HEAD~1"]);
            }
            36 => {
                let other = self.branch();
                let kinds = [
                    (&["rebase", "-q"][..], &["rebase", "--abort"][..]),
                    (&["cherry-pick"], &["cherry-pick", "--abort"]),
                    (&["revert", "--no-edit"], &["revert", "--abort"]),
                ];
                let (start, abort) = kinds[self.random.next(3) as usize];
                if self.git(&[start, &[&other[..]]].concat()).code != Some(0) {
                    self.git(abort);
                }
            }
            37 => {
                if self.random.one_in(2) {
                    self.git(&["gc", "-q", "--prune=now"]);
                    return;
                }
                // Another working tree, used and removed.
                let name = format!("tree {} {n}", self.seed);
                let path = format!("../{name}");
                if self.git(&["worktree", "add", "-q", "--detach", &path]).code == Some(0) {
                    let mut tree = self.p.clone();
                    tree.dir = self.w.0.join(&name);
                    let status = tree.run(&["status"]);
                    self.sure(matches!(status.code, Some(0..=3)), || status.all.clone());
                    tree.run_git(&["switch", "-q", "-c", &format!("tree-{n}")]);
                    self.git(&["worktree", "remove", "--force", &path]);
                }
            }
            38 => {
                if self.random.one_in(2) {
                    let path = FILES[self.random.next(3) as usize];
                    self.git(&["add", "-f", "--", path]);
                    return;
                }
                // The project under another name.
                let to = self.w.0.join(format!("paper {} {n}", self.seed));
                self.done.push("move the folder".into());
                let moved = (0..40).any(|_| {
                    fs::rename(&self.p.dir, &to).is_ok() || {
                        thread::sleep(Duration::from_millis(50));
                        false
                    }
                });
                self.sure(moved, || "the folder could not be moved".into());
                self.p.dir = to
            }
            _ => {
                if self.has_git() && self.random.one_in(3) {
                    // A new Git repository in the place of the old one.
                    self.done.push("delete .git".into());
                    fs::remove_dir_all(self.p.dir.join(".git")).unwrap();
                    self.init_git()
                }
            }
        }
    }
    fn sheltered(&self) -> bool {
        !self.has_rdv() || marked(&self.p)
    }
}
/// Do this many things in a new folder, and return how many commits rdv made.
fn story(seed: u64, steps: usize) -> usize {
    let w = World::new();
    let mut story = Story::new(&w, seed);
    for _ in 0..steps {
        story.act();
        story.check(false)
    }
    // At the end both are there, and one more commit goes through all of it.
    if !story.has_rdv() {
        story.rdv(&["init"]);
    }
    if !story.has_git() {
        story.init_git()
    }
    let text = story.table();
    story.p.write(FILES[0], &text);
    let added = story.rdv(&["add", "data"]);
    story.sure(added.code == Some(0), || added.all.clone());
    // Each file is kept by rdv or by Git, or by both where Git was told to take it.
    let mut status = story.rdv(&["status"]);
    if status.err.contains("\"error\":\"bad-lock\"") {
        // Git left a conflict in the lock. rdv says how to take a side, and that works.
        let error: Value = serde_json::from_str(status.err.lines().last().unwrap()).unwrap();
        let advice = error["next"][0]["command"].as_str().unwrap().to_string();
        let words: Vec<&str> = advice.split(' ').collect();
        story.sure(words[0] == "git", || advice.clone());
        let taken = story.git(&words[1..]);
        story.sure(taken.code == Some(0), || taken.all.clone());
        status = story.rdv(&["status"]);
    }
    let said = status.all.clone();
    story.sure(status.code == Some(0), || said.clone());
    let status = lines(&status);
    let ours = status.iter().any(|line| line["path"] == FILES[0]);
    let theirs = story
        .git(&["ls-files", "--error-unmatch", "--", FILES[0]])
        .code
        == Some(0);
    story.sure(ours || theirs, || {
        format!("neither keeps {}: {}", FILES[0], said)
    });
    // Whatever state the rest is in, a commit of the files that are named goes through.
    if ours {
        let last = story.rdv(&["commit", "-m", "last", "--", FILES[0]]);
        story.sure(last.code == Some(0), || last.all.clone());
    }
    // A commit of everything may be refused. Where a file is missing, the way out that rdv
    // gives is taken.
    for _ in 0..FILES.len() {
        let all = story.rdv(&["commit", "-m", "all"]);
        let error: Value = serde_json::from_str(all.err.lines().last().unwrap_or("null")).unwrap();
        if error["error"] != "file-not-found" {
            break;
        }
        let path = error["path"].as_str().unwrap().to_string();
        let advice = format!("rdv rm --cached -- {}", quoted(&path));
        story.sure(error["next"][0]["command"] == advice[..], || {
            error.to_string()
        });
        let left = story.rdv(&["rm", "--cached", "--", &path]);
        story.sure(left.code == Some(0), || left.all.clone());
    }
    story.git(&["clean", "-fdxq"]);
    story.check(true);
    let last = story
        .held
        .iter()
        .rev()
        .find(|(_, path, _)| *path == FILES[0]);
    story.sure(
        !ours || last.is_some_and(|(_, _, held)| *held == text),
        || "the last commit does not hold the last file".into(),
    );
    story.commits.len()
}
/// A path as rdv writes it in a command.
fn quoted(path: &str) -> String {
    match path.contains(' ') {
        true => format!("\"{path}\""),
        false => path.into(),
    }
}
macro_rules! stories {
    ($($name:ident: $seeds:expr,)*) => {$(
        #[test]
        fn $name() {
            let commits: usize = $seeds.map(|seed| story(seed, 60)).sum();
            // Runs in which rdv is refused all the time would show nothing.
            assert!(commits >= 4, "only {commits} commits")
        }
    )*};
}
stories! {
    mixed_actions_break_nothing_1: 1..=2,
    mixed_actions_break_nothing_2: 3..=4,
    mixed_actions_break_nothing_3: 5..=6,
    mixed_actions_break_nothing_4: 7..=8,
    mixed_actions_break_nothing_5: 9..=10,
    mixed_actions_break_nothing_6: 11..=12,
    mixed_actions_break_nothing_7: 13..=14,
    mixed_actions_break_nothing_8: 15..=16,
}
/// Other seeds, as many as wanted: `RDV_MIXED=1000-1100`.
#[test]
#[ignore = "takes as long as it is asked to"]
fn more_mixed_actions_break_nothing() {
    let range = env::var("RDV_MIXED").unwrap_or_else(|_| "1000-1016".into());
    let (from, to) = range.split_once('-').expect("RDV_MIXED=FROM-TO");
    let (from, to): (u64, u64) = (from.parse().unwrap(), to.parse().unwrap());
    let seeds: Vec<u64> = (from..=to).collect();
    let workers = thread::available_parallelism()
        .map_or(4, usize::from)
        .min(8);
    thread::scope(|scope| {
        for part in seeds.chunks(seeds.len().div_ceil(workers).max(1)) {
            scope.spawn(move || {
                for seed in part {
                    story(*seed, 90);
                }
            });
        }
    })
}

// ---- Every order in which a project can be set up ----

#[derive(Clone, Copy, PartialEq, Debug)]
enum Step {
    GitInit,
    RdvInit,
    Data,
    GitOn,
    Record,
}
/// Every order of the steps in which each has what it needs.
fn orders() -> Vec<Vec<Step>> {
    use Step::*;
    fn grow(done: &mut Vec<Step>, all: &mut Vec<Vec<Step>>) {
        let left = [GitInit, RdvInit, Data, GitOn, Record];
        let left: Vec<Step> = left.into_iter().filter(|s| !done.contains(s)).collect();
        if left.is_empty() {
            all.push(done.clone())
        }
        for step in left {
            let has = |s| done.contains(&s);
            let possible = match step {
                GitInit | RdvInit => true,
                Data => has(RdvInit),
                GitOn => has(RdvInit) && has(GitInit),
                Record => has(GitInit),
            };
            if possible {
                done.push(step);
                grow(done, all);
                done.pop();
            }
        }
    }
    let mut all = Vec::new();
    grow(&mut Vec::new(), &mut all);
    all
}
fn set_up(w: &World, n: usize, order: &[Step]) {
    let p = w.folder(&format!("order {n}"));
    for step in order {
        match step {
            Step::GitInit => drop(p.git(&["init", "-q", "-b", "main"])),
            Step::RdvInit => drop(p.ok(&["init"])),
            Step::Data => {
                p.write("data/a.csv", A1);
                p.ok(&["add", "data"]);
                p.ok(&["commit", "-m", "first"]);
            }
            Step::GitOn => drop(p.ok(&["git", "on"])),
            Step::Record => {
                p.write("code.py", "print(1)\n");
                p.record("first")
            }
        }
    }
    let whole = |when: &str| {
        let said = format!("{order:?}, {when}");
        assert!(p.exists(".rdv/FORMAT"), "{said}");
        p.ok(&["verify"]);
        let got = p.ok(&["checkout", "HEAD", "--output", "-", "--", "data/a.csv"]);
        assert_eq!(got.out, A1, "{said}");
        assert_eq!(p.commits(), 1, "{said}");
        // Git takes all else, and nothing of the history.
        p.git(&["add", "-A", "."]);
        let tracked = p.git(&["ls-files"]).out;
        assert!(!tracked.contains(".rdv"), "{said}: {tracked}");
        assert!(
            !p.git(&["status", "--porcelain"]).out.contains(".rdv"),
            "{said}"
        );
    };
    whole("at first");
    // Any command of rdv, and Git cleans around the history.
    p.ok(&["status"]);
    assert!(marked(&p), "{order:?}");
    whole("with the mark");
    p.git(&["clean", "-fdxq"]);
    whole("after git clean -x");
    p.write("code.py", "print(2)\n");
    p.git(&["stash", "--all", "-q"]);
    whole("after git stash --all");
    let popped = p.run_git(&["stash", "pop", "-q"]);
    assert_eq!(popped.code, Some(0), "{order:?}: {}", popped.all);
    whole("after git stash pop");
    p.git(&["commit", "-q", "--allow-empty", "-m", "second"]);
    p.git(&["switch", "-q", "-c", "side"]);
    p.git(&["switch", "-q", "main"]);
    whole("after two switches");
    // Git anew.
    fs::remove_dir_all(p.dir.join(".git")).unwrap();
    p.git(&["init", "-q", "-b", "main"]);
    whole("in a new Git repository");
    p.ok(&["log"]);
    p.git(&["clean", "-fdxq"]);
    whole("after git clean -x in the new one");
}
#[test]
fn every_order_of_setting_up_works() {
    let all = orders();
    // Each of the five steps comes first, last and between in some of them.
    assert_eq!(all.len(), 16, "{all:?}");
    let w = World::new();
    thread::scope(|scope| {
        for (n, order) in all.iter().enumerate() {
            let w = &w;
            scope.spawn(move || set_up(w, n, order));
        }
    })
}
