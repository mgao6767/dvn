//! Version control for large data files, for programs. The command `dvn` is
//! built on it.
//!
//! ```
//! use dvn_core::{Change, DiffItem, DiffOptions, Repo, Value};
//! use std::{fs, ops::ControlFlow};
//!
//! # fn main() -> dvn_core::Result<()> {
//! # let work = std::env::temp_dir().join(format!("dvn-doc-{}", std::process::id()));
//! # fs::create_dir_all(&work)?;
//! Repo::init(&work)?;
//! let mut repo = Repo::open(&work, true)?;
//! fs::write(work.join("loans.csv"), "loan,rate\n41,3.5\n42,4.16\n")?;
//! repo.track(&["loans.csv".into()], true)?;
//! let first = repo.commit("first version")?;
//! assert_eq!((first.new, first.added), (true, 1));
//!
//! fs::write(work.join("loans.csv"), "loan,rate\n41,3.5\n42,9.99\n")?;
//! repo.diff_items(&[], &[], &DiffOptions::default(), |item| {
//!     match item {
//!         DiffItem::File(file) => assert_eq!(file.counts.unwrap().changed, 1),
//!         DiffItem::Row(row) => {
//!             assert_eq!(row.change, Change::Changed);
//!             let new = row.new.unwrap();
//!             assert_eq!((new.number, &new.values[1]), (3, &Value::Text(b"9.99".to_vec())));
//!         }
//!         _ => {}
//!     }
//!     ControlFlow::Continue(())
//! })?;
//! # drop(repo);
//! # fs::remove_dir_all(&work)?;
//! # Ok(())
//! # }
//! ```
//!
//! - **Opening.** [`Repo::open`] waits while another program uses the repository.
//!   [`OpenOptions`] can limit that, and can keep the history outside the working folder.
//!   A `Repo` holds its lock until it is dropped: one writer, or any number of readers.
//! - **Long work.** A [`Watch`] tells how much was read and stops the work, from any thread.
//! - **Rows.** [`Repo::diff_items`], [`diff_files_items`], [`Repo::show_items`] and
//!   [`show_file_items`] hand over one row at a time, so memory stays within the limits
//!   however many there are. The same names without `items` write text or JSON.
//! - **Git.** If the folder has a file [`dvn.lock`](Lock), the working files are compared with
//!   what it names, and a commit updates it. [`Repo::start_lock`] writes the first one.
//! - **Errors** have a [kind](Error::kind) and a stable [name](Error::name). The commands in
//!   [`Error::next`] are for the command line.
//! - **Limits** belong to each operation. Only the buffers that wait to be used again are
//!   shared by the whole process, and there the last limit that was set counts. So two
//!   operations at once can together take as much as both of their limits.
//!
//! Until 1.0, a minor version may change this library, and the change log says how. Enums
//! and structs are marked so that they can grow. What the documentation does not show may
//! change at any time.
mod answer;
mod buffer;
mod checkout;
mod codec;
mod compare;
#[cfg_attr(not(feature = "cuda"), path = "no_device.rs")]
mod device;
mod diff;
mod forget;
mod format;
mod found;
mod gear;
mod graph;
mod guide;
mod history;
mod http;
mod identity;
mod index;
#[doc(hidden)]
pub mod json;
mod limits;
mod list;
mod lock;
mod maintenance;
mod map;
mod merge;
mod model;
mod names;
mod observation;
mod pack;
mod pages;
mod paint;
mod parallel;
mod paths;
mod peek;
mod recent;
mod reflog;
mod remote;
mod repo;
mod report;
mod reuse;
mod revision;
mod rows;
mod scan;
mod seen;
mod sequence;
mod sink;
mod space;
mod stash;
mod table;
mod tags;
#[cfg(test)]
mod tests;
mod tree;
mod watch;
mod web;
mod wire;

