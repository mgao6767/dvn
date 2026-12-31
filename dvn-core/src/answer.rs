//! What the commands answer, as data, as text for a person and as JSON for a program.
//! `diff` and `show` write theirs as they go.

mod log;
mod maintenance;
mod sequence;
mod worktree;

use crate::{
    json::{self, Object},
    paint::{Paint, Tone},
    report::files,
    rows::{self, group},
};
use std::fmt::Write;

pub use log::{Log, Logged};
pub use maintenance::{Damage, Damaged, Reclaimed, Recovery, Restored, Verified};
pub use sequence::{reflog, reflog_json, stash_list, stash_list_json};
pub use worktree::{unstaged, unstaged_json};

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
    fn tone(self) -> Tone {
        match self {
            Self::Unchanged => Tone::Plain,
            Self::Added => Tone::Good,
            Self::Modified => Tone::Care,
            Self::Removed | Self::Missing => Tone::Bad,
        }
    }
}

/// How many files a commit added, modified and removed. What is zero stands back.
fn counts(paint: Paint, added: u64, modified: u64, removed: u64) -> String {
    let one = |n: u64, state: FileState| {
        let tone = if n == 0 { Tone::Soft } else { state.tone() };
        paint.tone(tone, &format!("{} {}", group(n), state.name()))
    };
    format!(
        "{}, {}, {}",
        one(added, FileState::Added),
        one(modified, FileState::Modified),
        one(removed, FileState::Removed)
    )
}
pub(crate) fn label(path: &str) -> String {
    rows::show(path.as_bytes(), usize::MAX)
}

/// Lines with a state and a path, at most `limit` of them.
fn list(out: &mut String, all: &[(impl AsRef<str>, FileState)], limit: usize, paint: Paint) {
    let shown = &all[..all.len().min(limit)];
    let width = shown.iter().map(|(_, state)| state.name().len()).max();
    let width = width.unwrap_or(0);
    for (path, state) in shown {
        let state = paint.tone(state.tone(), &format!("{:width$}", state.name()));
        let _ = writeln!(out, "  {state}  {}", label(path.as_ref()));
    }
    truncated(out, shown.len(), all.len(), paint);
}

fn truncated(out: &mut String, shown: usize, total: usize, paint: Paint) {
    if shown < total {
        let (n, all) = (group(shown as u64), group(total as u64));
        let line = format!("{n} of {all} files listed. All of them: --json");
        let _ = writeln!(out, "  {}", paint.soft(&line));
    }
}

/// Lines of JSON for the same, without a limit.
fn lines(out: &mut String, all: &[(String, FileState)]) {
    for (path, state) in all {
        let mut line = Object::new("file");
        line.text("path", path).text("state", state.name());
        let _ = writeln!(out, "{}", line.line());
    }
}

/// Status may limit the list, but aligns it across all conflicts.
fn conflicts(out: &mut String, all: &[(String, crate::Unmerged)], limit: usize, paint: Paint) {
    let width = all
        .iter()
        .map(|(_, how)| how.words().len())
        .max()
        .unwrap_or(0);
    let shown = &all[..all.len().min(limit)];
    for (path, how) in shown {
        let how = paint.tone(Tone::Bad, &format!("{:width$}", how.words()));
        let _ = writeln!(out, "  {how}  {}", label(path));
    }
    truncated(out, shown.len(), all.len(), paint);
}

/// Only a cherry-pick or rebase can skip the conflicting commit.
fn conflict_advice(out: &mut String, side: &str, sequence: Option<&str>, paint: Paint) {
    let then = match sequence {
        Some(command) => format!(
            "Then: dvn add PATH, and {command} --continue. To pass over the commit: {command} --skip. To go back: {command} --abort"
        ),
        None => {
            "Then: dvn add PATH, and dvn merge --continue. To go back: dvn merge --abort".into()
        }
    };
    for line in [
        &format!("Each is here as this branch has it. The {side} side: dvn diff --theirs"),
        "Make the file right, or take a side whole: dvn restore --theirs PATH",
        &then,
    ] {
        let _ = writeln!(out, "  {}", paint.soft(line));
    }
}

fn conflict_lines(out: &mut String, all: &[(String, crate::Unmerged)]) {
    for (path, how) in all {
        let mut line = Object::new("unmerged");
        line.text("path", path).text("how", how.name());
        let _ = writeln!(out, "{}", line.line());
    }
}

