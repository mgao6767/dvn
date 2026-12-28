//! Git and dvn in one folder, used in any order.
//!
//! Whatever is done, and whichever of the two refuses it, these things hold afterwards:
//!
//! - Every byte that dvn stores is whole, and every file of every commit that dvn ever made
//!   comes back as it was. The one exception is content that `dvn forget` took out on
//!   purpose, which is refused by that name.
//! - Git can join data histories, but cannot rewrite their commits or take .dvn into Git.
//! - dvn ends with an answer or a refusal that has a name, never with damage or a crash.
//! - After a command of dvn that did its work, `git clean -x` and `git stash --all` leave
//!   `.dvn` alone.
//!
//! The actions are drawn from a seed, so every run does the same. A failure names the seed
//! and lists what was done. To try other seeds: `DVN_MIXED=1000-1100 cargo test --release
//! -p dvn-cli --test git more_mixed -- --ignored`.
use super::{A1, Answer, Folder, World, error_of};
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
/// Whether Git takes `.dvn` for a repository of its own, which it leaves alone.
fn marked(p: &Folder) -> bool {
    let db = p.dir.join(".dvn");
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
    /// The commits of dvn, the oldest first.
    commits: Vec<String>,
    /// Files of these commits and what they held.
    held: Vec<(String, &'static str, String)>,
    /// Contents that `dvn forget` may have taken out. Only these may fail to come back,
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
    fn has_dvn(&self) -> bool {
        self.p.exists(".dvn")
    }
    fn has_git(&self) -> bool {
        self.p.dir.join(".git").is_dir()
    }
    fn next(&mut self) -> usize {
        self.count += 1;
        self.count
    }
    /// Run dvn. It may refuse, but not break, and it notes the commits that it makes.
    fn dvn(&mut self, args: &[&str]) -> Answer {
        self.done.push(format!("dvn {}", args.join(" ")));
        let answer = self.p.run(&[&["--json"], args].concat());
        let all = format!("{}{}", answer.out, answer.err);
        let broken = ["panicked", "damaged", "git-failed"];
        self.sure(
            matches!(answer.code, Some(0..=3)) && !broken.iter().any(|word| all.contains(word)),
            || answer.all.clone(),
        );
        let whole = args[0] == "commit" && args.contains(&"-a");
        // Only dvn adds to its history: what is new in the log comes from this command.
        let log = match self.has_dvn() {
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
        if answer.code == Some(0) && self.has_git() && self.has_dvn() {
            self.sure(marked(&self.p), || {
                format!("Git does not leave .dvn alone: {}", answer.all)
            })
        }
        answer
    }
    /// Run Git. It may fail, but not because of what dvn put in its way.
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
            let inside = |line: &str| line.starts_with(".dvn/") || line.contains("/.dvn/");
            self.sure(!tracked.out.lines().any(inside), || tracked.all.clone());
            let status = self.p.run_git(&["status", "--porcelain"]);
            self.sure(!status.out.contains(".dvn"), || status.all.clone());
        }
        if self.commits.is_empty() && !self.has_dvn() {
            return;
        }
        self.sure(self.p.exists(".dvn/FORMAT"), || {
            "the history is gone".into()
        });
        let verified = self.p.run(&["verify"]);
        self.sure(verified.code == Some(0), || verified.all.clone());
        let log = self.p.run(&["--json", "log"]);
        self.sure(log.code == Some(0), || log.all.clone());
        let log = lines(&log);
        let ids = log.iter().filter(|line| line["type"] == "commit");
        let ids: Vec<&str> = ids.filter_map(|line| line["id"].as_str()).collect();
        // Git can switch to an older or empty branch. Its lock identifies
        // the tip, while the byte checks below still cover every branch.
        let lock = self.p.exists("dvn.lock").then(|| self.p.read("dvn.lock"));
        let tip = lock.as_deref().and_then(|s| {
            s.lines()
                .find_map(|line| line.strip_prefix("# dvn commit "))
        });
        // A Git merge can introduce a data merge before another dvn
        // command has run. Both sides must already be known, and Git
        // must actually have made the merge that the log credits.
        for line in log.iter().rev().filter(|line| line["merged"].is_array()) {
            let id = line["id"].as_str().unwrap().to_string();
            if self.commits.contains(&id) {
                continue;
            }
            let parents =
                std::iter::once(&line["parent"]).chain(line["merged"].as_array().unwrap());
            for parent in parents {
                self.sure(self.commits.iter().any(|known| parent == known), || {
                    format!("unknown parent in {line}")
                });
            }
            let code = line["code"].as_str().unwrap();
            let made = self.p.git(&["rev-list", "-1", "--parents", code]);
            self.sure(made.out.split_whitespace().count() >= 3, || {
                format!("no Git merge at {code}")
            });
            self.commits.push(id);
        }
        self.sure(
            tip.is_none_or(|id| {
                ids.first().copied() == Some(id)
                    || log
                        .first()
                        .is_some_and(|line| line["merged"].is_array() && ids.contains(&id))
            }) && ids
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
        if !self.has_dvn() && self.random.one_in(3) {
            self.dvn(&["init"]);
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
                self.dvn(&["add", "data"]);
            }
            6..=9 => {
                if !self.random.one_in(4) {
                    let path = FILES[self.random.next(3) as usize];
                    let text = self.table();
                    self.done.push(format!("write {path}"));
                    self.p.write(path, &text);
                    self.dvn(&["add", "data"]);
                }
                self.dvn(&["commit", "-a", "-m", &format!("commit {n}")]);
            }
            10 => {
                let all = [
                    &["status"][..],
                    &["diff", "--limit", "0"],
                    &["status", "--lock"],
                ];
                let which = self.random.next(3) as usize;
                self.dvn(all[which]);
            }
            11 => {
                self.dvn(&["checkout", "HEAD~1", "--", "."]);
            }
            12 => {
                self.dvn(&["checkout", "--force", "HEAD", "--", "."]);
            }
            13 => {
                self.dvn(&["checkout", "--lock"]);
            }
            14 => {
                self.dvn(&["tag", &format!("tag-{n}")]);
            }
            15 => {
                if self.random.one_in(2) {
                    self.dvn(&["gc"]);
                    return;
                }
                // Old versions of one file go for good. Those of the last commit stay.
                let path = FILES[self.random.next(3) as usize];
                if self.dvn(&["forget", "--force", "--", path]).code == Some(0) {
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
            // In every third story the lock keeps the IDs of tables from here on.
            16 if self.seed.is_multiple_of(3) => {
                self.dvn(&["git", "on", "--table-ids"]);
            }
            16 | 17 => {
                self.dvn(&["git", "on"]);
            }
            18 => {
                self.dvn(&["git", "off"]);
            }
            19 => {
                self.dvn(&["revert", "HEAD"]);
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
        !self.has_dvn() || marked(&self.p)
    }
}
/// Do this many things in a new folder, and return how many commits dvn made.
fn story(seed: u64, steps: usize) -> usize {
    let w = World::new();
    let mut story = Story::new(&w, seed);
    for _ in 0..steps {
        story.act();
        story.check(false)
    }
    // At the end both are there, and one more commit goes through all of it.
    if !story.has_dvn() {
        story.dvn(&["init"]);
    }
    if !story.has_git() {
        story.init_git()
    }
    let text = story.table();
    story.p.write(FILES[0], &text);
    let mut added = story.dvn(&["add", "data"]);
    if added.code == Some(3) && error_of(&added)["error"] == "pending-changes" {
        // Git brought a lock back while the index of dvn still held work
        // (seed 72613). Follow the advice before asking to add again.
        story.sure(error_of(&added)["path"] == "dvn.lock", || added.all.clone());
        let lock = story.p.dir.join("dvn.lock");
        let aside = w.0.join("aside");
        fs::rename(&lock, &aside).unwrap();
        let status = story.dvn(&["status"]);
        let staged = lines(&status).pop().unwrap()["staged"].as_u64();
        story.sure(staged.is_some_and(|n| n > 0), || status.all.clone());
        let saved = story.dvn(&["commit", "-m", "what was staged"]);
        story.sure(saved.code == Some(0), || saved.all.clone());
        story.sure(story.p.read(FILES[0]) == text, || saved.all.clone());
        fs::rename(&aside, &lock).unwrap();
        added = story.dvn(&["add", "data"]);
    }
    story.sure(added.code == Some(0), || added.all.clone());
    // Each file is kept by dvn or by Git, or by both where Git was told to take it.
    let mut status = story.dvn(&["status"]);
    if status.err.contains("\"error\":\"bad-lock\"") {
        // Git left a conflict in the lock. dvn says how to take a side, and that works.
        let error: Value = serde_json::from_str(status.err.lines().last().unwrap()).unwrap();
        story.sure(error["next"][0]["command"].is_string(), || {
            status.all.clone()
        });
        let advice = error["next"][0]["command"].as_str().unwrap().to_string();
        let words: Vec<&str> = advice.split(' ').collect();
        story.sure(words[0] == "git", || advice.clone());
        let taken = story.git(&words[1..]);
        story.sure(taken.code == Some(0), || taken.all.clone());
        // Where Git has no whole lock, it only removed this one, and dvn writes it again.
        if error["next"][1]["command"] == "dvn git on" {
            let written = story.dvn(&["git", "on"]);
            story.sure(written.code == Some(0), || written.all.clone());
        }
        status = story.dvn(&["status"]);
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
        let last = story.dvn(&["commit", "-m", "last", "--", FILES[0]]);
        story.sure(last.code == Some(0), || last.all.clone());
    }
    // A commit of everything may be refused. Where a file is missing, the way out that dvn
    // gives is taken.
    for _ in 0..FILES.len() {
        let all = story.dvn(&["commit", "-a", "-m", "all"]);
        let error: Value = serde_json::from_str(all.err.lines().last().unwrap_or("null")).unwrap();
        if error["error"] != "file-not-found" {
            break;
        }
        let path = error["path"].as_str().unwrap().to_string();
        let advice = format!("dvn rm --cached -- {}", quoted(&path));
        story.sure(error["next"][0]["command"] == advice[..], || {
            error.to_string()
        });
        let left = story.dvn(&["rm", "--cached", "--", &path]);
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
/// A path as dvn writes it in a command.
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
            // Runs in which dvn is refused all the time would show nothing.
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
/// Other seeds, as many as wanted: `DVN_MIXED=1000-1100`.
#[test]
#[ignore = "takes as long as it is asked to"]
fn more_mixed_actions_break_nothing() {
    let range = env::var("DVN_MIXED").unwrap_or_else(|_| "1000-1016".into());
    let (from, to) = range.split_once('-').expect("DVN_MIXED=FROM-TO");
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
    DvnInit,
    Data,
    GitOn,
    Record,
}
/// Every order of the steps in which each has what it needs.
fn orders() -> Vec<Vec<Step>> {
    use Step::*;
    fn grow(done: &mut Vec<Step>, all: &mut Vec<Vec<Step>>) {
        let left = [GitInit, DvnInit, Data, GitOn, Record];
        let left: Vec<Step> = left.into_iter().filter(|s| !done.contains(s)).collect();
        if left.is_empty() {
            all.push(done.clone())
        }
        for step in left {
            let has = |s| done.contains(&s);
            let possible = match step {
                GitInit | DvnInit => true,
                Data => has(DvnInit),
                GitOn => has(DvnInit) && has(GitInit),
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
            Step::DvnInit => drop(p.ok(&["init"])),
            Step::Data => {
                p.write("data/a.csv", A1);
                p.ok(&["add", "data"]);
                p.ok(&["commit", "-a", "-m", "first"]);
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
        assert!(p.exists(".dvn/FORMAT"), "{said}");
        p.ok(&["verify"]);
        let got = p.ok(&["checkout", "HEAD", "--output", "-", "--", "data/a.csv"]);
        assert_eq!(got.out, A1, "{said}");
        assert_eq!(p.commits(), 1, "{said}");
        // Git takes all else, and nothing of the history.
        p.git(&["add", "-A", "."]);
        let tracked = p.git(&["ls-files"]).out;
        assert!(!tracked.contains(".dvn"), "{said}: {tracked}");
        assert!(
            !p.git(&["status", "--porcelain"]).out.contains(".dvn"),
            "{said}"
        );
    };
    whole("at first");
    // Any command of dvn, and Git cleans around the history.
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
