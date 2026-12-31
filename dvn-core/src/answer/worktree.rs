use super::{
    FileState, LISTED, Status, conflict_advice, conflict_lines, conflicts, label, lines, list,
    warn_left,
};
use crate::{
    json::{self, Object},
    paint::{Paint, Tone},
    report::files,
    rows::group,
};
use std::{collections::BTreeMap, fmt::Write};

#[derive(Default)]
struct Change {
    staged: Option<FileState>,
    unstaged: Option<FileState>,
    unmerged: Option<crate::Unmerged>,
}

impl Status {
    fn pending(&self) -> impl Iterator<Item = (&str, FileState)> {
        self.files
            .iter()
            .filter(|(_, state)| *state != FileState::Unchanged)
            .map(|(path, state)| (path.as_str(), *state))
    }
    /// The state of one file.
    pub fn of(&self, path: &str) -> Option<FileState> {
        self.files.iter().find(|(p, _)| p == path).map(|(_, s)| *s)
    }
    pub fn text(&self, limit: Option<u64>) -> String {
        self.painted(limit, Paint(false))
    }
    /// A file can have changes on both sides of the index. Count it only once.
    fn changes(&self) -> BTreeMap<&str, Change> {
        let mut changes: BTreeMap<&str, Change> = BTreeMap::new();
        if self.head.is_none() {
            // With dvn.lock Git owns the index.
            for (path, state) in self.pending() {
                changes.entry(path).or_default().unstaged = Some(state);
            }
        } else {
            for (path, state) in &self.staged {
                changes.entry(path).or_default().staged = Some(*state);
            }
            for (path, state) in &self.unstaged {
                changes.entry(path).or_default().unstaged = Some(*state);
            }
        }
        for (path, how) in &self.unmerged {
            changes.entry(path).or_default().unmerged = Some(*how);
        }
        changes
    }
    fn clean(&self) -> bool {
        self.staged.is_empty()
            && self.unstaged.is_empty()
            && self.unmerged.is_empty()
            && self.merging.is_none()
            && self.sequence.is_none()
    }
    /// One line for each file that is staged, changed or untracked, as `git status -s` has
    /// them: the first letter is what is staged, and the second what is not.
    pub fn short(&self) -> String {
        let letter = |state: Option<FileState>| match state {
            Some(FileState::Added) => 'A',
            Some(FileState::Modified) => 'M',
            Some(FileState::Removed | FileState::Missing) => 'D',
            _ => ' ',
        };
        let mut out = String::new();
        for (path, change) in self.changes() {
            if let Some(how) = change.unmerged {
                let _ = writeln!(out, "{} {}", how.letters(), label(path));
            } else {
                let x = letter(change.staged);
                let y = letter(change.unstaged);
                if (x, y) != (' ', ' ') {
                    let _ = writeln!(out, "{x}{y} {}", label(path));
                }
            }
        }
        for path in &self.untracked {
            let _ = writeln!(out, "?? {}", label(path));
        }
        out
    }
    fn sections(&self, head: &crate::Head, limit: usize, paint: Paint) -> String {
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
            conflicts(&mut out, &self.unmerged, limit, paint);
            let sequence = self.sequence.as_ref().map(|way| way.words().1);
            conflict_advice(&mut out, "other", sequence, paint);
        }
        let all = self.files.len() as u64;
        if self.clean() {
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
            list(out, rows, limit, paint);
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
            for path in self.untracked.iter().take(limit) {
                let _ = writeln!(out, "  {}", label(path));
            }
            if count > limit {
                let line = format!(
                    "{} of {} listed. All of them: --json",
                    group(limit as u64),
                    group(count as u64)
                );
                let _ = writeln!(out, "  {}", paint.soft(&line));
            }
        }
        out
    }
    #[doc(hidden)]
    pub fn painted(&self, limit: Option<u64>, paint: Paint) -> String {
        let limit = limit.map_or(LISTED, |n| usize::try_from(n).unwrap_or(usize::MAX));
        if let Some(head) = &self.head {
            return self.sections(head, limit, paint);
        }
        let clean = paint.head(Tone::Good, "clean:");
        let pending: Vec<_> = self.pending().collect();
        let all = self.files.len() as u64;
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
            lines(&mut out, &self.files);
            let pending = self.pending().count() as u64;
            let mut end = json::end();
            end.number("files", self.files.len() as u64)
                .number("pending", pending)
                .flag("clean", pending == 0);
            return out + &end.line() + "\n";
        };
        let changes = self.changes();
        for (path, state) in &self.files {
            let mut line = Object::new("file");
            line.text("path", path).text("state", state.name());
            if let Some(change) = changes.get(path.as_str()) {
                if let Some(state) = change.staged {
                    line.text("staged", state.name());
                }
                if let Some(state) = change.unstaged {
                    line.text("unstaged", state.name());
                }
            }
            let _ = writeln!(out, "{}", line.line());
        }
        conflict_lines(&mut out, &self.unmerged);
        for path in &self.untracked {
            let mut line = Object::new("untracked");
            line.text("path", path);
            let _ = writeln!(out, "{}", line.line());
        }
        let mut end = json::end();
        if let Some(branch) = &head.branch {
            end.text("branch", branch);
        }
        if let Some(commit) = &head.commit {
            end.text("head", commit);
        }
        end.number("files", self.files.len() as u64)
            .number("pending", changes.len() as u64)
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
        end.flag("clean", self.clean());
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
        list(&mut out, &self.files, LISTED, paint);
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
        lines(&mut out, &self.files);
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
    list(&mut out, changed, LISTED, paint);
    out
}

#[doc(hidden)]
pub fn unstaged_json(changed: &[(String, FileState)]) -> String {
    let mut out = String::new();
    lines(&mut out, changed);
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
        list(&mut out, &self.files, LISTED, paint);
        if let Some(left) = &self.left {
            warn_left(&mut out, left, paint);
        }
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        lines(&mut out, &self.files);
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