fn warn_left(out: &mut String, left: &str, paint: Paint) {
    let short = &left[..left.len().min(12)];
    let line = format!(
        "The commit {short} is on no branch now, and dvn gc removes it once the reflog lets it go. To keep it: dvn branch NAME {short}"
    );
    let _ = writeln!(out, "{}", paint.tone(Tone::Care, &line));
}

/// The state of every file that is tracked or was in the last commit, by path.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Status {
    /// Each file with its working copy against the last commit.
    pub files: Vec<(String, FileState)>,
    /// What the next commit takes: the index against the last commit, as `Added`,
    /// `Modified` or `Removed`. Empty with a lock, where Git has the index.
    pub staged: Vec<(String, FileState)>,
    /// The working files against the index: `Modified`, `Missing`, or `Added` for a file
    /// that is tracked while nothing of it is staged.
    pub unstaged: Vec<(String, FileState)>,
    /// Files that are not tracked and that no `.dvnignore` leaves out. A folder without
    /// tracked files is named once, with `/` at its end.
    pub untracked: Vec<String>,
    /// Where `HEAD` is. None with a lock, where the branches of Git lead.
    pub head: Option<crate::Head>,
    /// The commit that is being merged, while a merge is open.
    pub merging: Option<String>,
    /// The cherry-pick or the rebase that is under way. Its open commit is not `merging`.
    pub sequence: Option<crate::Sequencing>,
    /// The files that both sides of the merge changed and that are not settled yet. They
    /// are in neither `staged` nor `unstaged`.
    pub unmerged: Vec<(String, crate::Unmerged)>,
    /// The branch of a remote that this branch follows, and how far the two are apart.
    pub upstream: Option<crate::Upstream>,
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
        self.painted(add, Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, add: bool, paint: Paint) -> String {
        let count = self.changed.len() as u64;
        let tracking = paint.head(Tone::Good, "tracking");
        let mut out = match (add, count) {
            (true, 0) => format!("{} no new files\n", paint.strong("tracking")),
            (true, _) => format!("{tracking} {}\n", files(count)),
            (false, _) => format!(
                "{} {} any more\n",
                paint.strong("not tracking"),
                files(count)
            ),
        };
        for path in self.changed.iter().take(LISTED) {
            let _ = writeln!(out, "  {}", label(path));
        }
        if self.changed.len() > LISTED {
            let more = files((self.changed.len() - LISTED) as u64);
            let line = format!("and {more} more, which dvn status lists");
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        if self.already != 0 {
            let line = format!("tracked before: {}", files(self.already));
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        if self.skipped != 0 {
            let n = group(self.skipped);
            let line = format!("skipped: {n} links or folders with a repository");
            let _ = writeln!(out, "  {}", paint.tone(Tone::Care, &line));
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
    /// Where the commit is. With a lock the branches are those of Git.
    pub head: Option<crate::Head>,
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
    /// Whether `dvn.lock` was written, because it did not name these files yet.
    pub lock_written: bool,
    /// Bytes of older chunks that were read to store differences from them.
    #[doc(hidden)]
    pub base_bytes: u64,
    /// The commit that this one replaced, after `commit --amend`.
    pub amended: Option<String>,
}

impl Committed {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let id = paint.id(&self.id);
        let unchanged = paint.strong("unchanged");
        let on = match &self.head {
            Some(head) => format!(
                "  on {}",
                paint.strong(head.branch.as_deref().unwrap_or("no branch"))
            ),
            None => String::new(),
        };
        match self.new {
            false if self.lock_written => format!("{unchanged} {id}; dvn.lock is updated\n"),
            false => format!("{unchanged} {id}{on}\n"),
            true => {
                let replaced = match &self.amended {
                    Some(old) => format!("It replaces {}.\n", paint.id(old)),
                    None => String::new(),
                };
                format!(
                    "{} {id}  {}; {} bytes stored{on}\n{replaced}",
                    paint.head(Tone::Good, "committed"),
                    counts(paint, self.added, self.modified, self.removed),
                    group(self.stored_bytes)
                )
            }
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
        if let Some(head) = &self.head {
            line.maybe("branch", head.branch.as_deref());
        }
        if self.lock_written {
            line.flag("lock_written", true);
        }
        if let Some(old) = &self.amended {
            line.text("amended", old);
        }
        format!("{}\n{}\n", line.line(), json::end().line())
    }
}