pub use answer::{
    Committed, Damage, Damaged, FileState, Log, Logged, Reclaimed, Recovery, Restored, Status,
    Tracked, Verified,
};
pub use answer::{reflog, reflog_json, stash_list, stash_list_json};
pub use answer::{unstaged, unstaged_json};
pub use diff::{Change, DiffOptions, Outcome, diff_files, diff_files_items};
pub use forget::{Forgotten, ForgottenFile};
pub use found::{
    ColumnDiff, DiffItem, FileDiff, FileInfo, Row, RowCounts, RowDiff, ShowItem, Value,
};
pub use http::backend as http_backend;
pub use index::{AddOptions, IGNORE, Moved, Reset, Staged};
#[doc(hidden)]
pub use index::{EMPTY as EMPTY_REV, HEAD as HEAD_REV, INDEX as INDEX_REV, Ignores};
pub use limits::{Drive, Limits};
pub use lock::{Lock, LockState, Locked, LockedFile, check_lock};
#[doc(hidden)]
pub use merge::{BASE as BASE_REV, OURS as OURS_REV, THEIRS as THEIRS_REV};
pub use merge::{MergeEnd, MergeOptions, Merged, Unmerged};
pub use model::{EDIT, FIXUP, PICK, SQUASH};
pub use names::{Branch, Head, Start, Switched};
pub use observation::Observation;
pub use pages::Profile;
#[doc(hidden)]
pub use paint::{Paint, Tone};
pub use paths::earlier as earlier_name;
pub use peek::{ShowOptions, show_file, show_file_items};
pub use reflog::{Expire, Reflogged};
pub use remote::{
    Cloned, Copied, Fetched, NameChange, ORIGIN, Pulled, PushOptions, Pushed, RemoteBranch,
    Upstream,
};
pub use repo::{CommitProgress, Device, Notes, OpenOptions, Repo, default_workers};
#[doc(hidden)]
pub use report::split_names;
pub use revision::RevisionRange;
#[doc(hidden)]
pub use scan::{boundaries, gear_boundaries};
pub use sequence::{Applied, Plan, SequenceEnd, Sequenced, Sequencing};
pub use space::available as available_bytes;
pub use stash::{Stash, StashEnd, Stashed};
pub use tags::Tag;
pub use watch::Watch;
pub use wire::answer_other as answer_remote;

