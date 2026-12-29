use super::{FileState, LISTED, Status, label, lines, list};
use crate::{
    json::{self, Object},
    paint::{Paint, Tone},
    report::files,
    rows::group,
};
use std::{collections::BTreeMap, fmt::Write};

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
