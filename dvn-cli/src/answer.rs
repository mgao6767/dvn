//! What the commands about locks, tags and Git answer, as text and as JSON.
use dvn_core::{Branch, Head, Lock, LockState, LockedFile, Paint, Tag, Tone, json, json::Object};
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
fn steps(out: &mut String, next: &[(&'static str, String)], paint: Paint) {
    let width = next.iter().map(|(what, _)| what.len() + 1).max();
    let width = width.unwrap_or(0);
    for (what, command) in next {
        let command = paint.command(what, command);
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
    pub remote: bool,
    pub files: Vec<LockedFile>,
    /// What the repository tracks, if there is one.
    pub tracked: Option<Vec<String>>,
}
/// Files that one suggested command names.
pub const WORDS: usize = 20;
/// The end of a command that is about these files.
fn words(files: &[&LockedFile]) -> String {
    let all = files.iter().take(WORDS);
    let all: Vec<String> = all.map(|f| dvn_core::word(&f.path)).collect();
    format!("-- {}", all.join(" "))
}
impl LockStatus {
    pub fn different(&self) -> u64 {
        let all = self.files.iter();
        all.filter(|f| f.state != LockState::Same).count() as u64
    }
    pub fn text(&self, lock: &Lock, limit: Option<u64>, paint: Paint) -> String {
        let (all, count) = (self.files.len() as u64, self.different());
        let mut out = match count {
            0 => format!("{} {}\n", paint.head(Tone::Good, "same:"), files(all)),
            _ => format!(
                "{} {} of {}\n",
                paint.head(Tone::Care, "different:"),
                group(count),
                files(all)
            ),
        };
        if let Ok(data) = lock.data_id() {
            let _ = writeln!(
                out,
                "  {}",
                paint.soft(&format!("data of the lock: {data}"))
            );
        }
        let named = |f: &LockedFile| lock.files.contains_key(&f.path);
        let here = |f: &LockedFile| self.tracked.is_none() || f.held || !named(f);
        let wrong = || self.files.iter().filter(|f| f.state != LockState::Same);
        let limit = limit.unwrap_or(LISTED);
        let shown = || wrong().take(usize::try_from(limit).unwrap_or(usize::MAX));
        let width = shown().map(|f| f.state.name().len()).max().unwrap_or(0);
        for file in shown() {
            let note = match (named(file), here(file)) {
                (false, _) => "  (not in the lock)",
                _ if file.same_table == Some(true) => {
                    "  (the same table: other bytes, the same columns and values)"
                }
                (_, false) => "  (not held here)",
                _ => "",
            };
            let _ = writeln!(
                out,
                "  {}  {}{}",
                paint.tone(file.state.tone(), &format!("{:width$}", file.state.name())),
                dvn_core::visible(&file.path),
                paint.soft(note)
            );
        }
        if limit < count {
            let (limit, count) = (group(limit), group(count));
            let line = format!("{limit} of {count} files listed. All of them: --json");
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        let same = self.files.iter().filter(|f| f.state == LockState::Same);
        let loose = same.filter(|f| !here(f)).count() as u64;
        if loose != 0 {
            let (is, it) = if loose == 1 {
                ("is", "it")
            } else {
                ("are", "them")
            };
            let line = format!(
                "{} {is} as the lock says, but this repository does not hold {it}",
                files(loose)
            );
            let _ = writeln!(out, "  {}", paint.tone(Tone::Care, &line));
        }
        steps(&mut out, &self.next(&named, loose != 0), paint);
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
        if self.remote && self.files.iter().any(|f| named(f) && !f.held) {
            next.push(("get the data of the lock", "dvn fetch".into()));
        }
        let changed = pick(&|f| f.state == LockState::Changed);
        let back = pick(&|f| {
            let wrong = !matches!(f.state, LockState::Same | LockState::Changed);
            wrong && (f.held || !named(f))
        });
        if !back.is_empty() {
            // One file that is not held here, or that would be lost, stops the whole.
            let all = changed.is_empty() && !self.files.iter().any(|f| named(f) && !f.held);
            let command = match all {
                true => "dvn checkout --lock".into(),
                false => format!("dvn checkout --lock {}", words(&back)),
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
                next.push(("track what is here", format!("dvn add {}", words(&new))))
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
            let command = format!("dvn commit -m \"...\" {which}");
            next.push(("keep what is here", command.trim_end().into()))
        }
        let lost = pick(&|f| f.state == LockState::Changed && f.held);
        if !lost.is_empty() {
            let command = format!("dvn checkout --lock --force {}", words(&lost));
            next.push(("destroy the changes", command))
        }
        next
    }
    pub fn json(&self, lock: &Lock) -> String {
        let mut out = String::new();
        for file in &self.files {
            let mut line = Object::new("file");
            line.text("path", &file.path)
                .text("state", file.state.name())
                .flag("held", file.held)
                .raw(
                    "same_table",
                    match file.same_table {
                        Some(true) => "true",
                        Some(false) => "false",
                        None => "null",
                    },
                );
            let _ = writeln!(out, "{}", line.line());
        }
        let different = self.different();
        let mut end = json::end();
        end.number("files", self.files.len() as u64)
            .number("different", different)
            .flag("same", different == 0);
        if let Ok(data) = lock.data_id() {
            end.text("data", &data);
        }
        whole(out, &end)
    }
}

// ---- .gitignore ----

/// Files of `add` that Git tracks as well.
#[derive(Default)]
pub struct Shared {
    /// They were found in a folder, so they stay with Git.
    pub skipped: Vec<String>,
    /// They were named, so dvn tracks them too.
    pub both: Vec<String>,
    pub next: Vec<(&'static str, String)>,
}
impl Shared {
    pub fn text(&self, paint: Paint) -> String {
        let mut out = String::new();
        if !self.skipped.is_empty() {
            let (count, names) = (files(self.skipped.len() as u64), some(&self.skipped));
            let _ = writeln!(
                out,
                "  {} {count} that Git keeps: {names}",
                paint.tone(Tone::Care, "skipped:")
            );
        }
        if !self.both.is_empty() {
            let _ = writeln!(
                out,
                "  {} {}",
                paint.tone(Tone::Care, "Git tracks data files itself:"),
                some(&self.both)
            );
        }
        steps(&mut out, &self.next, paint);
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
pub fn ignored(files: &[String], paint: Paint) -> String {
    match files {
        [] => String::new(),
        _ => {
            let line = format!("added to .gitignore: {}", some(files));
            format!("  {}\n", paint.soft(&line))
        }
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
/// What a command added to the index of Git, for the end of a text.
pub fn staged(files: &[String], paint: Paint) -> String {
    match files {
        [] => String::new(),
        _ => {
            let line = format!("in the next commit of Git: {}", some(files));
            format!("  {}\n", paint.soft(&line))
        }
    }
}
/// The same as lines among those of the command, before the one that ends them.
pub fn staged_json(files: &[String], lines: String) -> String {
    let end = lines.trim_end().rfind('\n').map_or(0, |at| at + 1);
    let mut out = lines[..end].to_string();
    for path in files {
        let mut line = Object::new("staged");
        let _ = writeln!(out, "{}", line.text("path", path).line());
    }
    out + &lines[end..]
}
/// The first of some names, and how many more there are.
pub fn some(all: &[String]) -> String {
    let first = all.iter().take(NAMED);
    let mut out = first
        .map(|name| dvn_core::visible(name))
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
    /// It is not dvn's. This is what dvn would write into it, or take out of it.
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
    fn tone(&self) -> Tone {
        match self {
            Self::Written => Tone::Good,
            Self::Removed => Tone::Bad,
            Self::Unchanged => Tone::Plain,
            Self::Kept(_) => Tone::Care,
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
    /// Where a repository of dvn was started for this.
    pub started: Option<String>,
    /// Files that were what the lock names, and are in the history since.
    pub taken: Vec<String>,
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
            started: None,
            taken: Vec::new(),
            next: Vec::new(),
        }
    }
    pub fn file(&mut self, path: &str, mark: Mark) {
        self.files.push((path.into(), mark))
    }
    fn changed(&self) -> bool {
        let settings = self.settings.iter().any(|(_, mark)| mark.changed());
        let files = self.files.iter().any(|(_, mark)| mark.changed());
        settings || files || self.started.is_some() || !self.taken.is_empty()
    }
    pub fn text(&self, paint: Paint) -> String {
        let (tone, head, rest) = match (self.on, self.changed()) {
            (true, true) => (
                Tone::Good,
                "on:",
                "Git commits say which data they belong to",
            ),
            (true, false) => (Tone::Strong, "on already:", "nothing changed"),
            (false, true) => (Tone::Strong, "off:", "Git and dvn are apart again"),
            (false, false) => (Tone::Strong, "off already:", "nothing changed"),
        };
        let mut out = format!("{} {rest}\n", paint.head(tone, head));
        let state = |mark: &Mark| paint.tone(mark.tone(), mark.name());
        if let Some(path) = &self.started {
            let path = dvn_core::visible(path);
            let _ = writeln!(
                out,
                "  {}  a repository of dvn in {path}",
                state(&Mark::Written)
            );
        }
        for (path, mark) in self.files.iter().filter(|(_, mark)| mark.changed()) {
            let _ = writeln!(out, "  {}  {path}", state(mark));
        }
        for (name, mark) in self.settings.iter().filter(|(_, mark)| mark.changed()) {
            let place = "in the configuration of this clone";
            let _ = writeln!(out, "  {}  {name} {place}", state(mark));
        }
        out += &ignored(&self.ignored, paint);
        if !self.taken.is_empty() {
            let line = format!(
                "taken into the history, as {} names them: {}",
                Lock::NAME,
                some(&self.taken)
            );
            let _ = writeln!(out, "  {}", paint.tone(Tone::Good, &line));
        }
        if self.on && self.first {
            let line =
                "whoever sees the Git repository sees the names, sizes and IDs of the data files";
            let _ = writeln!(out, "  {}", paint.soft(line));
        }
        if !self.in_git.is_empty() {
            let _ = writeln!(
                out,
                "  {} {}",
                paint.tone(Tone::Care, "Git tracks data files itself:"),
                some(&self.in_git)
            );
        }
        if !self.in_history.is_empty() {
            let _ = writeln!(
                out,
                "  {} {}. Going to such a commit replaces them without asking, so run dvn commit before",
                paint.tone(Tone::Care, "commits of Git hold data files:"),
                some(&self.in_history)
            );
        }
        for (path, mark) in &self.files {
            if let Mark::Kept(line) = mark {
                let line = paint.strong(line);
                let _ = match (self.on, self.outside) {
                    (true, true) => writeln!(
                        out,
                        "  {path} is outside this repository, so dvn leaves it. Add this line to it:\n    {line}"
                    ),
                    (true, false) => writeln!(
                        out,
                        "  {path} is not from dvn, so dvn leaves it. Add this line to it:\n    {line}"
                    ),
                    (false, _) => writeln!(
                        out,
                        "  {path} is not from dvn, so dvn leaves it. Remove this line from it:\n    {line}"
                    ),
                };
            }
        }
        for (name, mark) in &self.settings {
            if let Mark::Kept(value) = mark {
                let value = paint.strong(value);
                let _ = writeln!(
                    out,
                    "  {name} has another value, so dvn leaves it. Its own would be:\n    {value}"
                );
            }
        }
        if !self.on && self.first {
            let line = format!(
                "{} and .gitignore stay. As long as {0} is there, dvn commit keeps it up to date",
                Lock::NAME
            );
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        steps(&mut out, &self.next, paint);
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
            if let Some(path) = &self.started {
                end.text("initialised", path);
            }
            end.raw("taken", &quoted(&self.taken))
                .raw("ignored", &quoted(&self.ignored))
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
pub fn tags(all: &[Tag], paint: Paint) -> String {
    if all.is_empty() {
        let command = paint.strong("dvn tag NAME");
        return format!("no tags yet. To name the latest commit: {command}\n");
    }
    let width = all.iter().map(|tag| tag.name.len()).max().unwrap_or(0);
    let mut out = String::new();
    for tag in all {
        let first = dvn_core::visible(tag.message.lines().next().unwrap_or_default());
        let line = format!(
            "{}  {}  {}  {first}",
            paint.strong(&format!("{:width$}", tag.name)),
            paint.id(&tag.commit),
            paint.soft(&tag.time)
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
pub fn tagged(tag: &Tag, there: bool, paint: Paint) -> String {
    let (id, name) = (paint.id(&tag.commit), paint.strong(&tag.name));
    match there {
        true => format!("{} {id} as {name}\n", paint.head(Tone::Good, "tagged")),
        false => format!("{} the tag {name} of {id}\n", paint.strong("deleted")),
    }
}
pub fn tagged_json(tag: &Tag, there: bool) -> String {
    let mut end = json::end();
    end.flag("deleted", !there);
    whole(tag_line(tag).line() + "\n", &end)
}

// ---- Branches ----

fn branch_line(branch: &Branch) -> Object {
    let mut line = Object::new("branch");
    line.text("name", &branch.name);
    match branch.commit.is_empty() {
        true => line.raw("commit", "null"),
        false => line
            .text("commit", &branch.commit)
            .text("time", &branch.time)
            .text("message", &branch.message),
    };
    line.flag("current", branch.current);
    line
}
/// The first line of `status -sb`, as Git writes it.
pub fn status_branch(status: &dvn_core::Status) -> String {
    let Some(head) = &status.head else {
        return String::new();
    };
    let mut line = match (&head.branch, &head.commit) {
        (Some(branch), Some(_)) => format!("## {branch}"),
        (Some(branch), None) => format!("## No commits yet on {branch}"),
        (None, _) => "## HEAD (no branch)".to_string(),
    };
    if let Some(up) = &status.upstream {
        line += &format!("...{}", up.name);
        match (up.ahead, up.behind) {
            (0, 0) => {}
            (ahead, 0) => line += &format!(" [ahead {ahead}]"),
            (0, behind) => line += &format!(" [behind {behind}]"),
            (ahead, behind) => line += &format!(" [ahead {ahead}, behind {behind}]"),
        }
    }
    line + "\n"
}
pub fn branches(all: &[Branch], head: &Head, paint: Paint) -> String {
    let mut out = String::new();
    match (&head.branch, &head.commit) {
        (None, Some(id)) => {
            let _ = writeln!(out, "* {} at {}", paint.strong("no branch"), paint.id(id));
        }
        (Some(name), None) => {
            let _ = writeln!(out, "* {}  no commits yet", paint.strong(name));
        }
        _ => {}
    }
    let width = all
        .iter()
        .map(|branch| branch.name.len())
        .max()
        .unwrap_or(0);
    for branch in all {
        let first = dvn_core::visible(branch.message.lines().next().unwrap_or_default());
        let mark = if branch.current { '*' } else { ' ' };
        let line = format!(
            "{mark} {}  {}  {}  {first}",
            paint.strong(&format!("{:width$}", branch.name)),
            paint.id(&branch.commit),
            paint.soft(&branch.time)
        );
        let _ = writeln!(out, "{}", line.trim_end());
    }
    out
}
pub fn branches_json(all: &[Branch], head: &Head) -> String {
    let mut out = String::new();
    for branch in all {
        let _ = writeln!(out, "{}", branch_line(branch).line());
    }
    let mut end = json::end();
    end.number("branches", all.len() as u64);
    match &head.branch {
        Some(name) => end.text("head", name),
        None => end.raw("head", "null"),
    };
    match &head.commit {
        Some(id) => end.text("commit", id),
        None => end.raw("commit", "null"),
    };
    whole(out, &end)
}
/// What was done to one branch: `created`, `deleted` or `renamed`.
/// What `rm` did without a lock.
pub fn removed(done: &dvn_core::Tracked, cached: bool, paint: Paint) -> String {
    if cached {
        return done.painted(false, paint);
    }
    let count = done.changed.len() as u64;
    let mut out = format!("{} {}\n", paint.strong("deleted"), files(count));
    for path in done.changed.iter().take(LISTED as usize) {
        let _ = writeln!(out, "  {path}");
    }
    if count > LISTED {
        let line = format!("and {} more", files(count - LISTED));
        let _ = writeln!(out, "  {}", paint.soft(&line));
    }
    out
}
pub fn branched(branch: &Branch, done: &str, paint: Paint) -> String {
    let name = paint.strong(&branch.name);
    let at = match branch.commit.is_empty() {
        true => String::new(),
        false => format!(" at {}", paint.id(&branch.commit)),
    };
    match done {
        "created" => format!("{} the branch {name}{at}\n", paint.head(Tone::Good, "made")),
        "deleted" => format!(
            "{} the branch {name}, which was{at}\n",
            paint.strong("deleted")
        ),
        _ => format!(
            "{} the branch to {name}\n",
            paint.head(Tone::Good, "renamed")
        ),
    }
}
pub fn branched_json(branch: &Branch, done: &str) -> String {
    let mut end = json::end();
    end.text("done", done);
    whole(branch_line(branch).line() + "\n", &end)
}
