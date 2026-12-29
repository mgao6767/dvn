//! What people, scripts and agents rely on: the exact output of every command, advice that
//! works when it is followed, and parts of a long answer that add up to the whole.
//!
//! The files next to this one hold the output, byte for byte, on every system. If a change
//! of it is meant, run the tests with DVN_BLESS=1, read what changed in these files, and
//! say so in the change log. See docs/interface.md for what may change at all.

mod commands;
mod views;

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
