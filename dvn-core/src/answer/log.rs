use super::{counts, label};
use crate::{
    Profile,
    json::{self, Object, quote},
    paint::Paint,
    rows::group,
};
use std::{collections::BTreeMap, fmt::Write};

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
