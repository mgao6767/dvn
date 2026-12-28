//! Where `HEAD` was: the reflog, a file beside the history that earlier versions pass over.
use crate::{
    Error, Repo, Result, bad,
    format::*,
    model::{Commit, HEADS, Settings},
};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fs,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

/// The file, in the folder of the repository.
const FILE: &str = "logs/HEAD";
/// The folder of the reflogs of the branches.
const BRANCHES: &str = "logs/heads";
const DAY: i64 = 86_400_000_000_000;
/// After so many days an entry goes when `gc` runs, as in Git.
const DAYS: i64 = 90;
/// And after so many if the commit of `HEAD` does not come from its commit.
const DAYS_ASIDE: i64 = 30;
/// No line is longer: two IDs, a time, and one line of 200 characters.
const LINE: u64 = 4096;

/// One move of `HEAD`: from which commit to which, when, and by what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub old: Option<Id>,
    pub new: Option<Id>,
    pub time: i64,
    pub what: String,
}
impl Entry {
    pub(crate) fn line(&self) -> String {
        let id = |id: Option<Id>| hex(&id.unwrap_or([0; 32]));
        format!(
            "{} {} {}\t{}\n",
            id(self.old),
            id(self.new),
            self.time,
            self.what
        )
    }
    /// A line without its end, if it is as `line` writes it.
    pub(crate) fn read(line: &str) -> Option<Self> {
        let (ids, what) = line.split_once('\t')?;
        let mut words = ids.split(' ');
        let mut id = || -> Option<Option<Id>> {
            let id = parse(words.next()?).ok()?;
            Some((id != [0; 32]).then_some(id))
        };
        let (old, new) = (id()?, id()?);
        let digits = words.next()?;
        let time: i64 = digits.parse().ok()?;
        if words.next().is_some() || time.to_string() != digits || !Settings::line(what) {
            return None;
        }
        Some(Self {
            old,
            new,
            time,
            what: what.to_string(),
        })
    }
}
/// The first line of a text as an entry can carry it.
pub(crate) fn subject(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let line: String = line.chars().filter(|c| !c.is_control()).collect();
    line.trim().chars().take(150).collect()
}
/// An entry of the reflog as it is shown: `HEAD@{n}` is `commit`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reflogged {
    pub n: u64,
    /// The commit that `HEAD` came to. None if it came to a branch without a commit.
    pub commit: Option<String>,
    pub from: Option<String>,
    pub time: String,
    pub what: String,
    /// Whether the commit is not in the repository any more.
    pub gone: bool,
}
/// Which entries of the reflog are to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expire {
    /// Those that `gc` lets go: older than 90 days, or than 30 if the commit of `HEAD`
    /// does not come from theirs.
    Usual,
    /// Those that are older than so many days.
    Days(u64),
    /// All.
    Now,
}
impl Repo {
    /// Say what moves `HEAD` next, for the reflog. The first to say it stands.
    pub(crate) fn doing(&self, what: impl FnOnce() -> String) {
        if let Ok(mut doing) = self.doing.lock()
            && doing.is_none()
        {
            *doing = Some(what())
        }
    }
    /// Git's reflog has no record of data commits between Git commits.
    fn reflogs(&self) -> bool {
        !self.bare()
    }
    /// The file of the reflog of `HEAD`, or of a branch. None for a branch whose name
    /// makes too long a name of a file: it has no reflog.
    fn log_path(&self, branch: Option<&str>) -> Option<PathBuf> {
        let Some(branch) = branch else {
            return Some(self.db.join(FILE));
        };
        let name = file_name(branch);
        (name.len() <= 200).then(|| self.db.join(BRANCHES).join(name))
    }
    /// Add an entry to a reflog. A piece without its end, which a crash tore off, is
    /// replaced, and a move that nothing wrote down gets an entry that says so.
    fn note_move(&self, path: &Path, old: Option<Id>, new: Option<Id>, time: i64, what: &str) {
        let write = || -> Result<()> {
            fs::create_dir_all(path.parent().unwrap())?;
            let mut file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            let len = file.metadata()?.len();
            let near = len.min(LINE);
            let mut tail = vec![0; near as usize];
            file.seek(SeekFrom::Start(len - near))?;
            file.read_exact(&mut tail)?;
            let whole = tail.iter().rposition(|b| *b == b'\n').map(|n| n + 1);
            let end = len - near + whole.unwrap_or(0) as u64;
            let last = whole.and_then(|n| {
                let lines = &tail[..n - 1];
                let start = lines.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
                Entry::read(std::str::from_utf8(&lines[start..]).ok()?)
            });
            let mut text = String::new();
            // A dvn from before the reflog, or a crash, moved it since the last entry.
            if let Some(last) = last
                && last.new != old
            {
                let gap = Entry {
                    old: last.new,
                    new: old,
                    time,
                    what: "(not recorded)".into(),
                };
                text += &gap.line()
            }
            let entry = Entry {
                old,
                new,
                time,
                what: subject(what),
            };
            text += &entry.line();
            file.set_len(end)?;
            file.seek(SeekFrom::Start(end))?;
            file.write_all(text.as_bytes())?;
            Ok(file.sync_data()?)
        };
        // The record is not part of the history, so a failure to write it fails nothing.
        let _ = write();
    }
    /// `HEAD` or branches are durably somewhere else than they were: write that down.
    pub(crate) fn moved(
        &self,
        was: (Option<Id>, Option<String>),
        names: &BTreeMap<String, Id>,
        rename: Option<(&str, &str)>,
    ) {
        let doing = self.doing.lock().ok().and_then(|mut doing| doing.take());
        if !self.reflogs() {
            return;
        }
        let (tip, head) = (self.state.tip, &self.state.head);
        let time = crate::repo::now().unwrap_or_default();
        // A rename keeps the branch's earlier positions. Treating it as a
        // deletion and a creation would also mistake it for a checkout.
        if let Some((old, new)) = rename {
            let what = format!("Branch: renamed {HEADS}{old} to {HEADS}{new}");
            if was.1 != *head {
                self.note_move(&self.db.join(FILE), was.0, tip, time, &what);
            }
            if let Some(id) = self.state.branch(new)
                && let Some(to) = self.log_path(Some(new))
            {
                // A failed move must leave the old log for gc to honour.
                if let Some(from) = self.log_path(Some(old))
                    && !to.try_exists().unwrap_or(true)
                {
                    let _ = fs::rename(from, &to);
                }
                self.note_move(&to, Some(id), Some(id), time, &what);
            }
            return;
        }
        if was.0 != tip || was.1 != *head {
            let name = |head: &Option<String>, tip: Option<Id>| match (head, tip) {
                (Some(branch), _) => branch.clone(),
                (None, Some(tip)) => hex(&tip),
                (None, None) => "no commit".into(),
            };
            let what = match &doing {
                Some(doing) => doing.clone(),
                None if was.1 != *head || head.is_none() => format!(
                    "checkout: moving from {} to {}",
                    name(&was.1, was.0),
                    name(head, tip)
                ),
                None => "moved".into(),
            };
            self.note_move(&self.db.join(FILE), was.0, tip, time, &what)
        }
        // Each branch of this repository has a reflog of its own.
        let heads = |all: &BTreeMap<String, Id>| -> BTreeMap<String, Id> {
            let own = all
                .iter()
                .filter_map(|(name, id)| Some((name.strip_prefix(HEADS)?, *id)));
            own.map(|(name, id)| (name.to_string(), id)).collect()
        };
        let (before, now) = (heads(names), heads(&self.state.refs));
        for (branch, id) in &now {
            let old = before.get(branch).copied();
            if old == Some(*id) {
                continue;
            }
            let what = match (&doing, old) {
                (Some(doing), _) => doing.clone(),
                (None, None) => "branch: Created".into(),
                (None, Some(_)) => "moved".into(),
            };
            if let Some(path) = self.log_path(Some(branch)) {
                self.note_move(&path, old, Some(*id), time, &what)
            }
        }
        // As in Git, the reflog of a branch goes with the branch.
        for branch in before.keys().filter(|branch| !now.contains_key(*branch)) {
            if let Some(path) = self.log_path(Some(branch)) {
                let _ = fs::remove_file(path);
            }
        }
    }
    /// Every entry of a file, the oldest first. A torn last line is no entry. With
    /// `strict`, any other line that is not as it is written is an error, and else it is
    /// passed over.
    fn entries_in(&self, path: &Path, strict: bool) -> Result<Vec<Entry>> {
        let raw = match fs::read(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            raw => raw?,
        };
        let whole = raw.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
        let mut entries = Vec::new();
        for line in raw[..whole].split_inclusive(|b| *b == b'\n') {
            let line = &line[..line.len() - 1];
            match std::str::from_utf8(line).ok().and_then(Entry::read) {
                Some(entry) => entries.push(entry),
                None if strict => {
                    return Err(bad("the reflog is not as dvn writes it").next(
                        "go on without what it says",
                        "dvn reflog expire --expire=now --all",
                    ));
                }
                None => {}
            }
        }
        Ok(entries)
    }
    /// Every entry of the reflog of `HEAD`, the oldest first.
    pub(crate) fn reflog_entries(&self, strict: bool) -> Result<Vec<Entry>> {
        self.entries_in(&self.db.join(FILE), strict)
    }
    /// The files of the reflogs of the branches.
    fn branch_logs(&self) -> Result<Vec<PathBuf>> {
        let mut all = Vec::new();
        match fs::read_dir(self.db.join(BRANCHES)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
            Ok(entries) => {
                for entry in entries {
                    all.push(entry?.path())
                }
            }
        }
        all.sort();
        Ok(all)
    }
    /// Where the commits start that the state names: by a branch, a tag or `HEAD`, as
    /// stashed, or as part of a sequence that is under way.
    fn named_starts(&self, strict: bool) -> Result<Vec<Id>> {
        let mut starts = if strict {
            // A damaged tag can be the only name keeping a history alive.
            let mut tips = self.branch_tips();
            tips.extend(self.tags_by_commit()?.into_keys());
            tips
        } else {
            self.starts()
        };
        starts.extend(&self.state.stash);
        if let Some(sequence) = &self.state.sequence {
            starts.push(sequence.from);
            starts.extend(&sequence.todo);
            starts.extend(sequence.rebase.as_ref().map(|(_, onto)| *onto))
        }
        Ok(starts)
    }
    /// Older versions could collect a commit and leave its reflog entry.
    /// Only an absent record can be ignored during verification. Read and
    /// check every remaining record, including one with no other name.
    fn logged_starts(&self, seen: &HashSet<Id>, strict: bool) -> Result<Vec<Id>> {
        let mut starts = Vec::new();
        let mut known = HashSet::new();
        let mut files = vec![self.db.join(FILE)];
        files.extend(self.branch_logs()?);
        let dir = self.db.join("commits");
        for file in files {
            for entry in self.entries_in(&file, strict)? {
                for id in [entry.old, entry.new].into_iter().flatten() {
                    if seen.contains(&id) || !known.insert(id) {
                        continue;
                    }
                    if strict {
                        match fs::symlink_metadata(dir.join(hex(&id))) {
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                            other => {
                                other?;
                            }
                        }
                    } else if self.commit_obj(id).is_err() {
                        continue;
                    }
                    starts.push(id);
                }
            }
        }
        Ok(starts)
    }
    /// Walk all named history first. A second walk from the reflogs
    /// shares the marks and counts only what the reflogs alone keep.
    pub(crate) fn walk_kept(
        &self,
        strict: bool,
        mut read: impl FnMut(Id) -> Result<Commit>,
        mut visit: impl FnMut(Id, &Commit),
    ) -> Result<u64> {
        let mut seen = HashSet::new();
        self.walk_history(
            &self.named_starts(strict)?,
            &mut seen,
            &mut read,
            &mut visit,
        )?;
        let named = seen.len();
        self.walk_history(&self.logged_starts(&seen, strict)?, &mut seen, read, visit)?;
        Ok((seen.len() - named) as u64)
    }
    /// Roots for damage reporting, which continues past an unreadable commit.
    pub(crate) fn kept_starts(&self) -> Result<Vec<Id>> {
        let mut starts = self.named_starts(true)?;
        starts.extend(self.logged_starts(&starts.iter().copied().collect(), true)?);
        Ok(starts)
    }
    pub(crate) fn kept(&self, strict: bool) -> Result<Vec<Id>> {
        let mut ids = Vec::new();
        self.walk_kept(strict, |id| self.commit_obj(id), |id, _| ids.push(id))?;
        Ok(ids)
    }
    /// What `HEAD` named before the last time it went elsewhere: a branch, or the ID of a
    /// commit. It is what `-` stands for.
    pub fn previous(&self) -> Result<Option<String>> {
        self.previous_checkout(0)
    }
    pub(crate) fn previous_checkout(&self, n: usize) -> Result<Option<String>> {
        let entries = self.reflog_entries(false)?;
        Ok(entries
            .iter()
            .rev()
            .filter_map(|entry| {
                let rest = entry.what.strip_prefix("checkout: moving from ")?;
                Some(rest.split_once(" to ")?.0.to_string())
            })
            .nth(n))
    }
    /// The file of the reflog that a name means: `HEAD`, or a branch of this repository.
    fn log_named(&self, name: &str) -> Result<PathBuf> {
        if name == "HEAD" {
            return Ok(self.db.join(FILE));
        }
        let known = self.state.refs.contains_key(&format!("{HEADS}{name}"));
        known
            .then(|| self.log_path(Some(name)))
            .flatten()
            .ok_or_else(|| {
                Error::invalid(format!(
                    "{name} has no reflog: HEAD has one, and each branch of this repository"
                ))
                .named("unknown-revision")
                .next("list the branches", "dvn branch")
            })
    }
    /// The reflog of `HEAD`, the newest entry first.
    pub fn reflog(&self) -> Result<Vec<Reflogged>> {
        self.reflog_of("HEAD")
    }
    /// The reflog of `HEAD` or of a branch, the newest entry first.
    pub fn reflog_of(&self, name: &str) -> Result<Vec<Reflogged>> {
        let entries = self.entries_in(&self.log_named(name)?, true)?;
        Ok(entries
            .into_iter()
            .rev()
            .enumerate()
            .map(|(n, entry)| Reflogged {
                n: n as u64,
                commit: entry.new.map(|id| hex(&id)),
                from: entry.old.map(|id| hex(&id)),
                time: crate::repo::utc(entry.time),
                what: entry.what,
                gone: entry.new.is_some_and(|id| self.commit_obj(id).is_err()),
            })
            .collect())
    }
    /// The commit that `HEAD`, or a branch, was at `n` moves ago: `NAME@{n}`.
    pub(crate) fn reflogged(&self, name: &str, n: u64) -> Result<Id> {
        let wrong = |why: String| {
            Error::invalid(why)
                .named("unknown-revision")
                .next("list where it was", format!("dvn reflog {name}"))
        };
        let entries = self.entries_in(&self.log_named(name)?, false)?;
        let at = usize::try_from(n).ok().filter(|n| *n < entries.len());
        let Some(at) = at else {
            return Err(wrong(match entries.len() {
                0 => format!("the reflog of {name} is empty"),
                1 => format!("{name}@{{{n}}} does not exist: the reflog has 1 entry"),
                len => format!("{name}@{{{n}}} does not exist: the reflog has {len} entries"),
            }));
        };
        let id = entries[entries.len() - 1 - at].new;
        let id = id.ok_or_else(|| wrong(format!("{name}@{{{n}}} is a branch without a commit")))?;
        match self.commit_obj(id) {
            Ok(_) => Ok(id),
            Err(_) => Err(wrong(format!(
                "the commit of {name}@{{{n}}}, {}, is not in the repository any more",
                &hex(&id)[..12]
            ))),
        }
    }
    /// Let entries of the reflogs go. Returns how many went. The commits that only they
    /// kept are then unused, and `gc` removes them.
    pub fn reflog_expire(&mut self, which: Expire) -> Result<u64> {
        self.mutation()?;
        let mut files = vec![(self.db.join(FILE), self.state.tip)];
        for path in self.branch_logs()? {
            // The branch whose reflog it is, for what leads to its commit.
            let own = self.state.refs.iter().find(|(name, _)| {
                let branch = name.strip_prefix(HEADS);
                branch
                    .and_then(|branch| self.log_path(Some(branch)))
                    .as_ref()
                    == Some(&path)
            });
            files.push((path, own.map(|(_, id)| *id)))
        }
        let now = crate::repo::now()?;
        let mut gone = 0;
        for (path, tip) in files {
            if which == Expire::Now {
                // Also a file that cannot be read.
                let lines = fs::read(&path).map_or(0, |raw| raw.split(|b| *b == b'\n').count() - 1);
                match fs::remove_file(&path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    done => {
                        done?;
                        gone += lines as u64
                    }
                }
                continue;
            }
            let entries = self.entries_in(&path, true)?;
            let line: BTreeSet<Id> = match (which, tip) {
                // Reachability only matters between the two age limits.
                (Expire::Usual, Some(tip))
                    if entries.iter().any(|entry| {
                        let age = now.saturating_sub(entry.time);
                        age > DAY * DAYS_ASIDE && age <= DAY * DAYS && entry.new.is_some()
                    }) =>
                {
                    self.before(&[tip])?.into_iter().collect()
                }
                _ => BTreeSet::new(),
            };
            let stays = |entry: &Entry| {
                let age = now.saturating_sub(entry.time);
                match which {
                    Expire::Days(days) => {
                        age <= i64::try_from(days).unwrap_or(i64::MAX).saturating_mul(DAY)
                    }
                    _ => {
                        let aside = entry.new.is_some_and(|id| !line.contains(&id));
                        age <= DAY * if aside { DAYS_ASIDE } else { DAYS }
                    }
                }
            };
            let kept: Vec<&Entry> = entries.iter().filter(|entry| stays(entry)).collect();
            if kept.len() != entries.len() {
                gone += (entries.len() - kept.len()) as u64;
                let text: String = kept.iter().map(|entry| entry.line()).collect();
                publish(&path, text.as_bytes())?
            }
        }
        Ok(gone)
    }
}
/// The name of the file for the reflog of a branch: `=`, then the name with every byte
/// but `a-z 0-9 . _ -` as `%` and two hexadecimal digits. So no two branches share a file
/// where capitals do not count, and no name is one that a system keeps for itself.
pub(crate) fn file_name(branch: &str) -> String {
    let mut name = String::from("=");
    for byte in branch.bytes() {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-' => name.push(byte as char),
            _ => name += &format!("%{byte:02X}"),
        }
    }
    name
}
