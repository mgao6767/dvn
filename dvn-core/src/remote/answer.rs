use super::{Copied, ORIGIN};
use crate::{
    FileState, Head, Merged,
    json::{self, Object},
    paint::{Paint, Tone},
    rows::group,
};
use std::fmt::Write;

fn plural(n: u64, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{} {one}s", group(n)),
    }
}

/// How a name was moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum NameChange {
    /// It was not there before.
    New,
    /// The new commit comes after the old one.
    Forward,
    /// The new commit does not come after the old one.
    Forced,
    /// It was where it is.
    Same,
    /// It is gone.
    Deleted,
}

impl NameChange {
    pub fn name(self) -> &'static str {
        match self {
            NameChange::New => "new",
            NameChange::Forward => "forward",
            NameChange::Forced => "forced",
            NameChange::Same => "same",
            NameChange::Deleted => "deleted",
        }
    }
}

/// A branch of a remote as it is known here, and how a fetch moved it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct RemoteBranch {
    /// `REMOTE/BRANCH`.
    pub name: String,
    pub old: Option<String>,
    pub new: Option<String>,
    pub how: NameChange,
}

impl Copied {
    /// What was copied, without the names of the packs that it went into.
    pub(crate) fn counts(&self) -> Self {
        Self {
            packs: Vec::new(),
            ..self.clone()
        }
    }
    pub(crate) fn counted([commits, chunks, bytes, forgotten, kept_out]: [u64; 5]) -> Self {
        Self {
            commits,
            chunks,
            bytes,
            forgotten,
            kept_out,
            packs: Vec::new(),
        }
    }
    fn told(&self) -> String {
        format!(
            "{}, {}, {} bytes",
            plural(self.commits, "commit"),
            plural(self.chunks, "chunk"),
            group(self.bytes)
        )
    }
    fn notes(&self, out: &mut String, there: &str, paint: Paint) {
        if self.kept_out != 0 {
            let line = format!(
                "stays forgotten: {} whose content dvn forget took out {there}",
                plural(self.kept_out, "file")
            );
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        if self.forgotten != 0 {
            let line = format!(
                "came without content: {} that dvn forget took out where it comes from",
                plural(self.forgotten, "file")
            );
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
    }
    fn fields(&self, end: &mut Object) {
        end.number("commits", self.commits)
            .number("chunks", self.chunks)
            .number("bytes", self.bytes)
            .number("forgotten", self.forgotten)
            .number("kept_out", self.kept_out);
    }
}

/// What a fetch brought.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Fetched {
    /// The data ID when fetching the files of dvn.lock.
    pub data: Option<String>,
    pub remote: String,
    pub address: String,
    /// The branches of the remote that are new here, moved or gone.
    pub branches: Vec<RemoteBranch>,
    /// The tags that came with them.
    pub tags: Vec<String>,
    pub copied: Copied,
}

impl Fetched {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let remote = paint.strong(&self.remote);
        if self.branches.is_empty() && self.tags.is_empty() {
            return format!("{} nothing new at {remote}\n", paint.strong("up to date:"));
        }
        let mut out = format!(
            "{} {remote}: {}\n",
            paint.head(Tone::Good, "fetched"),
            self.copied.told()
        );
        for moved in &self.branches {
            let name = paint.strong(&moved.name);
            let id = |id: &Option<String>| id.as_deref().map(|id| paint.id(id)).unwrap_or_default();
            let _ = match moved.how {
                NameChange::New => writeln!(
                    out,
                    "  {}      {name}  {}",
                    paint.tone(Tone::Good, "new"),
                    id(&moved.new)
                ),
                NameChange::Deleted => writeln!(
                    out,
                    "  {}  {name}  it is gone there",
                    paint.tone(Tone::Bad, "removed")
                ),
                how => writeln!(
                    out,
                    "  {}  {name}  {} -> {}",
                    paint.tone(
                        match how {
                            NameChange::Forced => Tone::Care,
                            _ => Tone::Good,
                        },
                        match how {
                            NameChange::Forced => "forced ",
                            _ => "forward",
                        }
                    ),
                    id(&moved.old),
                    id(&moved.new)
                ),
            };
        }
        for tag in &self.tags {
            let _ = writeln!(out, "  {}      {tag}", paint.tone(Tone::Good, "tag"));
        }
        self.copied.notes(&mut out, "here", paint);
        if self.data.is_some() {
            let _ = writeln!(
                out,
                "  {}",
                paint.soft("put the files in place: dvn checkout --lock")
            );
        }
        out
    }
    fn lines(&self, out: &mut String) {
        for moved in &self.branches {
            let mut line = Object::new("branch");
            line.text("name", &moved.name)
                .maybe("old", moved.old.as_deref())
                .maybe("new", moved.new.as_deref())
                .text("change", moved.how.name());
            let _ = writeln!(out, "{}", line.line());
        }
        for tag in &self.tags {
            let _ = writeln!(out, "{}", Object::new("tag").text("name", tag).line());
        }
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        self.lines(&mut out);
        let mut end = json::end();
        end.text("remote", &self.remote)
            .text("address", &self.address)
            .number("branches", self.branches.len() as u64)
            .number("tags", self.tags.len() as u64);
        if let Some(data) = &self.data {
            end.text("data", data);
        }
        self.copied.fields(&mut end);
        let _ = writeln!(out, "{}", end.line());
        out
    }
}

