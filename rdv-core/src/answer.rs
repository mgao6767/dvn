//! What the commands answer, as data, as text for a person and as JSON for a program.
//! `diff` and `show` write theirs as they go.
use crate::{
    json::{self, Object, quote},
    report::files,
    rows::{self, group},
};
use std::fmt::Write;

/// Files in a list for a person, if nothing else is asked for.
const LISTED: usize = 100;

/// How a file differs from its last committed version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileState {
    Unchanged,
    /// It is tracked, and no commit has it yet.
    Added,
    Modified,
    /// It is not tracked any more. The next commit leaves it out.
    Removed,
    /// It is tracked, and there is no such file.
    Missing,
}
impl FileState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Unchanged => "unchanged",
            Self::Added => "added",
            Self::Modified => "modified",
            Self::Removed => "removed",
            Self::Missing => "missing",
        }
    }
}
fn label(path: &str) -> String {
    rows::show(path.as_bytes(), usize::MAX)
}
/// Lines with a state and a path, at most `limit` of them.
fn list(out: &mut String, all: &[(&str, FileState)], limit: Option<u64>) {
    let limit = limit.map_or(LISTED, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let shown = &all[..all.len().min(limit)];
    let width = shown.iter().map(|(_, state)| state.name().len()).max();
    let width = width.unwrap_or(0);
    for (path, state) in shown {
        let _ = writeln!(out, "  {:width$}  {}", state.name(), label(path));
    }
    if shown.len() < all.len() {
        let (n, all) = (group(shown.len() as u64), group(all.len() as u64));
        let _ = writeln!(out, "  {n} of {all} files listed. All of them: --json");
    }
}
/// Lines of JSON for the same, without a limit.
fn lines(out: &mut String, all: &[(&str, FileState)]) {
    for (path, state) in all {
        let mut line = Object::new("file");
        line.text("path", path).text("state", state.name());
        let _ = writeln!(out, "{}", line.line());
    }
}

/// The state of every file that is tracked or was in the last commit, by path.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Status {
    pub files: Vec<(String, FileState)>,
}
impl Status {
    fn pending(&self) -> Vec<(&str, FileState)> {
        let all = self.files.iter().map(|(path, state)| (&path[..], *state));
        all.filter(|(_, state)| *state != FileState::Unchanged)
            .collect()
    }
    /// The state of one file.
    pub fn of(&self, path: &str) -> Option<FileState> {
        self.files.iter().find(|(p, _)| p == path).map(|(_, s)| *s)
    }
    pub fn text(&self, limit: Option<u64>) -> String {
        let (pending, all) = (self.pending(), self.files.len() as u64);
        if all == 0 {
            return "clean: no files are tracked. To track some: rdv add PATH\n".into();
        }
        if pending.is_empty() {
            return format!("clean: {}\n", files(all));
        }
        let mut out = format!(
            "pending: {} of {}\n",
            group(pending.len() as u64),
            files(all)
        );
        list(&mut out, &pending, limit);
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        let all = self.files.iter().map(|(path, state)| (&path[..], *state));
        lines(&mut out, &all.collect::<Vec<_>>());
        let pending = self.pending().len() as u64;
        let mut end = json::end();
        end.number("files", self.files.len() as u64)
            .number("pending", pending)
            .flag("clean", pending == 0);
        out + &end.line() + "\n"
    }
}

/// What `add` or `rm` did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Tracked {
    /// Files that are tracked since then, or are not any more.
    pub changed: Vec<String>,
    /// Files that were tracked before.
    pub already: u64,
    /// Links and repositories in a folder, which are never followed.
    pub skipped: u64,
}
impl Tracked {
    pub fn text(&self, add: bool) -> String {
        let count = self.changed.len() as u64;
        let mut out = match (add, count) {
            (true, 0) => "tracking no new files\n".to_string(),
            (true, _) => format!("tracking {}\n", files(count)),
            (false, _) => format!("not tracking {} any more\n", files(count)),
        };
        for path in self.changed.iter().take(LISTED) {
            let _ = writeln!(out, "  {}", label(path));
        }
        if self.changed.len() > LISTED {
            let more = files((self.changed.len() - LISTED) as u64);
            let _ = writeln!(out, "  and {more} more, which rdv status lists");
        }
        if self.already != 0 {
            let _ = writeln!(out, "  tracked before: {}", files(self.already));
        }
        if self.skipped != 0 {
            let n = group(self.skipped);
            let _ = writeln!(out, "  skipped: {n} links or folders with a repository");
        }
        out
    }
    pub fn json(&self, add: bool) -> String {
        let mut out = String::new();
        for path in &self.changed {
            let mut line = Object::new("file");
            line.text("path", path).flag("tracked", add);
            let _ = writeln!(out, "{}", line.line());
        }
        let mut end = json::end();
        end.number("files", self.changed.len() as u64)
            .number("already_tracked", self.already)
            .number("skipped", self.skipped);
        out + &end.line() + "\n"
    }
}

