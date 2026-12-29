use super::{FileState, label, lines, list};
use crate::{
    json::{self, Object},
    paint::{Paint, Tone},
    report::files,
    rows::group,
};
use std::fmt::Write;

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