/// What `push` is to do beside sending a branch.
#[derive(Clone, Copy, Debug, Default)]
#[non_exhaustive]
pub struct PushOptions {
    /// Let the branch follow the one that it is pushed to.
    pub upstream: bool,
    /// NameChange the branch there even if that drops commits, and replace tags.
    pub force: bool,
    /// Send every tag as well.
    pub tags: bool,
    /// Remove the branch there.
    pub delete: bool,
}

impl PushOptions {
    pub fn new(upstream: bool, force: bool, tags: bool, delete: bool) -> Self {
        Self {
            upstream,
            force,
            tags,
            delete,
        }
    }
}

/// What a push did.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pushed {
    /// The data ID of the lock when following Git.
    pub data: Option<String>,
    pub remote: String,
    pub address: String,
    pub branch: String,
    /// The commit of the branch there before and now.
    pub old: Option<String>,
    pub new: Option<String>,
    pub how: NameChange,
    /// The tags that were sent.
    pub tags: Vec<String>,
    pub copied: Copied,
    /// Whether the branch follows the one there since now.
    pub follows: bool,
}

impl Pushed {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let (remote, branch) = (paint.strong(&self.remote), paint.strong(&self.branch));
        let id = |id: &Option<String>| id.as_deref().map(|id| paint.id(id)).unwrap_or_default();
        let (old, new) = (id(&self.old), id(&self.new));
        let sent = self.copied.told();
        let mut out = match self.how {
            NameChange::Same => format!(
                "{} {remote} has {branch} at {new} already\n",
                paint.strong("up to date:")
            ),
            NameChange::New => format!(
                "{} {branch} to {remote}, where it is new, at {new}: {sent}\n",
                paint.head(Tone::Good, "pushed")
            ),
            NameChange::Forward => format!(
                "{} {branch} to {remote}, {old} -> {new}: {sent}\n",
                paint.head(Tone::Good, "pushed")
            ),
            NameChange::Forced => format!(
                "{} {branch} to {remote} by force, {old} -> {new}: {sent}\n  {}\n",
                paint.head(Tone::Care, "pushed"),
                paint.soft("The commits that only led to the old one are without a name there, and its gc removes them")
            ),
            NameChange::Deleted => format!(
                "{} {branch} at {remote}. It was at {old}\n",
                paint.head(Tone::Good, "deleted")
            ),
        };
        for tag in &self.tags {
            let _ = writeln!(out, "  {}  {tag}", paint.tone(Tone::Good, "tag"));
        }
        if self.follows {
            let line = format!(
                "{} follows {}/{} from now on",
                self.branch, self.remote, self.branch
            );
            let _ = writeln!(out, "  {}", paint.soft(&line));
        }
        self.copied.notes(&mut out, "there", paint);
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        for tag in &self.tags {
            let _ = writeln!(out, "{}", Object::new("tag").text("name", tag).line());
        }
        let mut end = json::end();
        end.text("remote", &self.remote)
            .text("address", &self.address)
            .text("branch", &self.branch)
            .maybe("old", self.old.as_deref())
            .maybe("new", self.new.as_deref())
            .text("change", self.how.name())
            .number("tags", self.tags.len() as u64)
            .flag("follows", self.follows);
        if let Some(data) = &self.data {
            end.text("data", data);
        }
        self.copied.fields(&mut end);
        let _ = writeln!(out, "{}", end.line());
        out
    }
}