/// What a commit did.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Committed {
    /// The newest commit, in full.
    pub id: String,
    /// False if the files are as they were in it, so that no commit was made.
    pub new: bool,
    pub added: u64,
    pub modified: u64,
    pub removed: u64,
    /// Bytes of the files that were read: all that are tracked, or those that were named.
    pub tracked_bytes: u64,
    /// Bytes that this commit added to the packs.
    pub stored_bytes: u64,
    /// Bytes that were in the repository before, and that occur twice in this commit.
    pub reused_bytes: u64,
    pub repeated_bytes: u64,
    /// Whether `rdv.lock` was written, because it did not name these files yet.
    pub lock_written: bool,
    /// Bytes of older chunks that were read to store differences from them.
    #[doc(hidden)]
    pub base_bytes: u64,
}
impl Committed {
    pub fn text(&self) -> String {
        let id = &self.id[..12];
        match self.new {
            false if self.lock_written => format!("unchanged {id}; rdv.lock is updated\n"),
            false => format!("unchanged {id}\n"),
            true => format!(
                "committed {id}  {} added, {} modified, {} removed; {} bytes stored\n",
                group(self.added),
                group(self.modified),
                group(self.removed),
                group(self.stored_bytes)
            ),
        }
    }
    pub fn json(&self) -> String {
        let mut line = Object::new("commit");
        line.text("id", &self.id)
            .flag("new", self.new)
            .number("added", self.added)
            .number("modified", self.modified)
            .number("removed", self.removed)
            .number("tracked_bytes", self.tracked_bytes)
            .number("stored_bytes", self.stored_bytes)
            .number("reused_bytes", self.reused_bytes)
            .number("repeated_bytes", self.repeated_bytes);
        if self.lock_written {
            line.flag("lock_written", true);
        }
        format!("{}\n{}\n", line.line(), json::end().line())
    }
}

/// One commit in the log.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Logged {
    pub id: String,
    pub parent: Option<String>,
    /// In UTC, as 2026-12-24T09:30:00Z.
    pub time: String,
    pub added: u64,
    pub modified: u64,
    pub removed: u64,
    pub message: String,
    /// The names of its tags.
    pub tags: Vec<String>,
}
/// Commits, the newest first.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Log {
    pub commits: Vec<Logged>,
    /// How many there are, listed or not.
    pub all: u64,
    /// The files that were asked for.
    pub paths: Vec<String>,
}
impl Log {
    pub fn text(&self) -> String {
        if self.all == 0 {
            return "no commits yet\n".into();
        }
        let mut out = String::new();
        for c in &self.commits {
            let tags = match c.tags.is_empty() {
                true => String::new(),
                false => format!("  tags: {}", c.tags.join(", ")),
            };
            let _ = writeln!(
                out,
                "commit {}  {}  {} added, {} modified, {} removed{tags}",
                &c.id[..12],
                c.time,
                group(c.added),
                group(c.modified),
                group(c.removed)
            );
            for line in c.message.lines() {
                let _ = writeln!(out, "    {}", label(line));
            }
        }
        let shown = self.commits.len() as u64;
        if shown < self.all {
            let (shown, all) = (group(shown), self.all);
            let _ = writeln!(
                out,
                "{shown} of {} commits listed. All of them: --limit {all}",
                group(all)
            );
        }
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        for c in &self.commits {
            let mut line = Object::new("commit");
            line.text("id", &c.id);
            match &c.parent {
                Some(parent) => line.text("parent", parent),
                None => line.raw("parent", "null"),
            };
            line.text("time", &c.time)
                .number("added", c.added)
                .number("modified", c.modified)
                .number("removed", c.removed)
                .text("message", &c.message);
            if !c.tags.is_empty() {
                line.raw("tags", &json::list(c.tags.iter().map(|tag| quote(tag))));
            }
            let _ = writeln!(out, "{}", line.line());
        }
        let shown = self.commits.len() as u64;
        let mut end = json::end();
        end.number("commits", self.all)
            .number("shown", shown)
            .flag("complete", shown == self.all);
        out + &end.line() + "\n"
    }
}

