//! What the commands answer, as data, as text for a person and as JSON for a program.
//! `diff` and `show` write theirs as they go.
use crate::{
    Profile,
    json::{self, Object, quote},
    paint::{Paint, Tone},
    report::files,
    rows::{self, group},
};
use std::{collections::BTreeMap, fmt::Write};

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
fn list(out: &mut String, all: &[(&str, FileState)], limit: Option<u64>, paint: Paint) {
    let limit = limit.map_or(LISTED, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let shown = &all[..all.len().min(limit)];
    let width = shown.iter().map(|(_, state)| state.name().len()).max();
    let width = width.unwrap_or(0);
    for (path, state) in shown {
        let state = paint.tone(state.tone(), &format!("{:width$}", state.name()));
        let _ = writeln!(out, "  {state}  {}", label(path));
    }
    if shown.len() < all.len() {
        let (n, all) = (group(shown.len() as u64), group(all.len() as u64));
        let line = format!("{n} of {all} files listed. All of them: --json");
        let _ = writeln!(out, "  {}", paint.soft(&line));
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
        self.painted(limit, Paint(false))
    }
    /// One line for each file that is staged, changed or untracked, as `git status -s` has
    /// them: the first letter is what is staged, and the second what is not.
    pub fn short(&self) -> String {
        let letter = |state: Option<&FileState>| match state {
            Some(FileState::Added) => 'A',
            Some(FileState::Modified) => 'M',
            Some(FileState::Removed | FileState::Missing) => 'D',
            _ => ' ',
        };
        let staged: BTreeMap<&str, &FileState> =
            self.staged.iter().map(|(p, s)| (&p[..], s)).collect();
        let unstaged: BTreeMap<&str, &FileState> =
            self.unstaged.iter().map(|(p, s)| (&p[..], s)).collect();
        let mut rows: BTreeMap<&str, String> = BTreeMap::new();
        for (path, state) in &self.files {
            let (x, y) = match self.head {
                Some(_) => (
                    letter(staged.get(&path[..]).copied()),
                    letter(unstaged.get(&path[..]).copied()),
                ),
                None => (
                    ' ',
                    letter(Some(state).filter(|s| **s != FileState::Unchanged)),
                ),
            };
            if (x, y) != (' ', ' ') {
                rows.insert(path, format!("{x}{y}"));
            }
        }
        for (path, how) in &self.unmerged {
            rows.insert(path, how.letters().into());
        }
        let mut out = String::new();
        for (path, letters) in rows {
            let _ = writeln!(out, "{letters} {}", label(path));
        }
        for path in &self.untracked {
            let _ = writeln!(out, "?? {}", label(path));
        }
        out
    }
    /// How many files are staged or differ from what is staged.
    fn open(&self) -> u64 {
        let mut all: Vec<&str> = self
            .staged
            .iter()
            .chain(&self.unstaged)
            .map(|(p, _)| &p[..])
            .collect();
        all.extend(self.unmerged.iter().map(|(p, _)| &p[..]));
        all.sort_unstable();
        all.dedup();
        all.len() as u64
    }
    fn sections(&self, head: &crate::Head, limit: Option<u64>, paint: Paint) -> String {
        let mut out = match (&head.branch, &head.commit) {
            (Some(branch), Some(_)) => format!("on {}\n", paint.strong(branch)),
            (Some(branch), None) => {
                format!("on {}, which has no commit yet\n", paint.strong(branch))
            }
            (None, Some(id)) => format!("at {}, on no branch\n", paint.id(id)),
            (None, None) => "no commit yet\n".to_string(),
        };
        if let Some(up) = &self.upstream {
            let name = paint.strong(&up.name);
            let commits = |n: u64| match n {
                1 => "1 commit".to_string(),
                n => format!("{} commits", group(n)),
            };
            let line = match (up.ahead, up.behind) {
                (0, 0) => format!("up to date with {name}"),
                (ahead, 0) => format!(
                    "ahead of {name} by {}. To send them: dvn push",
                    commits(ahead)
                ),
                (0, behind) => format!(
                    "behind {name} by {}. To take them: dvn pull",
                    commits(behind)
                ),
                (ahead, behind) => format!(
                    "{} here and {} at {name} are not in the other. To review them: dvn log --oneline HEAD...{}",
                    commits(ahead),
                    commits(behind),
                    up.name
                ),
            };
            let _ = writeln!(out, "{line}");
        }
        if let Some(theirs) = &self.merging {
            let short = &theirs[..theirs.len().min(12)];
            let _ = writeln!(
                out,
                "{} {}",
                paint.head(Tone::Care, "merging:"),
                paint.id(short)
            );
            if self.unmerged.is_empty() {
                let line = "Every file is settled. To end the merge: dvn merge --continue";
                let _ = writeln!(out, "  {}", paint.soft(line));
            }
        }
        if let Some(sequence) = &self.sequence {
            let (what, command) = sequence.words();
            let short = |id: &String| paint.id(&id[..id.len().min(12)]);
            let place = match (&sequence.branch, &sequence.onto) {
                (Some(branch), Some(onto)) => format!("{branch} onto {}, ", short(onto)),
                (None, Some(onto)) => format!("onto {}, ", short(onto)),
                _ => String::new(),
            };
            let _ = writeln!(
                out,
                "{} {place}{} done, {} to come",
                paint.head(Tone::Care, &format!("{what}:")),
                group(sequence.done),
                group(sequence.left)
            );
            let line = match &sequence.stopped {
                Some(id) if self.unmerged.is_empty() => format!(
                    "It stopped at the commit {}, and every file is settled. To go on: {command} --continue",
                    short(id)
                ),
                Some(id) => format!("It stopped at the commit {}", short(id)),
                None => format!("To go on: {command} --continue. To go back: {command} --abort"),
            };
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        if !self.unmerged.is_empty() {
            let _ = writeln!(
                out,
                "{} {}",
                paint.head(Tone::Bad, "unmerged:"),
                files(self.unmerged.len() as u64)
            );
            let width = self.unmerged.iter().map(|(_, how)| how.words().len());
            let width = width.max().unwrap_or(0);
            let shown = limit.map_or(LISTED, |n| usize::try_from(n).unwrap_or(usize::MAX));
            for (path, how) in self.unmerged.iter().take(shown) {
                let how = paint.tone(Tone::Bad, &format!("{:width$}", how.words()));
                let _ = writeln!(out, "  {how}  {}", label(path));
            }
            if self.unmerged.len() > shown {
                let line = format!(
                    "{} of {} files listed. All of them: --json",
                    group(shown as u64),
                    group(self.unmerged.len() as u64)
                );
                let _ = writeln!(out, "  {}", paint.soft(&line));
            }
            let command = self
                .sequence
                .as_ref()
                .map_or("dvn merge", |way| way.words().1);
            let then = match self.sequence {
                Some(_) => format!(
                    "Then: dvn add PATH, and {command} --continue. To pass over the commit: {command} --skip. To go back: {command} --abort"
                ),
                None => format!(
                    "Then: dvn add PATH, and {command} --continue. To go back: {command} --abort"
                ),
            };
            for line in [
                "Each is here as this branch has it. The other side: dvn diff --theirs",
                "Make the file right, or take a side whole: dvn restore --theirs PATH",
                &then,
            ] {
                let _ = writeln!(out, "  {}", paint.soft(line));
            }
        }
        let all = self.files.len() as u64;
        if self.open() == 0 && self.merging.is_none() && self.sequence.is_none() {
            let clean = paint.head(Tone::Good, "clean:");
            let _ = match all {
                0 => writeln!(
                    out,
                    "{clean} no files are tracked. To track some: {}",
                    paint.strong("dvn add PATH")
                ),
                _ => writeln!(out, "{clean} {}", files(all)),
            };
        }
        let part = |out: &mut String, head: &str, tone: Tone, rows: &[(String, FileState)]| {
            if rows.is_empty() {
                return;
            }
            let _ = writeln!(
                out,
                "{} {}",
                paint.head(tone, head),
                files(rows.len() as u64)
            );
            let rows: Vec<(&str, FileState)> = rows.iter().map(|(p, s)| (&p[..], *s)).collect();
            list(out, &rows, limit, paint);
        };
        part(&mut out, "staged:", Tone::Good, &self.staged);
        part(&mut out, "not staged:", Tone::Care, &self.unstaged);
        if !self.unstaged.is_empty() {
            let line = match self.staged.is_empty() {
                true => "To commit them: dvn add PATH and then dvn commit, or dvn commit -a",
                false => "The next commit takes what is staged. To stage these too: dvn add PATH",
            };
            let _ = writeln!(out, "  {}", paint.soft(line));
        }
        if !self.untracked.is_empty() {
            let count = self.untracked.len();
            let _ = writeln!(
                out,
                "{} {}",
                paint.strong("untracked:"),
                group(count as u64)
            );
            let shown = limit.map_or(LISTED, |n| usize::try_from(n).unwrap_or(usize::MAX));
            for path in self.untracked.iter().take(shown) {
                let _ = writeln!(out, "  {}", label(path));
            }
            if count > shown {
                let line = format!(
                    "{} of {} listed. All of them: --json",
                    group(shown as u64),
                    group(count as u64)
                );
                let _ = writeln!(out, "  {}", paint.soft(&line));
            }
        }
        out
    }
    #[doc(hidden)]
    pub fn painted(&self, limit: Option<u64>, paint: Paint) -> String {
        if let Some(head) = &self.head {
            return self.sections(head, limit, paint);
        }
        let clean = paint.head(Tone::Good, "clean:");
        let (pending, all) = (self.pending(), self.files.len() as u64);
        if all == 0 {
            let command = paint.strong("dvn add PATH");
            return format!("{clean} no files are tracked. To track some: {command}\n");
        }
        if pending.is_empty() {
            return format!("{clean} {}\n", files(all));
        }
        let mut out = format!(
            "{} {} of {}\n",
            paint.head(Tone::Care, "pending:"),
            group(pending.len() as u64),
            files(all)
        );
        list(&mut out, &pending, limit, paint);
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        let Some(head) = &self.head else {
            let all = self.files.iter().map(|(path, state)| (&path[..], *state));
            lines(&mut out, &all.collect::<Vec<_>>());
            let pending = self.pending().len() as u64;
            let mut end = json::end();
            end.number("files", self.files.len() as u64)
                .number("pending", pending)
                .flag("clean", pending == 0);
            return out + &end.line() + "\n";
        };
        let staged: BTreeMap<&str, FileState> =
            self.staged.iter().map(|(p, s)| (&p[..], *s)).collect();
        let unstaged: BTreeMap<&str, FileState> =
            self.unstaged.iter().map(|(p, s)| (&p[..], *s)).collect();
        for (path, state) in &self.files {
            let mut line = Object::new("file");
            line.text("path", path).text("state", state.name());
            if let Some(state) = staged.get(&path[..]) {
                line.text("staged", state.name());
            }
            if let Some(state) = unstaged.get(&path[..]) {
                line.text("unstaged", state.name());
            }
            let _ = writeln!(out, "{}", line.line());
        }
        for (path, how) in &self.unmerged {
            let mut line = Object::new("unmerged");
            line.text("path", path).text("how", how.name());
            let _ = writeln!(out, "{}", line.line());
        }
        for path in &self.untracked {
            let mut line = Object::new("untracked");
            line.text("path", path);
            let _ = writeln!(out, "{}", line.line());
        }
        let pending = self.open();
        let mut end = json::end();
        if let Some(branch) = &head.branch {
            end.text("branch", branch);
        }
        if let Some(commit) = &head.commit {
            end.text("head", commit);
        }
        end.number("files", self.files.len() as u64)
            .number("pending", pending)
            .number("staged", self.staged.len() as u64)
            .number("unstaged", self.unstaged.len() as u64)
            .number("untracked", self.untracked.len() as u64);
        if let Some(theirs) = &self.merging {
            end.text("merging", theirs)
                .number("unmerged", self.unmerged.len() as u64);
        }
        if let Some(sequence) = &self.sequence {
            end.text("sequence", sequence.words().0)
                .number("applied", sequence.done)
                .number("left", sequence.left);
            if let Some(id) = &sequence.stopped {
                end.text("stopped", id)
                    .number("unmerged", self.unmerged.len() as u64);
            }
        }
        if let Some(up) = &self.upstream {
            end.text("upstream", &up.name)
                .number("ahead", up.ahead)
                .number("behind", up.behind);
        }
        let open = self.merging.is_some() || self.sequence.is_some();
        end.flag("clean", pending == 0 && !open);
        out + &end.line() + "\n"
    }
}

impl crate::Staged {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let count = self.files.len() as u64;
        let mut out = match count {
            0 => format!("{} nothing new\n", paint.strong("staged")),
            _ => format!(
                "{} {}; {} bytes stored\n",
                paint.head(Tone::Good, "staged"),
                files(count),
                group(self.stored_bytes)
            ),
        };
        let rows: Vec<(&str, FileState)> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        list(&mut out, &rows, None, paint);
        if self.unchanged != 0 {
            let line = format!("in the index as they are: {}", files(self.unchanged));
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        for path in &self.settled {
            let _ = writeln!(
                out,
                "  {}  {}",
                paint.tone(Tone::Good, "settled"),
                label(path)
            );
        }
        if self.skipped != 0 {
            let n = group(self.skipped);
            let line = format!("skipped: {n} links or folders with a repository");
            let _ = writeln!(out, "  {}", paint.tone(Tone::Care, &line));
        }
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        let rows: Vec<(&str, FileState)> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        lines(&mut out, &rows);
        let mut end = json::end();
        end.number("staged", self.files.len() as u64)
            .number("unchanged", self.unchanged)
            .number("skipped", self.skipped)
            .number("stored_bytes", self.stored_bytes);
        if !self.settled.is_empty() {
            end.number("settled", self.settled.len() as u64);
        }
        out + &end.line() + "\n"
    }
}
/// What changed in the index, for `restore --staged` and `reset -- PATH`.
#[doc(hidden)]
pub fn unstaged(changed: &[(String, FileState)], paint: Paint) -> String {
    let mut out = match changed.len() as u64 {
        0 => format!(
            "{} the index has these files so already\n",
            paint.strong("unchanged:")
        ),
        n => format!(
            "{} {} in the index\n",
            paint.head(Tone::Good, "changed"),
            files(n)
        ),
    };
    let rows: Vec<(&str, FileState)> = changed.iter().map(|(p, s)| (&p[..], *s)).collect();
    list(&mut out, &rows, None, paint);
    out
}
#[doc(hidden)]
pub fn unstaged_json(changed: &[(String, FileState)]) -> String {
    let mut out = String::new();
    let rows: Vec<(&str, FileState)> = changed.iter().map(|(p, s)| (&p[..], *s)).collect();
    lines(&mut out, &rows);
    let mut end = json::end();
    end.number("changed", changed.len() as u64);
    out + &end.line() + "\n"
}
impl crate::Moved {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let at = match &self.head.commit {
            Some(id) => paint.id(id),
            None => "no commit".into(),
        };
        let on = match &self.head.branch {
            Some(branch) => format!(" on {}", paint.strong(branch)),
            None => String::new(),
        };
        let mut out = format!("{} is now at {at}{on}\n", paint.head(Tone::Good, "HEAD"));
        let rows: Vec<(&str, FileState)> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        list(&mut out, &rows, None, paint);
        if let Some(left) = &self.left {
            let short = &left[..left.len().min(12)];
            let line = format!(
                "The commit {short} is on no branch now, and dvn gc removes it once the reflog lets it go. To keep it: dvn branch NAME {short}"
            );
            let _ = writeln!(out, "{}", paint.tone(Tone::Care, &line));
        }
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        let rows: Vec<(&str, FileState)> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        lines(&mut out, &rows);
        let mut end = json::end();
        if let Some(branch) = &self.head.branch {
            end.text("branch", branch);
        }
        if let Some(commit) = &self.head.commit {
            end.text("head", commit);
        }
        if let Some(left) = &self.left {
            end.text("left", left);
        }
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

/// One commit in the log.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Logged {
    /// The change to the selected row, when a key was given.
    pub observation: Option<crate::Observation>,
    pub id: String,
    pub parent: Option<String>,
    /// The commits that this one merged into the line of `parent`. Empty unless it is a
    /// merge. The counts of files are those against `parent`.
    pub merged: Vec<String>,
    /// In UTC, as 2026-12-24T09:30:00Z.
    pub time: String,
    pub added: u64,
    pub modified: u64,
    pub removed: u64,
    pub message: String,
    /// The names of its tags.
    pub tags: Vec<String>,
    /// The branches that name it, those of remotes as `REMOTE/BRANCH`, and whether `HEAD`
    /// stands for it. With a lock there are none: the branches of Git lead then.
    pub branches: Vec<String>,
    pub head: bool,
    /// What else has exactly the files of this commit, such as branches and tags of Git.
    pub git: Vec<String>,
    /// What the commit says beside its message: `author`, `email` and `code`.
    pub notes: BTreeMap<String, String>,
    /// The ID of its files alone. Compare IDs of the same profile.
    pub data: String,
    /// Gear unless a forgotten file left too little to recover its Gear ID.
    pub data_profile: Profile,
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
    /// Positions of the parents to draw, in the order of the log.
    pub(crate) graph: Option<Vec<Vec<usize>>>,
}
impl Logged {
    fn write(&self, paint: Paint, out: &mut String) {
        let tags = match self.tags.is_empty() {
            true => String::new(),
            false => format!("  tags: {}", paint.strong(&self.tags.join(", "))),
        };
        let mut on: Vec<String> = self.branches.iter().map(|name| label(name)).collect();
        if self.head {
            on.insert(0, "HEAD".into())
        }
        let tags = match on.is_empty() {
            true => tags,
            false => format!("  on: {}{tags}", paint.strong(&on.join(", "))),
        };
        let mut names: Vec<String> = self.git.iter().take(4).map(|name| label(name)).collect();
        if self.git.len() > 4 {
            names.push(format!("{} more", group(self.git.len() as u64 - 4)))
        }
        let git = match names.is_empty() {
            true => String::new(),
            false => format!("  git: {}", paint.strong(&names.join(", "))),
        };
        let _ = writeln!(
            out,
            "commit {}  {}  {}{tags}{git}",
            paint.id(&self.id),
            paint.soft(&self.time),
            counts(paint, self.added, self.modified, self.removed)
        );
        let note = |name: &str| self.notes.get(name).map(|text| label(text));
        let mut said = Vec::new();
        match (note("author"), note("email")) {
            (Some(name), Some(email)) => said.push(format!("author: {name} <{email}>")),
            (Some(name), None) => said.push(format!("author: {name}")),
            (None, Some(email)) => said.push(format!("author: <{email}>")),
            (None, None) => {}
        }
        if let Some(code) = note("code") {
            let short: String = code.chars().take(12).collect();
            said.push(format!("code: {short}"))
        }
        let profile = match self.data_profile {
            Profile::Gear => "",
            Profile::Fixed => " (fixed profile, content forgotten)",
        };
        said.push(format!("data: {}{profile}", &self.data[..12]));
        let _ = writeln!(out, "  {}", paint.soft(&said.join("  ")));
        if let Some(parent) = self.parent.as_ref().filter(|_| !self.merged.is_empty()) {
            let short = |id: &String| id[..id.len().min(12)].to_string();
            let mut ids = vec![short(parent)];
            ids.extend(self.merged.iter().map(short));
            let line = format!("merge of: {}", ids.join(" and "));
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        for line in self.message.lines() {
            let _ = writeln!(out, "    {}", label(line));
        }
        if let Some(change) = &self.observation {
            let _ = writeln!(out, "    {}", change.text(paint));
        }
    }
    fn write_one(&self, paint: Paint, out: &mut String) {
        let mut on: Vec<String> = self.head.then(|| "HEAD".to_string()).into_iter().collect();
        on.extend(self.branches.iter().map(|name| label(name)));
        on.extend(self.tags.iter().map(|name| format!("tag: {}", label(name))));
        on.extend(self.git.iter().map(|name| format!("git:{}", label(name))));
        let on = match on.is_empty() {
            true => String::new(),
            false => format!(" ({})", paint.strong(&on.join(", "))),
        };
        // Git's subject is the first paragraph, including wrapped lines.
        let mut subject = String::new();
        for line in self.message.lines().map(str::trim_end) {
            if line.is_empty() {
                if !subject.is_empty() {
                    break;
                }
                continue;
            }
            if !subject.is_empty() {
                subject.push(' ');
            }
            subject.push_str(line);
        }
        let _ = writeln!(out, "{}{on} {}", paint.id(&self.id[..12]), label(&subject));
    }
}
impl Log {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        self.format(paint, false)
    }
    /// One line for each commit: the start of its ID, what names it, and its subject.
    #[doc(hidden)]
    pub fn oneline(&self, paint: Paint) -> String {
        self.format(paint, true)
    }
    fn format(&self, paint: Paint, one: bool) -> String {
        if self.all == 0 {
            return match self.paths.len() {
                0 => "no commits yet\n",
                1 => "no changes for this file\n",
                _ => "no changes for these files\n",
            }
            .into();
        }
        let mut out = String::new();
        let mut lines = String::new();
        let mut graph = crate::graph::Graph::default();
        let write = if one {
            Logged::write_one
        } else {
            Logged::write
        };
        for (n, commit) in self.commits.iter().enumerate() {
            if let Some(parents) = self.graph.as_ref().and_then(|all| all.get(n)) {
                lines.clear();
                write(commit, paint, &mut lines);
                graph.draw(n, parents, &lines, paint, &mut out);
            } else {
                write(commit, paint, &mut out);
            }
        }
        let shown = self.commits.len() as u64;
        if !one && shown < self.all {
            let (shown, all) = (group(shown), self.all);
            let line = format!(
                "{shown} of {} commits listed. All of them: -n {all}",
                group(all)
            );
            let _ = writeln!(out, "{}", paint.soft(&line));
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
            if !c.merged.is_empty() {
                let ids: Vec<String> = c.merged.iter().map(|id| format!("\"{id}\"")).collect();
                line.raw("merged", &format!("[{}]", ids.join(",")));
            }
            line.text("time", &c.time)
                .number("added", c.added)
                .number("modified", c.modified)
                .number("removed", c.removed)
                .text("message", &c.message);
            if !c.tags.is_empty() {
                line.raw("tags", &json::list(c.tags.iter().map(|tag| quote(tag))));
            }
            if c.head {
                line.raw("head", "true");
            }
            if !c.branches.is_empty() {
                let names = c.branches.iter().map(|name| quote(name));
                line.raw("branches", &json::list(names));
            }
            if !c.git.is_empty() {
                line.raw("git", &json::list(c.git.iter().map(|name| quote(name))));
            }
            line.text("data", &c.data);
            if let Some(change) = &c.observation {
                line.raw("observation", &change.json());
            }
            if c.data_profile == Profile::Fixed {
                line.text("data_profile", "fixed");
            }
            for field in ["author", "email", "code"] {
                if let Some(text) = c.notes.get(field) {
                    line.text(field, text);
                }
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
    /// Versions of files that were forgotten on purpose. They are not among `files`.
    pub forgotten: u64,
}
impl Verified {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let forgotten = match self.forgotten {
            0 => String::new(),
            n => format!("; {} forgotten on purpose", group(n)),
        };
        // One of a kind is not "1 commits".
        let some = |n: u64, one: &str, many: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{} {many}", group(n)),
        };
        format!(
            "{} {}, {}, {}{forgotten}\n",
            paint.head(Tone::Good, "verified:"),
            some(self.commits, "commit", "commits"),
            some(self.files, "version of a file", "versions of files"),
            some(self.chunks, "chunk", "chunks")
        )
    }
    pub fn json(&self) -> String {
        let mut end = json::end();
        end.flag("sound", true)
            .number("commits", self.commits)
            .number("file_versions", self.files)
            .number("chunks", self.chunks)
            .number("forgotten", self.forgotten)
            .number("damaged", 0);
        end.line() + "\n"
    }
}
/// A version of a file that cannot be restored.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Damaged {
    pub path: String,
    /// The newest commit that has it, or `:index` for a version only staged.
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
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let count = self.files.len() as u64;
        let what = match count {
            0 if self.commits.is_empty() && self.history.is_none() => {
                " bytes that no version of a file needs".to_string()
            }
            0 => String::new(),
            1 => " 1 version of a file".to_string(),
            _ => format!(" {} versions of files", group(count)),
        };
        let mut out = format!("{}{what}\n", paint.head(Tone::Bad, "damaged:"));
        for file in &self.files {
            let _ = writeln!(out, "  {}  {}", paint.id(&file.commit), label(&file.path));
        }
        for id in &self.commits {
            let _ = writeln!(out, "  {}  the list of its files", paint.id(id));
        }
        if let Some(id) = &self.history {
            let _ = writeln!(out, "  {}  could not read this commit", paint.id(id));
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
    /// The commit whose files these are, or `dvn.lock`, or the name of a version that got
    /// one with [`Repo::name_version`](crate::Repo::name_version).
    pub from: String,
    /// The new commit, if this was a revert.
    pub commit: Option<String>,
    /// The commit that the revert undid, if it was not the latest. The files are then
    /// not those of `from`: only what that commit changed went back.
    pub undone: Option<String>,
    pub files: Vec<(String, FileState)>,
}
impl Restored {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let count = self.files.len() as u64;
        let commit = self.from.len() == 64 && self.from.bytes().all(|b| b.is_ascii_hexdigit());
        let from = match commit {
            true => paint.id(&self.from),
            false => paint.tone(Tone::Care, &self.from),
        };
        let mut out = match &self.commit {
            Some(id) if self.undone.is_some() => format!(
                "{} the commit {} with the new commit {}",
                paint.head(Tone::Good, "reverted"),
                paint.id(self.undone.as_deref().unwrap_or_default()),
                paint.id(id)
            ),
            Some(id) => format!(
                "{} to {from} with the new commit {}",
                paint.head(Tone::Good, "reverted"),
                paint.id(id)
            ),
            None if count == 0 => format!("the files are as in {from} already"),
            None => format!("{} from {from}", paint.head(Tone::Good, "restored")),
        };
        if count != 0 {
            let _ = write!(out, ": {} changed", files(count));
        }
        out.push('\n');
        let all: Vec<_> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        list(&mut out, &all, None, paint);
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
        if let Some(id) = &self.undone {
            end.text("undone", id);
        }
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
    /// Commits that no name leads to and that the reflog keeps.
    pub held: u64,
}
impl Reclaimed {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let held = match self.held {
            0 => String::new(),
            n => {
                let line = format!(
                    "  the reflog keeps {} that no branch leads to. To let {} go: dvn reflog expire --expire=now --all, then dvn gc",
                    match n {
                        1 => "1 commit".to_string(),
                        n => format!("{} commits", group(n)),
                    },
                    if n == 1 { "it" } else { "them" }
                );
                paint.soft(&line) + "\n"
            }
        };
        if self.files == 0 && self.packed_bytes == 0 {
            return "nothing to remove\n".to_string() + &held;
        }
        let action = paint.strong(if self.dry { "removable:" } else { "removed:" });
        let mut out = format!(
            "{action} {} bytes in {}",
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
        out + "\n" + &held
    }
    pub fn json(&self) -> String {
        let mut end = json::end();
        end.flag("dry_run", self.dry)
            .number("files", self.files)
            .number("bytes", self.bytes)
            .number("packed_bytes", self.packed_bytes)
            .number("fewer_packs", self.packs);
        if self.held != 0 {
            end.number("held_commits", self.held);
        }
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
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(self, paint: Paint) -> String {
        let how = match self {
            Self::Nothing => return "nothing to recover\n".into(),
            Self::Undone => "undone",
            Self::Finished => "finished",
        };
        let head = paint.head(Tone::Good, "recovered:");
        format!("{head} the interrupted checkout was {how}\n")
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

impl crate::Merged {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        use crate::MergeEnd;
        let from = paint.id(&self.from);
        let at = match &self.head.commit {
            Some(id) => paint.id(id),
            None => "no commit".into(),
        };
        let on = match &self.head.branch {
            Some(branch) => paint.strong(branch),
            None => "HEAD".into(),
        };
        let count = self.files.len() as u64;
        let changed = match count {
            0 => String::new(),
            n => format!(": {} changed", files(n)),
        };
        let mut out = match self.end {
            MergeEnd::UpToDate => {
                format!("{} {on} has {from} already\n", paint.strong("up to date:"))
            }
            MergeEnd::Forward => format!(
                "{} {on} forward to {at}{changed}\n",
                paint.head(Tone::Good, "moved")
            ),
            MergeEnd::Merged => format!(
                "{} {from} into {on} with the commit {at}{changed}\n",
                paint.head(Tone::Good, "merged")
            ),
            MergeEnd::Conflicts => format!(
                "{} {} that both sides changed. The merge of {from} into {on} is open\n",
                paint.head(Tone::Bad, "unmerged:"),
                files(self.unmerged.len() as u64)
            ),
            MergeEnd::Aborted => format!(
                "{} the merge of {from}. {on} is at {at}{changed}\n",
                paint.head(Tone::Good, "undid")
            ),
        };
        if self.end == MergeEnd::Conflicts {
            let width = self.unmerged.iter().map(|(_, how)| how.words().len());
            let width = width.max().unwrap_or(0);
            for (path, how) in &self.unmerged {
                let how = paint.tone(Tone::Bad, &format!("{:width$}", how.words()));
                let _ = writeln!(out, "  {how}  {}", label(path));
            }
            for line in [
                "Each is here as this branch has it. The other side: dvn diff --theirs",
                "Make the file right, or take a side whole: dvn restore --theirs PATH",
                "Then: dvn add PATH, and dvn merge --continue. To go back: dvn merge --abort",
            ] {
                let _ = writeln!(out, "  {}", paint.soft(line));
            }
            if count != 0 {
                let _ = writeln!(
                    out,
                    "{} {}",
                    paint.strong("taken from the other side:"),
                    files(count)
                );
            }
        }
        let all: Vec<_> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        list(&mut out, &all, None, paint);
        out
    }
    pub fn json(&self) -> String {
        self.json_with(|_| {})
    }
    /// The same, with more fields at the end.
    pub(crate) fn json_with(&self, more: impl FnOnce(&mut Object)) -> String {
        use crate::MergeEnd;
        let mut out = String::new();
        let rows: Vec<(&str, FileState)> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        lines(&mut out, &rows);
        for (path, how) in &self.unmerged {
            let mut line = Object::new("unmerged");
            line.text("path", path).text("how", how.name());
            let _ = writeln!(out, "{}", line.line());
        }
        let mut end = json::end();
        end.text(
            "merge",
            match self.end {
                MergeEnd::UpToDate => "up-to-date",
                MergeEnd::Forward => "forward",
                MergeEnd::Merged => "merged",
                MergeEnd::Conflicts => "conflicts",
                MergeEnd::Aborted => "aborted",
            },
        );
        if let Some(branch) = &self.head.branch {
            end.text("branch", branch);
        }
        if let Some(commit) = &self.head.commit {
            end.text("head", commit);
        }
        end.text("from", &self.from);
        if let Some(commit) = &self.commit {
            end.text("commit", commit);
        }
        end.number("files", self.files.len() as u64)
            .number("unmerged", self.unmerged.len() as u64);
        more(&mut end);
        out + &end.line() + "\n"
    }
}
impl crate::Switched {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let done = |word: &str| paint.head(Tone::Good, word);
        let at = match &self.head.commit {
            Some(id) => format!(" at {}", paint.id(id)),
            None => ", which has no commit yet".into(),
        };
        let mut out = match (&self.head.branch, self.created) {
            (Some(name), true) => {
                format!(
                    "{} to the new branch {}{at}",
                    done("switched"),
                    paint.strong(name)
                )
            }
            (Some(name), false) => {
                format!(
                    "{} to the branch {}{at}",
                    done("switched"),
                    paint.strong(name)
                )
            }
            (None, _) => format!("{} to no branch{at}", done("switched")),
        };
        let count = self.files.len() as u64;
        if count != 0 {
            let _ = write!(out, ": {} changed", files(count));
        }
        out.push('\n');
        let all: Vec<_> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        list(&mut out, &all, None, paint);
        if let Some(left) = &self.left {
            let short = &left[..12];
            let line = format!(
                "The commit {short} is on no branch now, and dvn gc removes it once the reflog lets it go. To keep it: dvn branch NAME {short}"
            );
            let _ = writeln!(out, "{}", paint.tone(Tone::Care, &line));
        }
        if self.head.branch.is_none() {
            let _ = writeln!(
                out,
                "{}",
                paint.soft(
                    "Commits made here belong to no branch. To keep them: dvn switch -c NAME"
                )
            );
        }
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        let all: Vec<_> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        lines(&mut out, &all);
        let mut end = json::end();
        match &self.head.branch {
            Some(name) => end.text("branch", name),
            None => end.raw("branch", "null"),
        };
        match &self.head.commit {
            Some(id) => end.text("commit", id),
            None => end.raw("commit", "null"),
        };
        match &self.left {
            Some(id) => end.text("left", id),
            None => end.raw("left", "null"),
        };
        end.flag("created", self.created)
            .number("files", all.len() as u64);
        out + &end.line() + "\n"
    }
}

impl crate::Sequencing {
    /// What it is called, and its command.
    pub fn words(&self) -> (&'static str, &'static str) {
        match self.rebase {
            true => ("rebase", "dvn rebase"),
            false => ("cherry-pick", "dvn cherry-pick"),
        }
    }
}
impl crate::Sequenced {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    fn words(&self) -> (&'static str, &'static str) {
        match self.rebase {
            true => ("rebase", "dvn rebase"),
            false => ("cherry-pick", "dvn cherry-pick"),
        }
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        use crate::SequenceEnd;
        let (what, command) = self.words();
        let short = |id: &str| paint.id(&id[..id.len().min(12)]);
        let at = match &self.head.commit {
            Some(id) => paint.id(id),
            None => "no commit".into(),
        };
        let on = match &self.head.branch {
            Some(branch) => paint.strong(branch),
            None => "HEAD".into(),
        };
        let applied = self.commits.iter().filter(|c| c.commit.is_some()).count() as u64;
        let commits = |n: u64| match n {
            1 => "1 commit".to_string(),
            n => format!("{} commits", group(n)),
        };
        let mut out = String::new();
        for commit in &self.commits {
            let _ = match &commit.commit {
                Some(new) => writeln!(
                    out,
                    "  {} {} as {}  {}",
                    paint.tone(Tone::Good, "applied    "),
                    short(&commit.from),
                    short(new),
                    commit.subject
                ),
                None => writeln!(
                    out,
                    "  {} {}  {}",
                    paint.soft("passed over"),
                    short(&commit.from),
                    commit.subject
                ),
            };
        }
        let head = match self.end {
            SequenceEnd::Done if self.rebase => format!(
                "{} {on}: {} applied, now at {at}\n",
                paint.head(Tone::Good, "rebased"),
                commits(applied)
            ),
            SequenceEnd::Done => format!(
                "{} {} to {on}, now at {at}\n",
                paint.head(Tone::Good, "applied"),
                commits(applied)
            ),
            SequenceEnd::Paused => {
                let last = self.commits.last().and_then(|c| c.commit.as_deref());
                format!(
                    "{} after the commit {}, as it was told, and {} to come\n  {}\n",
                    paint.head(Tone::Care, "waiting"),
                    short(last.unwrap_or_default()),
                    match self.left {
                        0 => "no commit is".to_string(),
                        1 => "1 commit is".to_string(),
                        n => format!("{} commits are", group(n)),
                    },
                    paint.soft("Change it: dvn commit --amend -m \"...\", with what you staged. Then: dvn rebase --continue. To go back: dvn rebase --abort")
                )
            }
            SequenceEnd::UpToDate => {
                format!(
                    "{} {on} starts there already\n",
                    paint.strong("up to date:")
                )
            }
            SequenceEnd::Forward => {
                format!("{} {on} to {at}\n", paint.head(Tone::Good, "moved"))
            }
            SequenceEnd::Aborted => format!(
                "{} the {what}. {on} is at {at}\n",
                paint.head(Tone::Good, "undid")
            ),
            SequenceEnd::Stopped if self.unmerged.is_empty() => format!(
                "{} {} would make no change.\n  To pass over it, run {command} --skip. To go back, run {command} --abort.\n",
                paint.head(Tone::Bad, "stopped:"),
                short(self.stopped.as_deref().unwrap_or_default())
            ),
            SequenceEnd::Stopped => {
                let stopped = self.stopped.as_deref().unwrap_or_default();
                format!(
                    "{} {} that both sides changed. The {what} stopped at {}, and {} to come\n",
                    paint.head(Tone::Bad, "unmerged:"),
                    files(self.unmerged.len() as u64),
                    short(stopped),
                    match self.left {
                        0 => "no commit is".to_string(),
                        1 => "1 commit is".to_string(),
                        n => format!("{} commits are", group(n)),
                    }
                )
            }
        };
        out = head + &out;
        if self.end == SequenceEnd::Stopped && !self.unmerged.is_empty() {
            let width = self.unmerged.iter().map(|(_, how)| how.words().len());
            let width = width.max().unwrap_or(0);
            for (path, how) in &self.unmerged {
                let how = paint.tone(Tone::Bad, &format!("{:width$}", how.words()));
                let _ = writeln!(out, "  {how}  {}", label(path));
            }
            let then = format!(
                "Then: dvn add PATH, and {command} --continue. To pass over the commit: {command} --skip. To go back: {command} --abort"
            );
            for line in [
                "Each is here as this branch has it. The commit's side: dvn diff --theirs",
                "Make the file right, or take a side whole: dvn restore --theirs PATH",
                &then,
            ] {
                let _ = writeln!(out, "  {}", paint.soft(line));
            }
        }
        out
    }
    pub fn json(&self) -> String {
        use crate::SequenceEnd;
        let mut out = String::new();
        for commit in &self.commits {
            let mut line = Object::new("applied");
            line.text("from", &commit.from);
            match &commit.commit {
                Some(new) => line.text("commit", new),
                None => line.raw("commit", "null"),
            };
            line.text("subject", &commit.subject);
            let _ = writeln!(out, "{}", line.line());
        }
        for (path, how) in &self.unmerged {
            let mut line = Object::new("unmerged");
            line.text("path", path).text("how", how.name());
            let _ = writeln!(out, "{}", line.line());
        }
        let mut end = json::end();
        end.text(
            match self.rebase {
                true => "rebase",
                false => "cherry_pick",
            },
            match self.end {
                SequenceEnd::Done => "done",
                SequenceEnd::Stopped => "stopped",
                SequenceEnd::Paused => "paused",
                SequenceEnd::UpToDate => "up-to-date",
                SequenceEnd::Forward => "forward",
                SequenceEnd::Aborted => "aborted",
            },
        );
        if let Some(branch) = &self.head.branch {
            end.text("branch", branch);
        }
        if let Some(commit) = &self.head.commit {
            end.text("head", commit);
        }
        if let Some(stopped) = &self.stopped {
            end.text("stopped", stopped)
                .number("unmerged", self.unmerged.len() as u64);
        }
        end.number("left", self.left);
        out + &end.line() + "\n"
    }
}
impl crate::Stashed {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        use crate::StashEnd;
        let name = |stash: &crate::Stash| format!("stash@{{{}}}", stash.n);
        let mut out = match (self.end, &self.stash) {
            (StashEnd::Nothing, _) => {
                "nothing to stash: every tracked file is as the last commit has it\n".to_string()
            }
            (StashEnd::Saved, Some(stash)) => format!(
                "{} {}: {}\n",
                paint.head(Tone::Good, "stashed"),
                paint.strong(&name(stash)),
                stash.message
            ),
            (StashEnd::Applied, Some(stash)) => format!(
                "{} {}: {}\n",
                paint.head(Tone::Good, "applied"),
                paint.strong(&name(stash)),
                stash.message
            ),
            (StashEnd::Popped, Some(stash)) => format!(
                "{} {} and dropped it: {}\n",
                paint.head(Tone::Good, "applied"),
                paint.strong(&name(stash)),
                stash.message
            ),
            (_, Some(stash)) => format!(
                "{} {} ({})\n",
                paint.head(Tone::Good, "dropped"),
                paint.strong(&name(stash)),
                paint.id(&stash.commit)
            ),
            (_, None) => match self.dropped {
                0 => "nothing is stashed\n".to_string(),
                1 => format!("{} 1 entry\n", paint.head(Tone::Good, "dropped")),
                n => format!(
                    "{} {} entries\n",
                    paint.head(Tone::Good, "dropped"),
                    group(n)
                ),
            },
        };
        let all: Vec<_> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        list(&mut out, &all, None, paint);
        out
    }
    pub fn json(&self) -> String {
        use crate::StashEnd;
        let mut out = String::new();
        let rows: Vec<(&str, FileState)> = self.files.iter().map(|(p, s)| (&p[..], *s)).collect();
        lines(&mut out, &rows);
        let mut end = json::end();
        end.text(
            "stash",
            match self.end {
                StashEnd::Saved => "saved",
                StashEnd::Nothing => "nothing",
                StashEnd::Applied => "applied",
                StashEnd::Popped => "popped",
                StashEnd::Dropped => "dropped",
            },
        );
        if let Some(stash) = &self.stash {
            end.number("n", stash.n)
                .text("commit", &stash.commit)
                .text("message", &stash.message);
        }
        end.number("files", self.files.len() as u64)
            .number("dropped", self.dropped);
        out + &end.line() + "\n"
    }
}
/// What is stashed, as lines of text.
pub fn stash_list(all: &[crate::Stash], paint: Paint) -> String {
    let mut out = String::new();
    for stash in all {
        let name = format!("stash@{{{}}}", stash.n);
        let _ = writeln!(out, "{}: {}", paint.strong(&name), stash.message);
    }
    out
}
pub fn stash_list_json(all: &[crate::Stash]) -> String {
    let mut out = String::new();
    for stash in all {
        let mut line = Object::new("stash");
        line.number("n", stash.n)
            .text("commit", &stash.commit)
            .text("time", &stash.time)
            .text("message", &stash.message);
        let _ = writeln!(out, "{}", line.line());
    }
    let mut end = json::end();
    end.number("stashes", all.len() as u64);
    out + &end.line() + "\n"
}
/// The reflog, as lines of text: the newest move of `HEAD` first.
pub fn reflog(all: &[crate::Reflogged], of: &str, paint: Paint) -> String {
    let mut out = String::new();
    for entry in all {
        let id = match &entry.commit {
            Some(id) => paint.id(&id[..id.len().min(12)]),
            None => "no commit   ".into(),
        };
        let gone = match entry.gone {
            true => paint.soft(" (no longer here)"),
            false => String::new(),
        };
        let name = format!("{of}@{{{}}}", entry.n);
        let _ = writeln!(out, "{id} {}: {}{gone}", paint.strong(&name), entry.what);
    }
    out
}
pub fn reflog_json(all: &[crate::Reflogged]) -> String {
    let mut out = String::new();
    for entry in all {
        let mut line = Object::new("reflog");
        line.number("n", entry.n);
        for (name, id) in [("commit", &entry.commit), ("from", &entry.from)] {
            match id {
                Some(id) => line.text(name, id),
                None => line.raw(name, "null"),
            };
        }
        line.text("time", &entry.time).text("what", &entry.what);
        if entry.gone {
            line.flag("gone", true);
        }
        let _ = writeln!(out, "{}", line.line());
    }
    let mut end = json::end();
    end.number("entries", all.len() as u64);
    out + &end.line() + "\n"
}
