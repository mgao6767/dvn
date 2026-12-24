//! What the commands about locks, tags and Git answer, as text and as JSON.
use rdv_core::{Lock, LockState, LockedFile, Tag, json, json::Object};
use std::fmt::Write;

/// Files in a list for a person, if nothing else is asked for.
const LISTED: u64 = 100;
/// Files that are named within a sentence.
const NAMED: usize = 5;

/// 1234567 as 1,234,567.
pub fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (at, c) in digits.chars().enumerate() {
        if at != 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',')
        }
        out.push(c)
    }
    out
}
pub fn files(count: u64) -> String {
    let s = if count == 1 { "" } else { "s" };
    format!("{} file{s}", group(count))
}
/// What can be done, as errors say it.
fn steps(out: &mut String, next: &[(&'static str, String)]) {
    let width = next.iter().map(|(what, _)| what.len() + 1).max();
    let width = width.unwrap_or(0);
    for (what, command) in next {
        let _ = writeln!(out, "  {:width$} {command}", format!("{what}:"));
    }
}
fn steps_json(next: &[(&'static str, String)]) -> String {
    json::list(next.iter().map(|(purpose, command)| {
        let (purpose, command) = (json::quote(purpose), json::quote(command));
        format!("{{\"purpose\":{purpose},\"command\":{command}}}")
    }))
}
fn quoted(all: &[String]) -> String {
    json::list(all.iter().map(|text| json::quote(text)))
}
/// Lines before the last one, which says that the answer is whole.
fn whole(mut out: String, end: &Object) -> String {
    let _ = writeln!(out, "{}", end.line());
    out
}

// ---- Locks ----

/// How the files on the disk compare with the lock.
pub struct LockStatus {
    pub files: Vec<LockedFile>,
    /// What the repository tracks, if there is one.
    pub tracked: Option<Vec<String>>,
}
/// Files that one suggested command names.
pub const WORDS: usize = 20;
/// The end of a command that is about these files.
fn words(files: &[&LockedFile]) -> String {
    let all = files.iter().take(WORDS);
    let all: Vec<String> = all.map(|f| rdv_core::word(&f.path)).collect();
    format!("-- {}", all.join(" "))
}
impl LockStatus {
    pub fn different(&self) -> u64 {
        let all = self.files.iter();
        all.filter(|f| f.state != LockState::Same).count() as u64
    }
    pub fn text(&self, lock: &Lock, limit: Option<u64>) -> String {
        let (all, count) = (self.files.len() as u64, self.different());
        let mut out = match count {
            0 => format!("same: {}\n", files(all)),
            _ => format!("different: {} of {}\n", group(count), files(all)),
        };
        let named = |f: &LockedFile| lock.files.contains_key(&f.path);
        let here = |f: &LockedFile| self.tracked.is_none() || f.held || !named(f);
        let wrong = || self.files.iter().filter(|f| f.state != LockState::Same);
        let limit = limit.unwrap_or(LISTED);
        let shown = || wrong().take(usize::try_from(limit).unwrap_or(usize::MAX));
        let width = shown().map(|f| f.state.name().len()).max().unwrap_or(0);
        for file in shown() {
            let note = match (named(file), here(file)) {
                (false, _) => "  (not in the lock)",
                (_, false) => "  (not held here)",
                _ => "",
            };
            let _ = writeln!(
                out,
                "  {:width$}  {}{note}",
                file.state.name(),
                rdv_core::visible(&file.path)
            );
        }
        if limit < count {
            let _ = writeln!(
                out,
                "  {} of {} files listed. All of them: --json",
                group(limit),
                group(count)
            );
        }
        let same = self.files.iter().filter(|f| f.state == LockState::Same);
        let loose = same.filter(|f| !here(f)).count() as u64;
        if loose != 0 {
            let (is, it) = if loose == 1 {
                ("is", "it")
            } else {
                ("are", "them")
            };
            let _ = writeln!(
                out,
                "  {} {is} as the lock says, but this repository does not hold {it}",
                files(loose)
            );
        }
        steps(&mut out, &self.next(&named, loose != 0));
        out
    }
    /// What can be done. Each of these commands does its work as the files are now.
    fn next(
        &self,
        named: &dyn Fn(&LockedFile) -> bool,
        loose: bool,
    ) -> Vec<(&'static str, String)> {
        let mut next = Vec::new();
        let Some(tracked) = &self.tracked else {
            return next;
        };
        let pick = |fit: &dyn Fn(&LockedFile) -> bool| -> Vec<&LockedFile> {
            self.files.iter().filter(|f| fit(f)).collect()
        };
        let changed = pick(&|f| f.state == LockState::Changed);
        let back = pick(&|f| {
            let wrong = !matches!(f.state, LockState::Same | LockState::Changed);
            wrong && (f.held || !named(f))
        });
        if !back.is_empty() {
            // One file that is not held here, or that would be lost, stops the whole.
            let all = changed.is_empty() && !self.files.iter().any(|f| named(f) && !f.held);
            let command = match all {
                true => "rdv checkout --lock".into(),
                false => format!("rdv checkout --lock {}", words(&back)),
            };
            next.push(("go back to the lock", command))
        }
        let free = |f: &LockedFile| named(f) && tracked.binary_search(&f.path).is_err();
        let new = pick(&|f| f.state != LockState::Missing && free(f));
        // A commit without a file that is not here would take it out of the lock.
        let whole = !self
            .files
            .iter()
            .any(|f| named(f) && f.state == LockState::Missing);
        if loose || !changed.is_empty() {
            if !new.is_empty() {
                next.push(("track what is here", format!("rdv add {}", words(&new))))
            }
            // Files of another branch would come with a commit of everything.
            let other = self.files.iter().any(|f| f.state == LockState::Other);
            let mine = pick(&|f| match f.state {
                LockState::Same => !f.held,
                state => state == LockState::Changed,
            });
            let which = match other || !whole {
                true => words(&mine),
                false => String::new(),
            };
            let command = format!("rdv commit -m \"...\" {which}");
            next.push(("keep what is here", command.trim_end().into()))
        }
        let lost = pick(&|f| f.state == LockState::Changed && f.held);
        if !lost.is_empty() {
            let command = format!("rdv checkout --lock --force {}", words(&lost));
            next.push(("destroy the changes", command))
        }
        next
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        for file in &self.files {
            let mut line = Object::new("file");
            line.text("path", &file.path)
                .text("state", file.state.name())
                .flag("held", file.held);
            let _ = writeln!(out, "{}", line.line());
        }
        let different = self.different();
        let mut end = json::end();
        end.number("files", self.files.len() as u64)
            .number("different", different)
            .flag("same", different == 0);
        whole(out, &end)
    }
}

// ---- .gitignore ----

/// Files of `add` that Git tracks as well.
#[derive(Default)]
pub struct Shared {
    /// They were found in a folder, so they stay with Git.
    pub skipped: Vec<String>,
    /// They were named, so rdv tracks them too.
    pub both: Vec<String>,
    pub next: Vec<(&'static str, String)>,
}
impl Shared {
    pub fn text(&self) -> String {
        let mut out = String::new();
        if !self.skipped.is_empty() {
            let (count, names) = (files(self.skipped.len() as u64), some(&self.skipped));
            let _ = writeln!(out, "  skipped: {count} that Git keeps: {names}");
        }
        if !self.both.is_empty() {
            let _ = writeln!(out, "  Git tracks data files itself: {}", some(&self.both));
        }
        steps(&mut out, &self.next);
        out
    }
    /// Lines that come before those of the command.
    pub fn json(&self) -> String {
        let mut out = String::new();
        for (kind, all) in [("skipped", &self.skipped), ("tracked_by_git", &self.both)] {
            for path in all {
                let mut line = Object::new(kind);
                line.text("path", path);
                match kind {
                    "skipped" => line.text("reason", "kept by Git"),
                    _ => line.raw("next", &steps_json(&self.next)),
                };
                let _ = writeln!(out, "{}", line.line());
            }
        }
        out
    }
}

/// Files that Git ignores since this command, for the end of a text.
pub fn ignored(files: &[String]) -> String {
    match files {
        [] => String::new(),
        _ => format!("  added to .gitignore: {}\n", some(files)),
    }
}
/// The same as lines that come before those of the command.
pub fn ignored_json(files: &[String]) -> String {
    let mut out = String::new();
    for path in files {
        let mut line = Object::new("ignored");
        let _ = writeln!(out, "{}", line.text("path", path).line());
    }
    out
}
/// The first of some names, and how many more there are.
fn some(all: &[String]) -> String {
    let first = all.iter().take(NAMED);
    let mut out = first
        .map(|name| rdv_core::visible(name))
        .collect::<Vec<_>>()
        .join(", ");
    if all.len() > NAMED {
        let _ = write!(out, " and {} more", group((all.len() - NAMED) as u64));
    }
    out
}

// ---- Git ----

/// What became of a file or a setting.
pub enum Mark {
    Written,
    Removed,
    Unchanged,
    /// It is not rdv's. This is what rdv would write into it, or take out of it.
    Kept(String),
}
impl Mark {
    fn name(&self) -> &'static str {
        match self {
            Self::Written => "written",
            Self::Removed => "removed",
            Self::Unchanged => "unchanged",
            Self::Kept(_) => "kept",
        }
    }
    fn changed(&self) -> bool {
        matches!(self, Self::Written | Self::Removed)
    }
}
/// What `git on` or `git off` did.
pub struct Connected {
    on: bool,
    files: Vec<(String, Mark)>,
    pub settings: Vec<(&'static str, Mark)>,
    /// Whether the lock is new, or for `off` whether it is there.
    pub first: bool,
    /// Whether the hooks are in a folder that is not of this repository.
    pub outside: bool,
    pub ignored: Vec<String>,
    /// Data files that Git tracks.
    pub in_git: Vec<String>,
    /// Data files that a commit of Git holds.
    pub in_history: Vec<String>,
    pub next: Vec<(&'static str, String)>,
}
impl Connected {
    pub fn new(on: bool) -> Self {
        Self {
            on,
            files: Vec::new(),
            settings: Vec::new(),
            first: false,
            outside: false,
            ignored: Vec::new(),
            in_git: Vec::new(),
            in_history: Vec::new(),
            next: Vec::new(),
        }
    }
    pub fn file(&mut self, path: &str, mark: Mark) {
        self.files.push((path.into(), mark))
    }
    fn changed(&self) -> bool {
        let settings = self.settings.iter().any(|(_, mark)| mark.changed());
        settings || self.files.iter().any(|(_, mark)| mark.changed())
    }
    pub fn text(&self) -> String {
        let mut out = match (self.on, self.changed()) {
            (true, true) => "on: Git commits say which data they belong to\n",
            (true, false) => "on already: nothing changed\n",
            (false, true) => "off: Git and rdv are apart again\n",
            (false, false) => "off already: nothing changed\n",
        }
        .to_string();
        for (path, mark) in self.files.iter().filter(|(_, mark)| mark.changed()) {
            let _ = writeln!(out, "  {}  {path}", mark.name());
        }
        for (name, mark) in self.settings.iter().filter(|(_, mark)| mark.changed()) {
            let place = "in the configuration of this clone";
            let _ = writeln!(out, "  {}  {name} {place}", mark.name());
        }
        out += &ignored(&self.ignored);
        if self.on && self.first {
            out += "  whoever sees the Git repository sees the names, sizes and IDs of the data files\n"
        }
        if !self.in_git.is_empty() {
            let _ = writeln!(
                out,
                "  Git tracks data files itself: {}",
                some(&self.in_git)
            );
        }
        if !self.in_history.is_empty() {
            let _ = writeln!(
                out,
                "  commits of Git hold data files: {}. Going to such a commit replaces them without asking, so run rdv commit before",
                some(&self.in_history)
            );
        }
        for (path, mark) in &self.files {
            if let Mark::Kept(line) = mark {
                let _ = match (self.on, self.outside) {
                    (true, true) => writeln!(
                        out,
                        "  {path} is outside this repository, so rdv leaves it. Add this line to it:\n    {line}"
                    ),
                    (true, false) => writeln!(
                        out,
                        "  {path} is not from rdv, so rdv leaves it. Add this line to it:\n    {line}"
                    ),
                    (false, _) => writeln!(
                        out,
                        "  {path} is not from rdv, so rdv leaves it. Remove this line from it:\n    {line}"
                    ),
                };
            }
        }
        for (name, mark) in &self.settings {
            if let Mark::Kept(value) = mark {
                let _ = writeln!(
                    out,
                    "  {name} has another value, so rdv leaves it. Its own would be:\n    {value}"
                );
            }
        }
        if !self.on && self.first {
            let _ = writeln!(
                out,
                "  {} and .gitignore stay. As long as {0} is there, rdv commit keeps it up to date",
                Lock::NAME
            );
        }
        steps(&mut out, &self.next);
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        let key = if self.on { "add" } else { "remove" };
        let mut tell = |kind: &str, field: &str, name: &str, mark: &Mark| {
            let mut line = Object::new(kind);
            line.text(field, name).text("state", mark.name());
            if let Mark::Kept(text) = mark {
                line.text(key, text);
            }
            let _ = writeln!(out, "{}", line.line());
        };
        for (path, mark) in &self.files {
            tell("file", "path", path, mark)
        }
        for (name, mark) in &self.settings {
            tell("setting", "name", name, mark)
        }
        let mut end = json::end();
        end.flag("on", self.on).flag("changed", self.changed());
        if self.on {
            end.raw("ignored", &quoted(&self.ignored))
                .raw("tracked_by_git", &quoted(&self.in_git))
                .raw("in_git_history", &quoted(&self.in_history))
                .raw("next", &steps_json(&self.next));
        }
        whole(out, &end)
    }
}

// ---- Tags ----

fn tag_line(tag: &Tag) -> Object {
    let mut line = Object::new("tag");
    line.text("name", &tag.name)
        .text("commit", &tag.commit)
        .text("time", &tag.time)
        .text("message", &tag.message);
    line
}
pub fn tags(all: &[Tag]) -> String {
    if all.is_empty() {
        return "no tags yet. To name the latest commit: rdv tag NAME\n".into();
    }
    let width = all.iter().map(|tag| tag.name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for tag in all {
        let first = rdv_core::visible(tag.message.lines().next().unwrap_or_default());
        let line = format!(
            "{:width$}  {}  {}  {first}",
            tag.name,
            &tag.commit[..12],
            tag.time
        );
        let _ = writeln!(out, "{}", line.trim_end());
    }
    out
}
pub fn tags_json(all: &[Tag]) -> String {
    let mut out = String::new();
    for tag in all {
        let _ = writeln!(out, "{}", tag_line(tag).line());
    }
    let mut end = json::end();
    end.number("tags", all.len() as u64);
    whole(out, &end)
}
/// What was done to one tag.
pub fn tagged(tag: &Tag, there: bool) -> String {
    let id = &tag.commit[..12];
    match there {
        true => format!("tagged {id} as {}\n", tag.name),
        false => format!("deleted the tag {} of {id}\n", tag.name),
    }
}
pub fn tagged_json(tag: &Tag, there: bool) -> String {
    let mut end = json::end();
    end.flag("deleted", !there);
    whole(tag_line(tag).line() + "\n", &end)
}
