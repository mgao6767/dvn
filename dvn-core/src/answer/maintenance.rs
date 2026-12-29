use super::{FileState, label, lines, list};
use crate::{
    json::{self, Object, quote},
    paint::{Paint, Tone},
    report::files,
    rows::group,
};
use std::fmt::Write;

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