/// What `verify` read, all of it sound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Verified {
    pub commits: u64,
    pub files: u64,
    pub chunks: u64,
}
impl Verified {
    pub fn text(&self) -> String {
        format!(
            "verified: {} commits, {} versions of files, {} chunks\n",
            group(self.commits),
            group(self.files),
            group(self.chunks)
        )
    }
    pub fn json(&self) -> String {
        let mut end = json::end();
        end.flag("sound", true)
            .number("commits", self.commits)
            .number("file_versions", self.files)
            .number("chunks", self.chunks)
            .number("damaged", 0);
        end.line() + "\n"
    }
}
/// A version of a file that cannot be restored.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Damaged {
    pub path: String,
    /// The newest commit that has it.
    pub commit: String,
}
/// What is lost.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Damage {
    pub files: Vec<Damaged>,
    /// Commits whose list of files cannot be read.
    pub commits: Vec<String>,
    /// The commit that cannot be read, and with it all older ones, if there is one.
    pub history: Option<String>,
}
impl Damage {
    pub fn text(&self) -> String {
        let count = self.files.len() as u64;
        let mut out = match count {
            0 if self.commits.is_empty() && self.history.is_none() => {
                "damaged: bytes that no version of a file needs\n".to_string()
            }
            0 => "damaged:\n".to_string(),
            1 => "damaged: 1 version of a file\n".to_string(),
            _ => format!("damaged: {} versions of files\n", group(count)),
        };
        for file in &self.files {
            let _ = writeln!(out, "  {}  {}", &file.commit[..12], label(&file.path));
        }
        for id in &self.commits {
            let _ = writeln!(out, "  {}  the list of its files", &id[..12]);
        }
        if let Some(id) = &self.history {
            let _ = writeln!(out, "  {}  this commit, and all older ones", &id[..12]);
        }
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        for file in &self.files {
            let mut line = Object::new("damaged");
            line.text("path", &file.path).text("commit", &file.commit);
            let _ = writeln!(out, "{}", line.line());
        }
        let mut end = json::end();
        end.flag("sound", false)
            .number("damaged", self.files.len() as u64)
            .raw(
                "unreadable_commits",
                &json::list(self.commits.iter().map(|id| quote(id))),
            );
        match &self.history {
            Some(id) => end.text("unreadable_from", id),
            None => end.raw("unreadable_from", "null"),
        };
        out + &end.line() + "\n"
    }
}

/// What a checkout or a revert did to the working files.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Restored {
    /// The commit whose files these are, or `rdv.lock`, or the name of a version that got
    /// one with [`Repo::name_version`](crate::Repo::name_version).
    pub from: String,
    /// The new commit, if this was a revert.
    pub commit: Option<String>,
    pub files: Vec<(String, FileState)>,
}
impl Restored {
    pub fn text(&self) -> String {
        let count = self.files.len() as u64;
        let commit = self.from.len() == 64 && self.from.bytes().all(|b| b.is_ascii_hexdigit());
        let from = if commit { &self.from[..12] } else { &self.from };
        let mut out = match &self.commit {
            Some(id) => format!("reverted to {from} with the new commit {}", &id[..12]),
            None if count == 0 => format!("the files are as in {from} already"),
            None => format!("restored from {from}"),
        };
        if count != 0 {
            let _ = write!(out, ": {} changed", files(count));
        }
        out.push('\n');
        let all: Vec<_> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        list(&mut out, &all, None);
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        let all: Vec<_> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        lines(&mut out, &all);
        let mut end = json::end();
        end.text("from", &self.from);
        match &self.commit {
            Some(id) => end.text("commit", id),
            None => end.raw("commit", "null"),
        };
        end.number("files", all.len() as u64);
        out + &end.line() + "\n"
    }
}

/// What `gc` removed, or would remove.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reclaimed {
    /// Whether this was only a question.
    pub dry: bool,
    /// Files that nothing refers to, and their bytes.
    pub files: u64,
    pub bytes: u64,
    /// Bytes saved in packs that are still used, and how many fewer packs there are.
    pub packed_bytes: u64,
    pub packs: u64,
}
impl Reclaimed {
    pub fn text(&self) -> String {
        if self.files == 0 && self.packed_bytes == 0 {
            return "nothing to remove\n".into();
        }
        let action = if self.dry { "removable" } else { "removed" };
        let mut out = format!(
            "{action}: {} bytes in {}",
            group(self.bytes),
            files(self.files)
        );
        if self.packed_bytes != 0 {
            let _ = write!(
                out,
                "; {} bytes by rewriting packs, {} fewer {}",
                group(self.packed_bytes),
                group(self.packs),
                if self.packs == 1 { "pack" } else { "packs" }
            );
        }
        out + "\n"
    }
    pub fn json(&self) -> String {
        let mut end = json::end();
        end.flag("dry_run", self.dry)
            .number("files", self.files)
            .number("bytes", self.bytes)
            .number("packed_bytes", self.packed_bytes)
            .number("fewer_packs", self.packs);
        end.line() + "\n"
    }
}
/// How an interrupted checkout ended when the repository was opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Recovery {
    Nothing,
    /// The files are as before the checkout.
    Undone,
    /// The files are as the checkout left them.
    Finished,
}
impl Recovery {
    pub fn text(self) -> String {
        match self {
            Self::Nothing => "nothing to recover\n",
            Self::Undone => "recovered: the interrupted checkout was undone\n",
            Self::Finished => "recovered: the interrupted checkout was finished\n",
        }
        .into()
    }
    pub fn json(self) -> String {
        let name = match self {
            Self::Nothing => "nothing",
            Self::Undone => "undone",
            Self::Finished => "finished",
        };
        let mut end = json::end();
        end.raw("checkout", &quote(name));
        end.line() + "\n"
    }
}