/// What went wrong, for a person and for a program.
#[derive(Debug)]
#[non_exhaustive]
pub struct Error {
    /// The exit code of the command line.
    pub code: i32,
    /// What programs go by. A name keeps its meaning for good.
    pub name: &'static str,
    pub message: String,
    /// The file that it is about.
    pub path: Option<String>,
    /// What can be done: a purpose and a command. None of them destroys data unless its
    /// purpose says so.
    pub next: Vec<(&'static str, String)>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    /// What was asked for does not exist or makes no sense.
    Invocation,
    /// What is on the disk is in the way.
    Conflict,
    /// Another program uses the repository.
    Busy,
    /// Stored data is damaged.
    Integrity,
    /// The work was stopped on request.
    Cancelled,
    Io,
}
impl Error {
    fn new(code: i32, name: &'static str, message: String) -> Self {
        Self {
            code,
            name,
            message,
            path: None,
            next: Vec::new(),
        }
    }
    pub fn kind(&self) -> ErrorKind {
        match self.code {
            _ if self.name == "cancelled" => ErrorKind::Cancelled,
            _ if self.name == "repository-busy" => ErrorKind::Busy,
            2 => ErrorKind::Invocation,
            3 => ErrorKind::Conflict,
            4 => ErrorKind::Integrity,
            _ => ErrorKind::Io,
        }
    }
    pub fn invalid(s: impl Into<String>) -> Self {
        Self::new(2, "usage", s.into())
    }
    pub(crate) fn conflict(s: impl Into<String>) -> Self {
        Self::new(3, "conflict", s.into())
    }
    pub(crate) fn unsupported(s: impl Into<String>) -> Self {
        Self::new(5, "unsupported", s.into())
    }
    /// The same under a name of its own.
    pub fn named(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }
    /// The same about this file.
    pub fn about(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }
    /// The same with one more thing that can be done.
    pub fn next(mut self, purpose: &'static str, command: impl Into<String>) -> Self {
        self.next.push((purpose, command.into()));
        self
    }
    /// The same with another message.
    pub(crate) fn told(mut self, change: impl FnOnce(&str) -> String) -> Self {
        self.message = change(&self.message);
        self
    }
    /// The error in the lines that a person reads.
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    /// The same about what is wrong, but does not keep the command from its work.
    pub fn warning_text(&self) -> String {
        self.warning_painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        self.lines("error", Tone::Bad, paint)
    }
    #[doc(hidden)]
    pub fn warning_painted(&self, paint: Paint) -> String {
        self.lines("warning", Tone::Care, paint)
    }
    fn lines(&self, kind: &str, tone: Tone, paint: Paint) -> String {
        // Names of files and of revisions are in it, whoever chose them.
        let message: Vec<String> = self.message.split('\n').map(visible).collect();
        let head = paint.head(tone, &format!("{kind}[{}]:", self.name));
        let mut out = format!("{head} {}\n", message.join("\n"));
        let width = self.next.iter().map(|(what, _)| what.len()).max();
        for (what, command) in &self.next {
            let width = width.unwrap_or(0) + 1;
            let command = paint.command(what, &visible(command));
            out.push_str(&format!("  {:width$} {command}\n", format!("{what}:")))
        }
        out
    }
    /// The error as one line of JSON.
    pub fn json(&self) -> String {
        let mut out = self.object("error");
        out.number("exit", self.code as u64).line()
    }
    pub fn warning_json(&self) -> String {
        self.object("warning").line()
    }
    fn object(&self, kind: &str) -> json::Object {
        let mut out = json::Object::new(kind);
        out.text(kind, self.name).text("message", &self.message);
        if let Some(path) = &self.path {
            out.text("path", path);
        }
        let next = self.next.iter().map(|(purpose, command)| {
            let (purpose, command) = (json::quote(purpose), json::quote(command));
            format!("{{\"purpose\":{purpose},\"command\":{command}}}")
        });
        out.raw("next", &json::list(next));
        out
    }
}
/// A text for a terminal in which nothing moves the cursor, changes colours or hides.
pub fn visible(text: &str) -> String {
    rows::show(text.as_bytes(), usize::MAX)
}
/// A word of a command as PowerShell takes it on Windows, and as sh takes it elsewhere.
/// Whatever is in the name of a file, a command that is suggested must not do more.
pub fn word(text: &str) -> String {
    quoted(text, cfg!(windows))
}
fn quoted(text: &str, windows: bool) -> String {
    let plain = |c: char| c.is_alphanumeric() || "_-./~:=+@%".contains(c);
    if text.chars().all(plain) && !text.starts_with(['~', '=', '@', '%']) && !text.is_empty() {
        return text.into();
    }
    // Between double quotes, nothing but these characters has a meaning.
    let special = match windows {
        true => &['$', '`', '"', '\u{201c}', '\u{201d}', '\u{201e}'][..],
        false => &['$', '`', '"', '\\', '!'],
    };
    if !text.contains(special) {
        return format!("\"{text}\"");
    }
    let mut out = String::from("'");
    for c in text.chars() {
        match c {
            '\'' if !windows => out.push_str("'\\''"),
            // PowerShell takes all of them for the same mark, and two for one in the text.
            '\'' | '\u{2018}'..='\u{201b}' if windows => out.extend([c, c]),
            _ => out.push(c),
        }
    }
    out + "'"
}
pub(crate) fn bad(s: impl Into<String>) -> Error {
    Error::new(4, "damaged-data", s.into())
}
impl From<std::io::Error> for Error {
    /// The text of the operating system comes in its own language, so it is not used.
    fn from(e: std::io::Error) -> Self {
        use std::io::ErrorKind::*;
        let name = match e.kind() {
            NotFound => "file-not-found",
            PermissionDenied => "permission-denied",
            StorageFull | QuotaExceeded | FileTooLarge => "no-space",
            BrokenPipe => "output-closed",
            _ => "input-output",
        };
        let message = match (e.kind(), e.raw_os_error()) {
            (NotFound, Some(_)) => "no such file or folder".into(),
            (kind, Some(code)) => format!("{kind} (os error {code})"),
            (_, None) => e.to_string(),
        };
        Self::new(5, name, message)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(f)
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod words {
    use super::quoted;
    #[test]
    fn suggested_commands_name_files_and_do_nothing_else() {
        for (text, sh, power) in [
            ("a/b-1.csv", "a/b-1.csv", "a/b-1.csv"),
            ("two words", "\"two words\"", "\"two words\""),
            ("", "\"\"", "\"\""),
            ("~x", "\"~x\"", "\"~x\""),
            ("it's;b", "\"it's;b\"", "\"it's;b\""),
            (r"C:\a b", r"'C:\a b'", "\"C:\\a b\""),
            ("$(rm x)", "'$(rm x)'", "'$(rm x)'"),
            ("'$(rm x)", r"''\''$(rm x)'", "'''$(rm x)'"),
            ("“;x’", "\"“;x’\"", "'“;x’’'"),
        ] {
            assert_eq!(quoted(text, false), sh);
            assert_eq!(quoted(text, true), power);
        }
    }
}
