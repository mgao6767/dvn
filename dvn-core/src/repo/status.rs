//! A working file can equal HEAD and still differ from the index.
//! With a Git lock there is just one comparison. The lock supplies
//! its own file sizes, including for data absent from local storage.
use crate::{
    FileState, Repo, Result, Status, bad,
    format::{Id, hex},
    lock::{Known, Lock},
    model::Tree,
    scan,
};
use std::collections::BTreeSet;

struct Changes<'a> {
    repo: &'a Repo,
    known: &'a Known<'a>,
    base: &'a Tree,
    lock: Option<&'a Lock>,
}

struct Change {
    file: FileState,
    unstaged: Option<FileState>,
}

impl Change {
    fn new(file: FileState, unstaged: Option<FileState>) -> Self {
        Self { file, unstaged }
    }

    fn content(id: Id, base: Option<&Id>, indexed: Option<Id>) -> Self {
        let file = match base {
            None => FileState::Added,
            Some(old) if *old == id => FileState::Unchanged,
            Some(_) => FileState::Modified,
        };
        Self::new(file, (Some(id) != indexed).then_some(FileState::Modified))
    }
}

impl Changes<'_> {
    fn indexed(&self, path: &str) -> Option<Id> {
        match self.lock {
            Some(_) => self.base.get(path).copied(),
            None => self.repo.state.indexed(self.base, path),
        }
    }

    fn staged(&self, path: &str) -> Option<FileState> {
        match (self.base.get(path), self.indexed(path)) {
            (Some(_), None) => Some(FileState::Removed),
            (None, Some(_)) => Some(FileState::Added),
            (Some(old), Some(id)) if *old != id => Some(FileState::Modified),
            _ => None,
        }
    }

    /// None means the metadata cannot settle both comparisons.
    fn inspect(&self, path: &str, exact: bool) -> Result<Option<Change>> {
        use FileState::{Added, Missing, Modified, Removed};
        if !self.repo.state.tracked.contains_key(path) {
            return Ok(Some(Change::new(Removed, None)));
        }
        let Some(stamp) = scan::stamp(&self.repo.root, path)? else {
            return Ok(Some(Change::new(Missing, Some(Missing))));
        };
        let Some(indexed) = self.indexed(path) else {
            return Ok(Some(Change::new(Added, Some(Added))));
        };
        let base = self.base.get(path);
        let now = stamp.hint();
        if !exact && let Some(id) = self.known.id(path, now) {
            return Ok(Some(Change::content(id, base, Some(indexed))));
        }
        // When the index and HEAD differ, a size mismatch must rule
        // out both before we can skip the read.
        let differs = |id: Id| -> Result<bool> {
            let size = match self.lock {
                Some(lock) => lock.files[path].bytes,
                None => self.repo.file_size(id)?,
            };
            Ok(now.is_some_and(|now| now.0 != size))
        };
        if differs(indexed)? {
            match base {
                None => return Ok(Some(Change::new(Added, Some(Modified)))),
                Some(old) if *old == indexed || differs(*old)? => {
                    return Ok(Some(Change::new(Modified, Some(Modified))));
                }
                _ => {}
            }
        }
        Ok(None)
    }

    fn files(&self, exact: bool) -> Result<Vec<(&String, Change)>> {
        let paths: BTreeSet<_> = self
            .base
            .keys()
            .chain(self.repo.state.tracked.keys())
            .collect();
        let paths: Vec<_> = paths.into_iter().collect();
        // File times are cheap to ask for. More threads just compete.
        let first = crate::parallel::map(self.repo.limits.threads.min(4), &paths, |p| {
            self.inspect(p, exact)
        });
        let first = first.into_iter().collect::<Result<Vec<_>>>()?;
        let scans: Vec<_> = paths
            .iter()
            .zip(&first)
            .filter(|(_, change)| change.is_none())
            .map(|(p, _)| (p.as_str(), self.indexed(p)))
            .collect();
        let mut read = self.repo.working_ids(&scans).into_iter().zip(&scans);
        paths
            .into_iter()
            .zip(first)
            .map(|(path, change)| {
                let change = match change {
                    Some(change) => change,
                    None => {
                        let (found, (_, indexed)) =
                            read.next().ok_or_else(|| bad("lost a file"))?;
                        match found? {
                            None => Change::new(FileState::Missing, Some(FileState::Missing)),
                            Some((id, _)) => Change::content(id, self.base.get(path), *indexed),
                        }
                    }
                };
                Ok((path, change))
            })
            .collect()
    }
}

impl Repo {
    /// The state of every file that is tracked or was committed last. If there is a lock,
    /// it counts instead of the last commit. With `exact`, read files even when their
    /// size and modification time match the last check.
    pub fn status(&self, exact: bool) -> Result<Status> {
        self.worktree()?;
        self.check_incoming_lock()?;
        let lock = self.locked()?;
        let known = self.known()?;
        let locked = lock.map(Lock::tree).transpose()?;
        let changes = Changes {
            repo: self,
            known: &known,
            base: locked.as_ref().unwrap_or(&known.head),
            lock,
        };
        let rows = changes.files(exact)?;
        let mut status = Status {
            files: Vec::with_capacity(rows.len()),
            staged: Vec::new(),
            unstaged: Vec::new(),
            untracked: Vec::new(),
            head: None,
            merging: None,
            sequence: None,
            unmerged: Vec::new(),
            upstream: None,
        };
        if lock.is_none() {
            status.head = Some(self.head());
            if self.state.sequence.is_none() {
                status.merging = self.state.merge.as_ref().map(|merge| hex(&merge.theirs));
            }
            status.sequence = self.sequencing();
            status.unmerged = self.unmerged();
            status.untracked = self.untracked()?;
            status.upstream = self.upstream()?;
        }
        // Show an unmerged file once, even if it is also new on disk.
        let open: BTreeSet<_> = status.unmerged.iter().map(|(p, _)| p).collect();
        status.untracked.retain(|p| !open.contains(p));
        for (p, change) in rows {
            status.files.push((p.clone(), change.file));
            if lock.is_some() || open.contains(p) {
                continue;
            }
            if let Some(state) = changes.staged(p) {
                status.staged.push((p.clone(), state));
            }
            if let Some(state) = change.unstaged {
                status.unstaged.push((p.clone(), state));
            }
        }
        Ok(status)
    }
}