/// A fetch and the merge that followed it.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pulled {
    pub fetched: Fetched,
    /// The branch of the remote that was merged, as `REMOTE/BRANCH`.
    pub from: String,
    pub merged: Merged,
}

impl Pulled {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        format!(
            "{}{}",
            self.fetched.painted(paint),
            self.merged.painted(paint)
        )
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        self.fetched.lines(&mut out);
        out.push_str(&self.merged.json_with(|end| {
            end.text("remote", &self.fetched.remote)
                .text("upstream", &self.from);
            self.fetched.copied.fields(end)
        }));
        out
    }
}

/// A new repository that was made from another one.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Cloned {
    /// The folder of the clone.
    pub path: String,
    pub bare: bool,
    pub fetched: Fetched,
    pub head: Head,
    /// The working files that were put in place.
    pub files: Vec<(String, FileState)>,
}

impl Cloned {
    pub fn text(&self) -> String {
        self.painted(Paint(false))
    }
    #[doc(hidden)]
    pub fn painted(&self, paint: Paint) -> String {
        let kind = match self.bare {
            true => " as a bare repository",
            false => "",
        };
        let mut out = format!(
            "{} {} into {}{kind}: {}\n",
            paint.head(Tone::Good, "cloned"),
            self.fetched.address,
            self.path,
            self.fetched.copied.told()
        );
        let line = match (&self.head.branch, &self.head.commit, self.bare) {
            (Some(branch), Some(id), false) => format!(
                "on {branch} at {}, which follows {ORIGIN}/{branch}: {} in place",
                &id[..id.len().min(12)],
                crate::report::files(self.files.len() as u64)
            ),
            (Some(branch), Some(id), true) => {
                format!("{branch} is at {}", &id[..id.len().min(12)])
            }
            (Some(branch), None, _) if self.fetched.branches.is_empty() => {
                format!("it has no commit yet. The first one here goes to {branch}")
            }
            (Some(branch), None, _) => {
                format!("it has no branch {branch}, so no files are in place: dvn branch -a")
            }
            (None, Some(id), _) => format!("HEAD detached at {}", &id[..12]),
            (None, None, _) => String::new(),
        };
        let _ = writeln!(out, "  {}", paint.soft(&line));
        self.fetched.copied.notes(&mut out, "here", paint);
        out
    }
    pub fn json(&self) -> String {
        let mut out = String::new();
        self.fetched.lines(&mut out);
        let mut end = json::end();
        end.text("path", &self.path)
            .flag("bare", self.bare)
            .text("remote", &self.fetched.remote)
            .text("address", &self.fetched.address)
            .maybe("branch", self.head.branch.as_deref())
            .maybe("head", self.head.commit.as_deref())
            .number("files", self.files.len() as u64);
        self.fetched.copied.fields(&mut end);
        let _ = writeln!(out, "{}", end.line());
        out
    }
}
