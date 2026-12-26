//! Where `HEAD` was: the reflog, a file beside the history that earlier versions pass over.
use crate::{Error, Repo, Result, bad, format::*, model::Settings};
use std::{
    collections::BTreeSet,
    fs,
    io::{Read, Seek, SeekFrom, Write},
};

/// The file, in the folder of the repository.
const FILE: &str = "logs/HEAD";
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
    /// Whether this repository keeps a reflog: one with working files that does not
    /// follow Git, whose own reflog says the same.
    fn reflogs(&self) -> bool {
        !self.bare() && self.lock().is_none()
    }
    /// `HEAD` is durably somewhere else than `was`: write that down. The record is not
    /// part of the history, so a failure to write it fails nothing.
    pub(crate) fn moved(&self, was: (Option<Id>, Option<String>)) {
        let doing = self.doing.lock().ok().and_then(|mut doing| doing.take());
        let (tip, head) = (self.state.tip, &self.state.head);
        if !self.reflogs() || (was.0 == tip && was.1 == *head) {
            return;
        }
        let name = |head: &Option<String>, tip: Option<Id>| match (head, tip) {
            (Some(branch), _) => branch.clone(),
            (None, Some(tip)) => hex(&tip),
            (None, None) => "no commit".into(),
        };
        let what = doing.unwrap_or_else(|| match was.1 != *head || head.is_none() {
            true => format!(
                "checkout: moving from {} to {}",
                name(&was.1, was.0),
                name(head, tip)
            ),
            false => "moved".into(),
        });
        let time = crate::repo::now().unwrap_or_default();
        let write = || -> Result<()> {
            let path = self.db.join(FILE);
            fs::create_dir_all(path.parent().unwrap())?;
            let mut file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)?;
            let len = file.metadata()?.len();
            let near = len.min(LINE);
            let mut tail = vec![0; near as usize];
            file.seek(SeekFrom::Start(len - near))?;
            file.read_exact(&mut tail)?;
            // A piece without its end was torn off by a crash: the new entry replaces it.
            let whole = tail.iter().rposition(|b| *b == b'\n').map(|n| n + 1);
            let end = len - near + whole.unwrap_or(0) as u64;
            let last = whole.and_then(|n| {
                let lines = &tail[..n - 1];
                let start = lines.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
                Entry::read(std::str::from_utf8(&lines[start..]).ok()?)
            });
            let mut text = String::new();
            // A dvn from before the reflog, or a crash, moved `HEAD` since the last entry.
            if let Some(last) = last
                && last.new != was.0
            {
                let gap = Entry {
                    old: last.new,
                    new: was.0,
                    time,
                    what: "(not recorded)".into(),
                };
                text += &gap.line()
            }
            let entry = Entry {
                old: was.0,
                new: tip,
                time,
                what: subject(&what),
            };
            text += &entry.line();
            file.set_len(end)?;
            file.seek(SeekFrom::Start(end))?;
            file.write_all(text.as_bytes())?;
            Ok(file.sync_data()?)
        };
        let _ = write();
    }
    /// Every entry, the oldest first. A torn last line is no entry. With `strict`, any
    /// other line that is not as it is written is an error, and else it is passed over.
    pub(crate) fn reflog_entries(&self, strict: bool) -> Result<Vec<Entry>> {
        let raw = match fs::read(self.db.join(FILE)) {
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
    /// The commits that are kept beside those that names lead to: what is stashed, and
    /// what the reflog names and is still here.
    /// Where the commits start that the state names: by a branch, a tag or `HEAD`, as
    /// stashed, or as part of a sequence that is under way.
    fn named_starts(&self) -> Vec<Id> {
        let mut starts = self.starts();
        starts.extend(&self.state.stash);
        if let Some(sequence) = &self.state.sequence {
            starts.push(sequence.from);
            starts.extend(&sequence.todo);
            starts.extend(sequence.rebase.as_ref().map(|(_, onto)| *onto))
        }
        starts
    }
    /// How many commits only the reflog keeps.
    pub(crate) fn only_logged(&self) -> Result<u64> {
        let all = self.kept(true)?.len();
        Ok(all.saturating_sub(self.before(&self.named_starts())?.len()) as u64)
    }
    pub(crate) fn kept_starts(&self, strict: bool) -> Result<Vec<Id>> {
        let mut starts = self.named_starts();
        let mut known: BTreeSet<Id> = starts.iter().copied().collect();
        for entry in self.reflog_entries(strict)? {
            for id in [entry.old, entry.new].into_iter().flatten() {
                if known.insert(id) && self.commit_obj(id).is_ok() {
                    starts.push(id)
                }
            }
        }
        Ok(starts)
    }
    /// Every commit that is kept, each once: those that names lead to first.
    pub(crate) fn kept(&self, strict: bool) -> Result<Vec<Id>> {
        self.before(&self.kept_starts(strict)?)
    }
    /// The reflog, the newest entry first.
    pub fn reflog(&self) -> Result<Vec<Reflogged>> {
        let entries = self.reflog_entries(true)?.into_iter().rev();
        Ok(entries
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
    /// The commit that `HEAD` was at `n` moves ago: `HEAD@{n}`.
    pub(crate) fn reflogged(&self, n: u64) -> Result<Id> {
        let wrong = |why: String| {
            Error::invalid(why)
                .named("unknown-revision")
                .next("list where HEAD was", "dvn reflog")
        };
        let entries = self.reflog_entries(false)?;
        let at = usize::try_from(n).ok().filter(|n| *n < entries.len());
        let Some(at) = at else {
            return Err(wrong(match entries.len() {
                0 => "the reflog is empty".to_string(),
                1 => format!("HEAD@{{{n}}} does not exist: the reflog has 1 entry"),
                len => format!("HEAD@{{{n}}} does not exist: the reflog has {len} entries"),
            }));
        };
        let id = entries[entries.len() - 1 - at].new;
        let id = id.ok_or_else(|| wrong(format!("HEAD@{{{n}}} is a branch without a commit")))?;
        match self.commit_obj(id) {
            Ok(_) => Ok(id),
            Err(_) => Err(wrong(format!(
                "the commit of HEAD@{{{n}}}, {}, is not in the repository any more",
                &hex(&id)[..12]
            ))),
        }
    }
    /// Let entries of the reflog go. Returns how many went. The commits that only they
    /// kept are then unused, and `gc` removes them.
    pub fn reflog_expire(&mut self, which: Expire) -> Result<u64> {
        self.mutation()?;
        let path = self.db.join(FILE);
        if which == Expire::Now {
            // Also a file that cannot be read.
            let lines = fs::read(&path).map_or(0, |raw| raw.split(|b| *b == b'\n').count() - 1);
            return match fs::remove_file(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
                done => done.map(|()| lines as u64).map_err(Into::into),
            };
        }
        let entries = self.reflog_entries(true)?;
        let now = crate::repo::now()?;
        let line: BTreeSet<Id> = match (which, self.state.tip) {
            (Expire::Usual, Some(tip)) => self.before(&[tip])?.into_iter().collect(),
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
        let gone = (entries.len() - kept.len()) as u64;
        if gone != 0 {
            let text: String = kept.iter().map(|entry| entry.line()).collect();
            publish(&path, text.as_bytes())?
        }
        Ok(gone)
    }
}
