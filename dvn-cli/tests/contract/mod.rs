//! What people, scripts and agents rely on: the exact output of every command, advice that
//! works when it is followed, and parts of a long answer that add up to the whole.
//!
//! The files next to this one hold the output, byte for byte, on every system. If a change
//! of it is meant, run the tests with DVN_BLESS=1, read what changed in these files, and
//! say so in the change log. See docs/interface.md for what may change at all.
use super::{Numbers, Sandbox, Trades, rds, sas, sas_char, stata};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

/// Everything a run of commands wrote.
struct Record {
    s: Sandbox,
    text: String,
    /// Whether all text is coloured. Without the codes it has to be the same.
    painted: bool,
    /// The folder below the sandbox whose log has every commit.
    home: &'static str,
}
impl Record {
    fn new(painted: bool) -> Self {
        Self {
            painted,
            home: "",
            s: Sandbox::new(),
            text: String::new(),
        }
    }
    fn write(&self, path: &str, bytes: &[u8]) {
        let path = self.s.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap()
    }
    fn say(&mut self, what: &str) {
        self.text += &format!("## {what}\n\n")
    }
    /// Run a command line, whose words have no blanks but between quotes.
    fn run(&mut self, line: &str) {
        self.run_in("", line)
    }
    fn run_in(&mut self, folder: &str, line: &str) {
        let args = line.split('"').enumerate().flat_map(|(n, part)| {
            let words: Vec<&str> = match n % 2 {
                0 => part.split_whitespace().collect(),
                _ => vec![part],
            };
            words
        });
        let mut command = Command::new(env!("CARGO_BIN_EXE_dvn"));
        command.args(args).current_dir(self.s.0.join(folder));
        command.env_remove("NO_COLOR").env_remove("CLICOLOR_FORCE");
        // Not whoever runs the tests.
        command.env("DVN_AUTHOR", "Ada Lovelace <ada@example.org>");
        if self.painted {
            command.env("CLICOLOR_FORCE", "1");
        }
        let out = command.output().unwrap();
        // Data and JSON have no colours in them, whatever is asked for.
        let options = line.split(" -- ").next().unwrap();
        let raw = options.contains("--json") || options.contains("--output -");
        let read = |bytes| {
            let text = String::from_utf8(bytes).unwrap();
            match self.painted && !raw && !options.contains("--color") {
                true => bare(&text),
                false => text,
            }
        };
        let place = if folder.is_empty() {
            String::new()
        } else {
            format!("{folder} ")
        };
        let mut text = format!("{place}$ dvn {line}\n");
        text += &read(out.stdout);
        for line in read(out.stderr).lines() {
            text += &format!("stderr: {line}\n")
        }
        match out.status.code() {
            Some(0) => {}
            code => text += &format!("exit: {}\n", code.unwrap()),
        }
        self.text += &(text + "\n")
    }
    /// Compare with the stored output. What depends on the time or the place gets a name.
    fn check(mut self, name: &str) {
        let root = fs::canonicalize(&self.s.0).unwrap();
        let root = root.display().to_string();
        for root in [
            root.trim_start_matches(r"\\?\"),
            &self.s.0.display().to_string(),
        ] {
            for root in [root.replace('\\', "\\\\"), root.to_string()] {
                self.text = self
                    .text
                    .replace(&format!("\\\"{root}\\\""), "ROOT")
                    .replace(&format!("\"{root}\""), "\"ROOT\"")
                    .replace(&root, "ROOT")
            }
        }
        self.text = self.text.replace("cd \"ROOT\"", "cd ROOT");
        // A folder below it is written as the system writes it.
        self.text = self
            .text
            .replace("ROOT\\\\", "ROOT/")
            .replace("ROOT\\", "ROOT/");
        let home = self.s.0.join(self.home);
        if home.join(".dvn").exists() {
            let mut commits = Vec::new();
            let log = Command::new(env!("CARGO_BIN_EXE_dvn"))
                .args(["log", "--json"])
                .current_dir(&home)
                .output()
                .unwrap();
            for line in String::from_utf8(log.stdout).unwrap().lines() {
                let line: Value = serde_json::from_str(line).unwrap();
                if line["type"] == "commit" {
                    commits.push([&line["id"], &line["time"]].map(|v| v.as_str().unwrap().into()))
                }
            }
            for (n, [id, time]) in commits.iter().rev().enumerate() {
                let (id, time): (&String, &String) = (id, time);
                self.text = self
                    .text
                    .replace(id, &format!("COMMIT-{}", n + 1))
                    .replace(&id[..12], &format!("COMMIT-{}", n + 1))
                    .replace(time, "TIME")
            }
        }
        // How well something packs is no part of the contract.
        let mut text = String::new();
        for line in self.text.split_inclusive('\n') {
            let packed = [
                "stored_bytes",
                "bytes stored",
                "removed: ",
                "removable: ",
                "\"packed_bytes\"",
                "\"chunks\":",
                " chunk, ",
                " chunks, ",
            ];
            let packed = packed.iter().any(|what| line.contains(what));
            text += &if packed { sizes(line) } else { line.into() }
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/contract");
        let path = path.join(format!("{name}.txt"));
        if std::env::var_os("DVN_BLESS").is_some() && !self.painted {
            return fs::write(path, text).unwrap();
        }
        let stored = fs::read_to_string(&path).unwrap_or_default();
        for (n, (was, now)) in stored.lines().zip(text.lines()).enumerate() {
            assert_eq!(
                was,
                now,
                "line {} of {} is what programs and people rely on",
                n + 1,
                path.display()
            )
        }
        assert_eq!(stored, text)
    }
}
/// Text without the codes of its colours.
fn bare(text: &str) -> String {
    let mut parts = text.split("\x1b[");
    let first = parts.next().unwrap().to_string();
    parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
}
/// The line with N for every number that says how many bytes were stored or removed.
fn sizes(line: &str) -> String {
    let mut out = line.to_string();
    for (before, after) in [
        ("; ", " bytes stored"),
        ("\"stored_bytes\":", ","),
        ("removed: ", " bytes in"),
        ("removable: ", " bytes in"),
        ("; ", " bytes by"),
        ("\"packed_bytes\":", ","),
        ("\"bytes\":", ","),
        // What a fetch or a push copied.
        ("chunk, ", " bytes"),
        ("chunks, ", " bytes"),
    ] {
        let Some(end) = out.find(after) else { continue };
        let found = match before.starts_with('"') {
            true => out.find(before),
            false => out[..end].rfind(before),
        };
        let Some(start) = found.map(|at| at + before.len()) else {
            continue;
        };
        let number = |c: char| c.is_ascii_digit() || c == ',';
        let size = out[start..].chars().take_while(|&c| c.is_ascii_digit());
        let len = match before.starts_with('"') {
            true => size.count(),
            false => out[start..].chars().take_while(|&c| number(c)).count(),
        };
        out.replace_range(start..start + len, "N")
    }
    out
}
const OLD: &str = "loan,state,grade,rate\n\
    41,TX,A,3.5\n42,NY,B,4.16\n100,TX,C,3.95\n7,CA,A,2.5\n8,CA,B,\n9,WA,A,1.0\n";
const NEW: &str = "loan,state,rate,start\n\
    41,TX,3.5,2021-01-01\n42,NY,9.99,2021-03-01\n7,CA,2.5,2020-02-02\n8,CA,7,2020-02-03\n\
    11,\"a \"\"b\"\", c\",2,2024-01-01\n9,WA,1.25,2020-02-04\n";

#[test]
fn every_command_answers_the_same() {
    commands(Record::new(false))
}
#[test]
fn every_command_answers_the_same_in_colour() {
    commands(Record::new(true))
}
fn commands(mut r: Record) {
    r.say("Before there is a repository");
    r.run("status");
    r.run("status --json");
    r.run("init");
    r.run("init --json");
    r.run("log");
    r.run("log --json");
    r.run("status");
    r.run("status --json");
    r.run("commit -m nothing");
    r.run("diff");
    r.run("diff HEAD");
    r.say("Files and commits");
    r.write("loans.csv", OLD.as_bytes());
    r.write("sub/notes.txt", b"one\ntwo\n");
    r.write("sub/more/two words.txt", b"text\n");
    r.run("add loans.csv sub");
    r.run("add . --json");
    r.write("one.csv", b"a\n1\n");
    r.run("add one.csv --json");
    r.run("rm --cached --json -- one.csv");
    fs::remove_file(r.s.0.join("one.csv")).unwrap();
    r.run("add nothing-here");
    r.run("status");
    r.run("status --json");
    r.run("commit -m \"first version\"");
    r.run("status");
    r.write("loans.csv", NEW.as_bytes());
    fs::remove_file(r.s.0.join("sub/notes.txt")).unwrap();
    r.write("extra.csv", b"a,b\n1,2\n");
    r.run("add extra.csv");
    r.run("status");
    r.run("status --limit 1");
    r.run("status --json");
    r.run("status --exact");
    r.run("commit -m second");
    r.run("commit -m second");
    r.run("commit -m second --json");
    r.run("commit -m some -- never.csv");
    r.run("commit -m some --");
    r.write("one.csv", b"a\n1\n");
    r.run("commit -m some -- one.csv");
    fs::remove_file(r.s.0.join("one.csv")).unwrap();
    r.run("rm --cached -- sub/notes.txt");
    r.run("rm --cached -- sub/notes.txt");
    r.run("rm --cached --json -- sub/notes.txt");
    r.run("commit -a -m third --json");
    r.write("gvkey.dta", b"new");
    r.run("commit -a -m again");
    r.run("commit -a -m again --json");
    fs::remove_file(r.s.0.join("gvkey.dta")).unwrap();
    r.run("log");
    r.run("log --json");
    r.run("log -n 1");
    r.run("log --limit 1 --json");
    r.run("log --oneline");
    r.run("log -- sub/notes.txt");
    r.run("log -- never.csv");
    r.say("Back in time");
    r.run("checkout HEAD~1 -- .");
    r.run("checkout HEAD~1 --json -- .");
    r.run("checkout HEAD -- .");
    r.run("checkout --force HEAD --json -- .");
    r.run("checkout HEAD~1 --output - -- loans.csv");
    r.run("checkout HEAD~1 --output old.csv -- loans.csv");
    r.run("checkout HEAD~1 --output old.csv -- loans.csv");
    r.run("checkout HEAD~1 --output older.csv --json -- loans.csv");
    r.run("checkout HEAD~7");
    r.run("checkout HEAD -- never.csv");
    r.run("checkout HEAD --");
    r.run("revert HEAD~1");
    r.run("revert HEAD");
    r.run("revert HEAD --json");
    r.say("Care");
    r.run("verify");
    r.run("verify --json");
    r.run("gc --dry-run --json");
    r.run("gc");
    r.run("gc");
    r.run("gc --json");
    r.run("recover");
    r.run("recover --json");
    r.say("From a folder");
    r.write("loans.csv", b"changed\n");
    r.run_in("sub", "status");
    r.run_in("sub", "checkout HEAD -- ../loans.csv");
    r.run_in("sub", "checkout HEAD --json -- ../loans.csv");
    r.check("commands")
}
#[test]
fn branches_answer_the_same() {
    branches(Record::new(false))
}
#[test]
fn branches_answer_the_same_in_colour() {
    branches(Record::new(true))
}
fn branches(mut r: Record) {
    r.run("init");
    r.run("branch");
    r.run("branch --json");
    r.run("symbolic-ref HEAD");
    r.run("symbolic-ref --short HEAD --json");
    r.run("branch early");
    r.write("a.csv", b"id,x\n1,2\n");
    r.write("b.csv", b"id,y\n1,5\n");
    r.run("add a.csv b.csv");
    r.run("commit -m first");
    r.say("Branches");
    r.run("branch");
    r.run("branch work");
    r.run("branch work --json");
    r.run("branch bad..name");
    r.run("branch HEAD");
    r.run("branch extra nothing");
    r.run("branch extra HEAD --json");
    r.run("branch");
    r.run("branch -a --json");
    r.run("branch -m extra spare");
    r.run("branch -m spare work");
    r.run("branch -d spare --json");
    r.run("branch -d main");
    r.run("branch -d never");
    r.say("Going to one");
    r.run("switch work");
    r.run("switch work --json");
    r.run("switch never");
    r.run("switch");
    r.write("a.csv", b"id,x\n1,3\n");
    r.run("commit -a -m second");
    r.write("b.csv", b"id,y\n1,6\n");
    r.run("commit -a -m third");
    r.run("log --oneline");
    r.run("log main..work");
    r.run("log main..work --json");
    r.run("log main --oneline");
    r.run("switch main");
    r.run("switch -c work");
    r.run("branch -d work");
    r.run("switch -c fix work~1 --json");
    r.run("branch");
    r.write("a.csv", b"id,x\n1,9\n");
    r.run("status");
    r.run("switch main");
    r.run("switch main --json");
    r.run("restore a.csv");
    r.run("switch main");
    r.run("branch -d fix");
    r.run("branch -D fix");
    r.say("A commit and no branch");
    r.run("switch --detach work~1");
    r.run("symbolic-ref --short HEAD");
    r.run("symbolic-ref -q HEAD --json");
    r.run("commit -a -m again --json");
    r.run("branch");
    r.run("branch --json");
    r.run("checkout main");
    r.run("checkout work~2 --json");
    r.run("checkout -b study work");
    r.run("branch -D work");
    r.run("branch -m paper");
    r.say("Files of a commit");
    r.run("restore --source HEAD~1 b.csv");
    r.run("status");
    r.run("restore .");
    r.run("restore --source HEAD~2 --json .");
    r.run("restore never.csv");
    r.run("checkout HEAD -- .");
    r.run("checkout --force HEAD -- .");
    r.say("Names of commits");
    r.run("tag v1 main");
    r.run("tag -l");
    r.run("log --oneline");
    r.run("tag -d v1");
    r.run("tag --delete v1");
    r.say("Undoing a commit");
    r.run("revert HEAD~1");
    r.run("log --oneline");
    r.run("revert paper~2");
    r.write("a.csv", b"id,x\n1,4\n");
    r.run("commit -a -m fifth");
    r.run("revert paper~3 --json");
    r.run("revert main");
    r.say("A commit that is left behind");
    r.run("switch --detach");
    r.write("b.csv", b"id,y\n1,7\n");
    r.run("commit -a -m sixth");
    let log = r.s.ok(&["log", "--json", "-n", "1"]);
    let sixth: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    r.run("switch main");
    r.run(&format!("switch -c kept {}", sixth["id"].as_str().unwrap()));
    r.check("branches")
}
#[test]
fn the_index_answers_the_same() {
    index(Record::new(false))
}
#[test]
fn the_index_answers_the_same_in_colour() {
    index(Record::new(true))
}
fn index(mut r: Record) {
    r.run("init");
    r.write("a.csv", b"id,x\n1,2\n");
    r.write("b.csv", b"id,y\n1,5\n");
    r.write("raw/c.csv", b"id,z\n1,7\n");
    r.write("raw/run.log", b"a log\n");
    r.write(".dvnignore", b"*.log\n");
    r.say("What is not tracked");
    r.run("status");
    r.run("status -s");
    r.run("status --json");
    r.say("Staging");
    r.run("add a.csv");
    r.run("add a.csv");
    r.run("add a.csv --json");
    r.run("add raw/run.log");
    r.run("add never.csv");
    r.run("add");
    r.run("status");
    r.run("diff --staged");
    r.run("diff --staged --stat");
    r.run("commit -m first");
    r.write("a.csv", b"id,x\n1,3\n");
    r.run("add -u");
    r.write("a.csv", b"id,x\n1,4\n");
    r.run("status");
    r.run("status -s");
    r.run("status --json");
    r.run("diff");
    r.run("diff --staged");
    r.run("diff --cached --json");
    r.run("diff HEAD");
    r.run("diff --staged HEAD HEAD");
    r.run("add -A");
    r.run("add -A --json");
    r.run("add -A -u");
    r.run("status -s");
    r.say("Taking back what is staged");
    r.run("restore --staged b.csv");
    r.run("restore --staged b.csv");
    r.run("restore --staged --json raw");
    r.run("restore --staged never.csv");
    r.run("reset -- a.csv");
    r.run("status -s");
    r.run("restore a.csv");
    r.run("restore a.csv --json");
    r.run("restore never.csv");
    r.run("status -s");
    r.say("Commits");
    r.run("commit -m none");
    r.run("commit -m none --json");
    r.write("a.csv", b"id,x\n1,5\n");
    r.run("commit -m none");
    r.run("commit -a -m second -- a.csv");
    r.run("commit -a -m second");
    r.run("add b.csv raw");
    r.run("commit -m third --json");
    r.say("Removing");
    r.write("b.csv", b"id,y\n1,6\n");
    r.run("rm b.csv");
    r.run("rm --cached b.csv");
    r.run("status -s");
    r.run("add b.csv");
    r.run("rm raw");
    r.run("rm -r raw");
    r.run("rm -r raw");
    r.write("b.csv", b"id,y\n1,7\n");
    r.run("rm --cached b.csv");
    r.run("rm --cached b.csv --json");
    r.run("rm b.csv");
    r.run("rm -f b.csv --json");
    r.run("status");
    r.run("commit -m fourth");
    r.say("Going back");
    let log = r.s.ok(&["log", "--json", "-n", "1"]);
    let fourth: Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
    r.run("reset --soft HEAD~1");
    r.run("status -s");
    r.run("reset HEAD~1");
    r.run("reset --mixed HEAD --json");
    r.run("status -s");
    r.run("reset --hard HEAD~1");
    r.run("reset --hard --json");
    r.run("reset --soft --hard");
    r.run("reset --hard -- a.csv");
    r.run("reset never");
    r.run(&format!("reset --hard {}", fourth["id"].as_str().unwrap()));
    r.run("status");
    r.run("log --oneline");
    r.check("index")
}
#[test]
fn merging_answers_the_same() {
    merging(Record::new(false))
}
#[test]
fn merging_answers_the_same_in_colour() {
    merging(Record::new(true))
}
/// The other line is always committed before this one, so that the log has one order
/// whatever second each commit falls into.
fn merging(mut r: Record) {
    r.run("init");
    r.write("a.csv", b"id,x\n1,2\n2,3\n");
    r.write("b.csv", b"id,y\n1,5\n");
    r.write("c.csv", b"id,z\n1,7\n");
    r.run("add .");
    r.run("commit -m base");
    r.run("switch -c topic");
    r.write("a.csv", b"id,x\n1,2\n2,4\n");
    r.write("new.csv", b"id\n1\n");
    r.run("add .");
    r.run("commit -m topic");
    r.run("switch main");
    r.say("Moving forward");
    r.run("merge");
    r.run("merge --ff-only --no-ff topic");
    r.run("merge --continue topic");
    r.run("merge nowhere");
    r.run("merge --continue");
    r.run("merge --abort");
    r.run("merge --ff-only topic");
    r.run("merge topic");
    r.run("merge topic --json");
    r.say("Two lines of commits");
    r.run("switch -c side");
    r.write("a.csv", b"id,x\n1,2\n2,5\n");
    r.run("commit -a -m side");
    r.run("switch main");
    r.write("b.csv", b"id,y\n1,6\n");
    r.run("commit -a -m main");
    r.run("merge --ff-only side");
    r.run("merge side");
    r.run("log -n 2");
    r.run("log --graph -n 1");
    r.run("log --graph --oneline");
    r.run("log -n 1 --json");
    r.run("log --oneline HEAD^2");
    r.run("log --oneline HEAD^3");
    r.run("revert HEAD");
    r.say("Both sides changed a file");
    r.run("switch -c left");
    r.write("a.csv", b"id,x\n1,2\n2,6\n");
    r.write("left.csv", b"id\n1\n");
    r.run("add .");
    r.run("rm c.csv");
    r.run("commit -m left");
    r.run("switch main");
    r.write("a.csv", b"id,x\n1,9\n2,5\n");
    r.write("c.csv", b"id,z\n1,8\n");
    r.run("add c.csv");
    r.run("merge left");
    r.run("commit -a -m right");
    r.write("a.csv", b"not saved\n");
    r.run("merge left");
    r.run("restore a.csv");
    r.write("b.csv", b"id,y\n1,0\n");
    r.run("add b.csv");
    r.run("merge left");
    r.run("restore --staged --worktree b.csv");
    r.run("merge left");
    r.run("merge left --json");
    r.run("status");
    r.run("status -s");
    r.run("status --json");
    r.run("diff");
    r.run("diff --stat --json");
    r.run("diff --staged");
    r.run("diff --exit-code -- b.csv");
    r.run("diff --theirs");
    r.run("diff --ours");
    r.run("diff --base --json -- a.csv");
    r.run("diff --theirs -- b.csv");
    r.run("diff --theirs --ours");
    r.run("commit -m early");
    r.run("commit -a -m early --json");
    r.run("merge --continue");
    r.run("switch left");
    r.run("reset --soft HEAD");
    r.run("restore a.csv");
    r.run("restore --staged a.csv");
    r.run("restore --theirs a.csv");
    r.run("restore --ours a.csv --json");
    r.run("restore --theirs c.csv");
    r.run("restore --ours --theirs a.csv");
    r.say("Settling it");
    r.run("add .");
    r.run("status -s");
    r.write("a.csv", b"id,x\n1,9\n2,6\n");
    r.run("add a.csv");
    r.run("add c.csv --json");
    r.run("status");
    r.run("merge --continue");
    r.run("log -n 1");
    r.run("status");
    r.say("Giving one up");
    r.run("switch -c up");
    r.write("a.csv", b"id,x\n1,0\n");
    r.run("commit -a -m up");
    r.run("switch main");
    r.write("a.csv", b"id,x\n1,1\n");
    r.run("commit -a -m again");
    r.run("merge up -m \"both of them\"");
    r.write("a.csv", b"half done\n");
    r.run("merge --abort");
    r.run("merge --abort --json");
    r.run("status");
    r.run("merge up -m \"both of them\"");
    r.run("merge --abort --json");
    r.run("merge up -m \"both of them\"");
    r.run("reset --hard");
    r.run("merge up -m \"both of them\"");
    r.run("restore --theirs a.csv");
    r.run("add a.csv");
    r.run("commit -m \"theirs it is\"");
    r.run("log --oneline");
    r.run("fsck");
    r.check("merge")
}
#[test]
fn remotes_answer_the_same() {
    remotes(Record::new(false))
}
#[test]
fn remotes_answer_the_same_in_colour() {
    remotes(Record::new(true))
}
/// Ann always commits before Bob, whose commit is the first parent of the merge, so that
/// the log has one order whatever second each commit falls into.
fn remotes(mut r: Record) {
    r.home = "ann";
    r.say("A shared repository and two clones");
    r.run("init --bare shared.dvn");
    r.run("init --bare shared.dvn");
    r.run("clone shared.dvn ann");
    r.run("clone shared.dvn ann");
    r.run_in("ann", "status");
    r.run_in("ann", "push");
    r.write("ann/loans.csv", b"id,amount\n1,100\n2,200\n");
    r.run_in("ann", "add loans.csv");
    r.run_in("ann", "commit -m first");
    r.run_in("ann", "status");
    r.run_in("ann", "push");
    r.run_in("ann", "push --json");
    r.run_in("ann", "status");
    r.run("clone shared.dvn bob");
    r.run("clone --bare shared.dvn mirror.dvn --json");
    r.run("clone shared.dvn");
    r.run("clone nowhere");
    r.run("clone ftp://example.org/loans.dvn");
    r.say("Both change the same row");
    r.write("ann/loans.csv", b"id,amount\n1,100\n2,300\n");
    r.run_in("ann", "commit -a -m \"Ann changes row 2\"");
    r.run_in("ann", "push");
    r.write("bob/loans.csv", b"id,amount\n1,100\n2,250\n");
    r.run_in("bob", "commit -a -m \"Bob changes row 2\"");
    r.run_in("bob", "status");
    r.run_in("bob", "push");
    r.run_in("bob", "push --json");
    r.run_in("bob", "fetch");
    r.run_in("bob", "fetch");
    r.run_in("bob", "fetch --json");
    r.run_in("bob", "status");
    r.run_in("bob", "status --json");
    r.run_in("bob", "pull --ff-only");
    r.run_in("bob", "pull");
    r.run_in("bob", "merge origin/main");
    r.run_in("bob", "pull");
    r.run_in("bob", "status");
    r.write("bob/loans.csv", b"id,amount\n1,100\n2,275\n");
    r.run_in("bob", "add loans.csv");
    r.run_in("bob", "merge --continue");
    r.run_in("bob", "tag agreed");
    r.run_in("bob", "push --tags");
    r.run_in("bob", "push");
    r.run_in("ann", "pull --json");
    r.run_in("ann", "log --oneline");
    r.run_in("bob", "log --oneline");
    r.say("A branch that is new there, and one that goes");
    r.run_in("bob", "switch -c side");
    r.run_in("bob", "push");
    r.run_in("bob", "push origin side");
    r.run_in("bob", "push -u origin side");
    r.run_in("bob", "status");
    r.run_in("ann", "fetch");
    r.run_in("ann", "branch -a");
    r.run_in("bob", "push --delete origin side --json");
    r.run_in("bob", "push --delete origin side");
    r.run_in("bob", "push --delete origin main");
    r.run_in("ann", "fetch");
    r.run_in("ann", "fetch --prune");
    r.run_in("bob", "switch main");
    r.say("Commits that are not here");
    r.write("ann/loans.csv", b"id,amount\n1,100\n2,275\n3,50\n");
    r.run_in("ann", "commit -a -m \"Ann adds a row\"");
    r.run_in("ann", "push");
    r.run_in("bob", "reset --hard HEAD~1");
    r.run_in("bob", "push");
    r.run_in("bob", "pull");
    r.run_in("bob", "reset --hard HEAD~1");
    r.run_in("bob", "push --force");
    r.run_in("ann", "pull");
    r.run_in("ann", "status");
    r.run_in("ann", "push");
    r.say("The names of other repositories");
    r.run_in("bob", "remote");
    r.run_in("bob", "remote -v");
    r.run_in("bob", "remote --json");
    r.run_in("bob", "remote add second ../ann");
    r.run_in("bob", "remote add second ../ann");
    r.run_in("bob", "remote add far ftp://example.org/loans.dvn");
    r.run_in("bob", "remote add a/b ../ann");
    r.run_in("bob", "fetch --all");
    r.run_in("bob", "switch -c second/mine");
    r.run_in("bob", "remote rename second other --json");
    r.run_in("bob", "remote set-url other ../mirror.dvn");
    r.run_in("bob", "remote -v");
    r.run_in("bob", "push other main");
    r.run_in("bob", "remote remove other");
    r.run_in("bob", "remote remove other");
    r.run_in("bob", "fetch other");
    r.say("Who commits");
    r.run_in("bob", "config user.name");
    r.run_in("bob", "config user.name \"Grace Hopper\"");
    r.run_in("bob", "config user.email grace@example.org --json");
    r.run_in("bob", "config user.name");
    r.run_in("bob", "config user.name --json");
    r.run_in("bob", "config --list");
    r.run_in("bob", "config --list --json");
    r.run_in("bob", "config --unset user.name");
    r.run_in("bob", "config --unset user.email --json");
    r.run_in("bob", "config core.bare true");
    r.run_in("bob", "config");
    r.say("A repository without working files");
    r.run_in("shared.dvn", "status");
    r.run_in("shared.dvn", "add .");
    r.run_in("shared.dvn", "log --oneline -n 2");
    r.run_in("shared.dvn", "branch");
    r.run_in("shared.dvn", "tag");
    r.run_in("shared.dvn", "config --list");
    r.run_in("mirror.dvn", "fsck");
    r.check("remote")
}
#[test]
fn damage_is_told_the_same() {
    damage(Record::new(false))
}
#[test]
fn damage_is_told_the_same_in_colour() {
    damage(Record::new(true))
}
fn damage(mut r: Record) {
    r.run("init");
    r.write("a.csv", b"a,b\n1,2\n");
    r.write("b.csv", b"a,b\n3,4\n");
    r.run("add a.csv b.csv");
    r.run("commit -m first");
    let packs = r.s.0.join(".dvn/packs");
    let mut packs = fs::read_dir(packs).unwrap().map(|p| p.unwrap().path());
    let pack = packs.find(|p| p.extension().is_some_and(|e| e == "pack"));
    let pack = pack.unwrap();
    let mut bytes = fs::read(&pack).unwrap();
    // The first byte of the first piece.
    bytes[44] ^= 1;
    fs::write(pack, bytes).unwrap();
    r.run("verify");
    r.run("verify --json");
    r.check("damage")
}
#[test]
fn every_view_of_changes_stays_the_same() {
    changes(Record::new(false))
}
#[test]
fn every_view_of_changes_stays_the_same_in_colour() {
    changes(Record::new(true))
}
fn changes(mut r: Record) {
    r.write("loans.csv", OLD.as_bytes());
    r.write("words.txt", b"one\ntwo\nthree\n");
    r.write("bytes.bin", &[0, 1, 2, 3]);
    r.write("same.csv", b"a,b\n1,2\n");
    let mut every: String = (0..150).map(|n| format!("{n},{n}\n")).collect();
    r.write("every.csv", format!("id,value\n{every}").as_bytes());
    let long = "x".repeat(70);
    r.write("long.csv", format!("id,text\n1,{long}1\n").as_bytes());
    r.run("init");
    r.run("add .");
    r.run("commit -m first");
    r.write("loans.csv", NEW.as_bytes());
    r.write("words.txt", b"one\n2\nthree");
    r.write("bytes.bin", &[0, 1, 9, 3, 4]);
    every = (0..150).map(|n| format!("{n},{}\n", n + 1)).collect();
    r.write("every.csv", format!("id,value\n{every}").as_bytes());
    r.write("long.csv", format!("id,text\n1,{long}2\n").as_bytes());
    r.write("new.csv", b"a\n1\n");
    r.run("add new.csv");
    r.run("diff");
    r.run("diff --json -- loans.csv words.txt bytes.bin long.csv new.csv same.csv");
    r.run("diff --limit 0");
    r.run("diff --limit 0 --json");
    for only in [
        "--limit 2",
        "--limit 2 --json",
        "--changes 2:3",
        "--changes 2: --limit 1",
        "--changes 4 --full",
        "--changes 90:",
        "--full",
        "--only added",
        "--only removed --json",
        "--only changed --limit 1",
        "--changed-in state",
        "--changed-in 3 --json",
        "--changed-in rate --only changed --columns loan,rate",
        "--columns loan,start --json",
        "--columns nothing",
        "--key loan",
        "--key loan --rename grade start --limit 1",
        "--key state",
        "--key Loan",
        "--key loan --tolerance 1 --json",
        "--width 40",
        "--stat",
        "--stat --json",
        "--regions",
        "--regions --json",
        "--bytes",
        "--bytes --json",
        "--exit-code",
        "--color always",
    ] {
        r.run(&format!("diff {only} -- loans.csv"))
    }
    r.run("diff --changes 6:8 -- every.csv");
    r.run("diff --full --limit 1 -- every.csv");
    r.run("diff --full -- long.csv words.txt");
    r.run("diff --color always -- words.txt");
    r.run("diff --exit-code -- same.csv");
    r.run("diff -- same.csv --json");
    r.run("diff --json -- same.csv");
    r.run("commit -a -m second");
    r.run("diff");
    r.run("diff --json");
    r.run("diff HEAD~1 HEAD -- loans.csv");
    r.run("diff HEAD~1 -- loans.csv");
    r.run("diff HEAD~1:loans.csv HEAD:loans.csv --limit 1");
    r.run("diff --files loans.csv same.csv");
    r.run("diff --files loans.csv loans.csv");
    r.run("diff --files loans.csv nothing.csv");
    r.run("diff loans.csv");
    r.run("diff loans.csv same.csv");
    r.run("diff -- nothing.csv");
    r.run("diff --stat --only added");
    r.check("diff")
}
/// Numbers of all kinds in every format of tables.
fn sample(edited: bool) -> Numbers {
    let column = |name: &str, cells: [f64; 5]| (name.to_string(), cells.to_vec());
    let price = if edited { 0.1 } else { 2.5 };
    vec![
        column("firm", [1.0, 2.0, 3.0, 4.0, 5.0]),
        column("price", [price, -0.25, 1e300, 1.0 / 3.0, 0.0]),
        column("volume", [1e15, 123_456_789.0, 0.0, -1.0, 1e-9]),
    ]
}
#[test]
fn every_kind_of_file_is_shown_the_same() {
    kinds(Record::new(false))
}
#[test]
fn every_kind_of_file_is_shown_the_same_in_colour() {
    kinds(Record::new(true))
}
fn kinds(mut r: Record) {
    let trades = [false, true].map(|edited| {
        let mut trades = Trades::new(8);
        if edited {
            trades.venue[1] = "n";
            trades.remove(4)
        }
        trades.file(5, true)
    });
    let files = |edited: bool| {
        [
            ("t.sas7bdat", sas(&sample(edited))),
            ("packed.sas7bdat", sas_char(&sample(edited))),
            ("t.dta", stata(&sample(edited))),
            ("t.rds", rds(&sample(edited))),
            ("t.parquet", trades[usize::from(edited)].clone()),
        ]
    };
    files(false).iter().for_each(|(name, d)| r.write(name, d));
    let rows: String = (1..=30).map(|n| format!("{n},name {n}\n")).collect();
    r.write("rows.csv", format!("id,name\n{rows}").as_bytes());
    r.write("words.txt", b"no table\n\n\tat all\x1b[2J\n");
    r.write("latin.csv", b"id,name\n1,Jos\xe9\n2\n3,x,y\n");
    r.write("empty.csv", b"");
    r.write("bytes.bin", &[0, 1, 2, 3]);
    r.write("broken.parquet", b"PAR1\0\0\0\0PAR1");
    for name in [
        "rows.csv",
        "words.txt",
        "latin.csv",
        "empty.csv",
        "bytes.bin",
        "broken.parquet",
        "t.sas7bdat",
        "packed.sas7bdat",
        "t.dta",
        "t.rds",
        "t.parquet",
    ] {
        r.run(&format!("show {name}"));
        r.run(&format!("show {name} --json --limit 3"))
    }
    for more in [
        "--limit 0",
        "--limit 0 --json",
        "--rows 3:4",
        "--rows 30:",
        "--rows 1:2 --json",
        "--rows 31 --full",
        "--rows 40:50",
        "--rows 0:5",
        "--rows 5:4",
        "--columns name --limit 2",
        "--columns 2,id --limit 2 --json",
        "--columns nothing",
    ] {
        r.run(&format!("show rows.csv {more}"))
    }
    r.run("show t.dta --rows 2:3 --columns price --full");
    r.run("show t.parquet --rows 6: --json");
    r.run("show nothing.csv");
    r.run("show nothing.csv --json");
    r.run("init");
    r.run("add t.sas7bdat packed.sas7bdat t.dta t.parquet rows.csv");
    r.run("commit -m first");
    files(true).iter().for_each(|(name, d)| r.write(name, d));
    r.run("show HEAD:t.dta --limit 1");
    r.run("show HEAD:nothing.csv");
    r.run("show HEAD~4:t.dta");
    r.run("diff");
    r.run("diff --json");
    r.check("show")
}
#[test]
fn help_stays_the_same() {
    help(Record::new(false))
}
#[test]
fn help_stays_the_same_in_colour() {
    help(Record::new(true))
}
fn help(mut r: Record) {
    r.run("--help");
    for name in [
        "init", "add", "rm", "status", "commit", "log", "show", "diff", "branch", "switch",
        "restore", "checkout", "revert", "verify", "recover", "gc", "tag", "git", "git on",
        "git off",
    ] {
        r.run(&format!("{name} --help"))
    }
    r.run("symbolic-ref --help");
    r.run("nonsense");
    r.run("nonsense --json");
    r.run("diff --limit few --json");
    r.run("commit");
    r.check("help")
}

/// Every command that an error suggests runs as it is written, and does what it is for.
#[test]
fn advice_can_be_followed() {
    let make = || {
        let s = Sandbox::new();
        let write = |name: &str, text: &str| fs::write(s.0.join(name), text).unwrap();
        fs::create_dir(s.0.join("sub")).unwrap();
        s.ok(&["init"]);
        for name in ["a.csv", "two $words.csv", "sub/it's.csv"] {
            write(name, "id,v\n1,2\n");
            s.ok(&["add", "--", name]);
        }
        s.ok(&["commit", "-a", "-m", "first"]);
        write("a.csv", "id,v\n1,3\n");
        s.ok(&["commit", "-a", "-m", "second"]);
        s
    };
    type Spoil = fn(&Path);
    let edit: Spoil = |root| {
        for name in ["a.csv", "two $words.csv", "sub/it's.csv"] {
            fs::write(root.join(name), "id,v\n1,4\n").unwrap()
        }
    };
    let lose: Spoil = |root| {
        fs::remove_file(root.join("two $words.csv")).unwrap();
    };
    let untrack: Spoil = |root| {
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(["rm", "--cached", "--", "a.csv"])
            .current_dir(root)
            .status();
        assert!(out.unwrap().success());
    };
    let leave: Spoil = |root| fs::remove_dir_all(root.join(".dvn")).unwrap();
    let nothing: Spoil = |_| {};
    let mut followed = 0;
    for (spoil, folder, args, name, count) in [
        (
            edit,
            "",
            &["checkout", "HEAD~1", "--", "."][..],
            "pending-changes",
            2,
        ),
        (
            edit,
            "sub",
            &["checkout", "HEAD~1", "--", "."],
            "pending-changes",
            3,
        ),
        (
            edit,
            "",
            &["checkout", "HEAD", "--", "two $words.csv"],
            "pending-changes",
            2,
        ),
        (
            edit,
            "sub",
            &["checkout", "HEAD", "--", "it's.csv"],
            "pending-changes",
            3,
        ),
        (edit, "", &["revert", "HEAD"], "pending-changes", 1),
        (lose, "", &["commit", "-m", "x"], "nothing-staged", 2),
        (lose, "sub", &["commit", "-m", "x"], "nothing-staged", 2),
        (lose, "", &["revert", "HEAD"], "pending-changes", 2),
        (nothing, "", &["revert", "HEAD~1"], "conflict", 1),
        (
            untrack,
            "",
            &["checkout", "HEAD~1", "--", "."],
            "destination-exists",
            1,
        ),
        (nothing, "", &["diff", "HEAD~5"], "unknown-revision", 1),
        (nothing, "", &["show", "HEAD:no.csv"], "unknown-path", 1),
        (nothing, "", &["diff", "--", "no.csv"], "unknown-path", 1),
        (
            nothing,
            "",
            &["checkout", "HEAD", "--", "no"],
            "unknown-path",
            1,
        ),
        (nothing, "", &["diff", "a.csv"], "unknown-revision", 2),
        (
            nothing,
            "",
            &["diff", "a.csv", "sub/it's.csv"],
            "unknown-revision",
            2,
        ),
        (
            nothing,
            "sub",
            &["diff", "--changed-in", "no", "HEAD~1", "HEAD"],
            "unknown-column",
            2,
        ),
        (
            nothing,
            "sub",
            &["show", "it's.csv", "--columns", "no"],
            "unknown-column",
            1,
        ),
        (leave, "sub", &["status"], "not-a-repository", 1),
    ] {
        // The option --json is no file.
        let args = match args.iter().position(|arg| *arg == "--") {
            Some(at) => [&["--json"], &args[..at], &args[at..]].concat(),
            None => args.to_vec(),
        };
        let ask = |s: &Sandbox| {
            let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
                .args(&args)
                .args((!args.contains(&"--json")).then_some("--json"))
                .current_dir(s.0.join(folder))
                .output();
            String::from_utf8(out.unwrap().stderr).unwrap()
        };
        let s = make();
        spoil(&s.0);
        let error: Value = serde_json::from_str(&ask(&s)).unwrap();
        assert_eq!(error["error"], name, "{args:?}: {error}");
        let next = error["next"].as_array().unwrap();
        assert_eq!(next.len(), count, "{args:?}: {error}");
        let commands: Vec<&str> = next
            .iter()
            .map(|n| n["command"].as_str().unwrap())
            .collect();
        let (enter, commands) = match commands[0].starts_with("cd ") {
            true => (commands[0], &commands[1..]),
            false => ("", &commands[..]),
        };
        for command in commands {
            let s = make();
            spoil(&s.0);
            // Its folder has another name.
            let error: Value = serde_json::from_str(&ask(&s)).unwrap();
            let enter = match enter {
                "" => String::new(),
                _ => format!("{}; ", error["next"][0]["command"].as_str().unwrap()),
            };
            let out = shell(&format!("{enter}{command}"), &s.0.join(folder));
            assert!(
                out.status.success(),
                "{args:?} suggests {command}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            followed += 1
        }
    }
    assert!(followed > 20)
}
/// Run a line as a person or an agent does, with this dvn.
fn shell(line: &str, folder: &Path) -> std::process::Output {
    let dvn = Path::new(env!("CARGO_BIN_EXE_dvn")).parent().unwrap();
    let paths = std::env::var_os("PATH").unwrap();
    let paths = std::iter::once(dvn.to_path_buf()).chain(std::env::split_paths(&paths));
    let mut command = match cfg!(windows) {
        true => {
            let mut c = Command::new("powershell");
            c.args(["-NoProfile", "-NonInteractive", "-Command"]);
            c.arg(format!("{line}; exit $LASTEXITCODE"));
            c
        }
        false => {
            let mut c = Command::new("sh");
            c.args(["-c", line]);
            c
        }
    };
    let command = command.env("PATH", std::env::join_paths(paths).unwrap());
    command.current_dir(folder).output().unwrap()
}

type Row = Vec<Value>;
fn lines(text: &str) -> Vec<Value> {
    let lines: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let end = lines.last().unwrap();
    assert_eq!((&end["type"], &end["schema"]), (&"end".into(), &2.into()));
    lines
}
fn rows(lines: &[Value]) -> Vec<&Value> {
    lines.iter().filter(|line| line["type"] == "row").collect()
}
fn values(row: &Value) -> Row {
    row.as_array().unwrap().clone()
}
/// Long comparisons of every format: the old rows and the changes give the new rows, and
/// what is shown in parts or with a filter is the same as in the whole.
fn parts_add_up(name: &str, old: Vec<u8>, new: Vec<u8>, column: &str) {
    let s = Sandbox::new();
    let files = [format!("old.{name}"), format!("new.{name}")];
    fs::write(s.0.join(&files[0]), old).unwrap();
    fs::write(s.0.join(&files[1]), new).unwrap();
    let diff = |more: &[&str]| s.ok(&[&["diff", "--files", &files[0], &files[1]], more].concat());
    let text = diff(&["--json"]);
    for limits in [["--threads", "1"], ["--memory", "32MiB"]] {
        assert_eq!(
            diff(&["--json", limits[0], limits[1]]),
            text,
            "{name} {limits:?}"
        )
    }
    let whole = lines(&text);
    let file = &whole[0];
    let all = rows(&whole);
    let count = |what: &str| file[what].as_u64().unwrap() as usize;
    let of = |what: &str| all.iter().filter(|r| r["change"] == what).count();
    assert!(all.len() > 1000, "{name}: {}", all.len());
    for what in ["added", "removed", "changed"] {
        assert_eq!(count(what), of(what), "{name} {what}")
    }
    assert_eq!((count("matching"), count("shown")), (all.len(), all.len()));
    assert!((1..).zip(&all).all(|(n, row)| row["n"] == n));

    // The changes are exact and complete.
    let show = |n: usize| lines(&s.ok(&["show", &files[n], "--json"]));
    let tables = [show(0), show(1)];
    let first = |n: usize| {
        let row = rows(&tables[n])[0];
        let unit = if row["line"].is_null() { "row" } else { "line" };
        (unit, row[unit].as_u64().unwrap() as usize)
    };
    let (unit, start) = first(0);
    let was: Vec<Row> = rows(&tables[0])
        .iter()
        .map(|r| values(&r["values"]))
        .collect();
    let now: Vec<Row> = rows(&tables[1])
        .iter()
        .map(|r| values(&r["values"]))
        .collect();
    let (mut made, mut at) = (Vec::new(), 0);
    let at_of = |row: &Value, side: &str| {
        let place = row[format!("{side}_{unit}")].as_u64();
        place.map(|n| n as usize - start)
    };
    for row in &all {
        match (at_of(row, "old"), at_of(row, "new")) {
            (Some(from), to) => {
                made.extend_from_slice(&was[at..from]);
                assert_eq!(values(&row["old"]), was[from], "{name} {row}");
                at = from + 1;
                if let Some(to) = to {
                    assert_eq!(made.len(), to, "{name} {row}");
                    made.push(values(&row["new"]))
                }
            }
            (None, to) => {
                let same = to.unwrap() - made.len();
                made.extend_from_slice(&was[at..at + same]);
                at += same;
                made.push(values(&row["new"]))
            }
        }
    }
    made.extend_from_slice(&was[at..]);
    assert!(made == now, "{name}: the changes do not give the new rows");

    // Parts and filters.
    let same = |more: &[&str], expected: Vec<&&Value>| {
        let some = lines(&diff(&[&["--json"], more].concat()));
        let found = rows(&some);
        assert!(found.iter().eq(expected), "{name} {more:?}");
        // The counts are always about everything.
        for what in ["added", "removed", "changed"] {
            assert_eq!(some[0][what], file[what])
        }
        assert_eq!(some[0]["shown"], found.len());
        let end = some.last().unwrap();
        assert_eq!(end["complete"], found.len() == all.len(), "{name} {more:?}");
    };
    for (from, to) in [(1, 1), (1, 100), (77, 1077), (all.len() - 3, all.len() + 9)] {
        let part = all.iter().skip(from - 1).take(to + 1 - from);
        same(&["--changes", &format!("{from}:{to}")], part.collect())
    }
    same(&["--changes", "500:"], all.iter().skip(499).collect());
    same(&["--limit", "7"], all.iter().take(7).collect());
    same(&["--limit", "0"], Vec::new());
    for what in ["added", "removed", "changed"] {
        let part = all.iter().filter(|r| r["change"] == what);
        same(&["--only", what], part.collect());
        let part = all.iter().filter(|r| r["change"] == what);
        let part = part.filter(|r| (200..=900).contains(&r["n"].as_u64().unwrap()));
        same(
            &["--only", what, "--changes", "200:900", "--limit", "9"],
            part.take(9).collect(),
        )
    }
    let columns = file["columns"].as_array().unwrap();
    let place = columns.iter().position(|c| c["name"] == column).unwrap();
    let differs = |row: &Value| {
        let differs = row["differs"].as_array();
        differs.is_some_and(|d| d.contains(&place.into()))
    };
    let part: Vec<_> = all.iter().filter(|r| differs(r)).collect();
    assert_eq!(columns[place]["changed"], part.len(), "{name}");
    assert!(!part.is_empty() && part.len() < all.len());
    same(&["--changed-in", column], part);
    // Some columns only.
    let some = lines(&diff(&["--json", "--columns", column]));
    let found = rows(&some);
    assert_eq!(found.len(), all.len());
    for (one, row) in found.iter().zip(&all) {
        for side in ["old", "new"] {
            let at = columns[place][side].as_u64().unwrap() as usize;
            if !row[side].is_null() {
                assert_eq!(values(&one[side]), [row[side][at].clone()], "{name}")
            }
        }
    }

    // The way through the text that each page names leads past every change once.
    let numbers = |text: &str| -> Vec<u64> {
        let number = |line: &str| {
            let mut words = line.strip_prefix("  ")?.split_whitespace();
            let number = words.next()?.replace(',', "").parse().ok()?;
            words.next()?.replace(',', "").parse::<u64>().ok()?;
            matches!(words.next()?, "->" | "+++" | "---").then_some(number)
        };
        text.lines().filter_map(number).collect()
    };
    let mut seen = Vec::new();
    let mut page = diff(&["--limit", "400"]);
    loop {
        seen.extend(numbers(&page));
        let Some((_, next)) = page.split_once("Next: ") else {
            break;
        };
        let next: Vec<&str> = next.lines().next().unwrap().split(' ').collect();
        page = diff(&next)
    }
    assert!(seen.into_iter().eq(1..=all.len() as u64), "{name}")
}
/// A table and a later version of it: rows came, went and changed.
fn versions() -> [Numbers; 2] {
    let old = super::numbers(9_000);
    let mut new = old.clone();
    for (_, cells) in &mut new {
        cells.drain(2_000..2_300);
        cells.splice(5_000..5_000, (0..200).map(|n| f64::from(n) - 0.5));
    }
    for n in (0..8_900).step_by(7) {
        new[2].1[n] += 1.0
    }
    for n in (0..8_900).step_by(63) {
        new[4].1[n] = -1.0
    }
    [old, new]
}
#[test]
fn parts_of_text_add_up() {
    let text = |table: &Numbers| {
        let names: Vec<&str> = table.iter().map(|(name, _)| &name[..]).collect();
        let row = |n: usize| {
            let cells: Vec<String> = table.iter().map(|(_, c)| c[n].to_string()).collect();
            format!("{}\r\n", cells.join(","))
        };
        let rows: String = (0..table[0].1.len()).map(row).collect();
        format!("{}\r\n{rows}", names.join(",")).into_bytes()
    };
    let [old, new] = versions().map(|v| text(&v));
    parts_add_up("csv", old, new, "size")
}
#[test]
fn parts_of_stata_and_sas_files_add_up() {
    for (name, write) in [
        ("dta", stata as fn(&Numbers) -> Vec<u8>),
        ("sas7bdat", sas),
        ("sas7bdat", sas_char),
    ] {
        let [old, new] = versions().map(|v| write(&v));
        parts_add_up(name, old, new, "size")
    }
}
#[test]
fn parts_of_parquet_files_add_up() {
    let old = Trades::new(9_000);
    let mut new = old.clone();
    for n in (0..9_000).step_by(6) {
        new.price[n] = new.price[n].map_or(Some(1.0), |_| None)
    }
    for n in (0..9_000).step_by(50) {
        new.venue[n] = "new"
    }
    (0..40).for_each(|n| new.remove(n * 100));
    new.tags[500] = 123;
    parts_add_up(
        "parquet",
        old.file(4_000, true),
        new.file(3_000, false),
        "venue",
    )
}
