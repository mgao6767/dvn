use super::{Lock, parse::wrong};
use crate::{Limits, Profile, Repo, Result, Tone, format::*, paths, scan};
use std::{collections::BTreeSet, path::Path};

/// How a working file relates to the lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LockState {
    /// It has the content that the lock names.
    Same,
    /// It has other content, which a commit holds. `dvn checkout --lock` brings the right
    /// one, and nothing is lost.
    Other,
    /// It has content that no commit holds.
    Changed,
    /// It has other content, and without a repository no more is known.
    Different,
    /// There is no such file.
    Missing,
}

impl LockState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Same => "same",
            Self::Other => "other",
            Self::Changed => "changed",
            Self::Different => "different",
            Self::Missing => "missing",
        }
    }
    #[doc(hidden)]
    pub fn tone(self) -> Tone {
        match self {
            Self::Same => Tone::Good,
            Self::Other | Self::Changed | Self::Different => Tone::Care,
            Self::Missing => Tone::Bad,
        }
    }
}

/// A file of the lock, or one that is tracked and not in the lock.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct LockedFile {
    pub path: String,
    pub state: LockState,
    /// Whether a commit in this repository holds the content that the lock names. If it
    /// does not name the file: whether one holds what the file is now.
    pub held: bool,
    /// For a file with other content than the lock names: whether it holds the same table,
    /// with the same columns and values. None if the lock has no ID of its table, or if
    /// the file is the same or missing.
    pub same_table: Option<bool>,
}

/// Whether a working file that is not what the lock names holds the same table.
fn same_table(folder: &Path, path: &str, lock: &Lock, limits: Limits) -> Result<Option<bool>> {
    let Some(wanted) = lock.files.get(path).and_then(|file| file.table.as_ref()) else {
        return Ok(None);
    };
    let found = crate::peek::table_of_file(&folder.join(path), limits)?;
    Ok(Some(found.as_ref() == Some(wanted)))
}

/// Compare the files in a folder with a lock. No repository is needed.
pub fn check_lock(folder: &Path, lock: &Lock, limits: Limits) -> Result<Vec<LockedFile>> {
    let limits = limits.check()?;
    limits.apply(false);
    let shares = limits.reading();
    let files: Vec<_> = lock.tree()?.into_iter().collect();
    let state = |p: &str, id: Id, threads| -> Result<LockState> {
        let found = scan::file_id(folder, p, Profile::Gear, threads, None)?;
        Ok(match found {
            None => LockState::Missing,
            Some((now, _)) if now == id => LockState::Same,
            _ => LockState::Different,
        })
    };
    // Small files one to a thread. A large one takes all of them afterwards.
    let first = crate::parallel::map(shares.workers, &files, |(p, id)| {
        let Some(meta) = paths::inspect(folder, p)? else {
            return Ok(Some(LockState::Missing));
        };
        // Another size is another content.
        if meta.len() != lock.files[p].bytes {
            return Ok(Some(LockState::Different));
        }
        let small = meta.len() < scan::SMALL;
        small.then(|| state(p, *id, (1, 0))).transpose()
    });
    let mut all = Vec::with_capacity(files.len());
    for ((path, id), found) in files.iter().zip(first) {
        let state = match found? {
            Some(state) => state,
            None => state(path, *id, shares.both())?,
        };
        let same_table = match state {
            LockState::Different => same_table(folder, path, lock, limits)?,
            _ => None,
        };
        all.push(LockedFile {
            path: path.clone(),
            state,
            held: false,
            same_table,
        })
    }
    Ok(all)
}

impl Repo {
    /// How every file of the lock and every tracked file relates to the lock. A file with
    /// the size and the time that it had when it was last read is not read again, except
    /// with `exact`.
    pub fn lock_status(&self, exact: bool) -> Result<Vec<LockedFile>> {
        self.worktree()?;
        let wanted = self.needed()?.tree()?;
        let known = self.known()?;
        let paths: BTreeSet<&String> = wanted.keys().chain(self.state.tracked.keys()).collect();
        let paths: Vec<&String> = paths.into_iter().collect();
        // None is a file that is not there, and Some(None) one that has to be read.
        let first = crate::parallel::map(self.limits.threads.min(4), &paths, |p| {
            let stamp = scan::stamp(&self.root, p)?;
            Ok(stamp.map(|stamp| {
                known
                    .id(p, stamp.hint())
                    .filter(|_| !exact)
                    .map(|id| (id, stamp.len))
            }))
        });
        let first = first.into_iter().collect::<Result<Vec<_>>>()?;
        let unread: Vec<_> = paths
            .iter()
            .zip(&first)
            .filter(|(_, found)| matches!(found, Some(None)))
            .map(|(p, _)| (p.as_str(), wanted.get(*p).copied()))
            .collect();
        let mut read = self.working_ids(&unread).into_iter();
        let mut found = Vec::with_capacity(paths.len());
        let lock = self.needed()?;
        for (&path, one) in paths.iter().zip(first) {
            let now = match one {
                Some(None) => read
                    .next()
                    .transpose()?
                    .flatten()
                    .map(|(id, stamp)| (id, stamp.len)),
                known => known.flatten(),
            };
            if let Some((id, len)) = now
                && wanted.get(path) == Some(&id)
                && lock.files[path].bytes != len
            {
                return Err(wrong(format!("gives the wrong size for {path}")));
            }
            found.push(now.map(|(id, _)| id));
        }
        let all = wanted.values().chain(found.iter().flatten());
        let held = self.held(all.copied().collect())?;
        let files = paths.into_iter().zip(found).map(|(path, now)| {
            let named = wanted.get(path).copied();
            let state = match now {
                None => LockState::Missing,
                now if now == named => LockState::Same,
                Some(now) if held.contains(&now) => LockState::Other,
                _ => LockState::Changed,
            };
            let same_table = match state {
                LockState::Other | LockState::Changed => {
                    same_table(&self.root, path, lock, self.limits)?
                }
                _ => None,
            };
            Ok(LockedFile {
                path: path.clone(),
                state,
                held: named.or(now).is_some_and(|id| held.contains(&id)),
                same_table,
            })
        });
        files.collect()
    }
}
