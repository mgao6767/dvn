//! Work out the complete checkout before creating a transaction. A conflict
//! on the last path must leave even the first working file and the index alone.
use super::{Change, Goal, Selection};
use crate::{
    Error, Lock, Repo, Result, bad,
    format::Id,
    lock::Version,
    model::{Hint, State, Tree, changed_paths, copy_paths},
    paths,
    repo::Found,
    scan,
    seen::Seen,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

pub(super) struct Prepared {
    pub state: State,
    pub changes: Vec<Change>,
    /// Only a checkout with a lock records what is known about the working files.
    pub seen: Option<Seen>,
}

struct Checkout<'a> {
    repo: &'a Repo,
    before: &'a State,
    head: &'a Tree,
    base: &'a Tree,
    target: &'a Version,
    goal: Goal<'a>,
    locked: bool,
    force: bool,
}

impl Repo {
    pub(super) fn preflight(
        &self,
        target: &Version,
        selected: Selection<'_>,
        force: bool,
        goal: Goal<'_>,
    ) -> Result<Prepared> {
        let before = match goal {
            Goal::Stash(staged) => staged,
            _ => &self.state,
        };
        if matches!(selected, Selection::Paths([])) {
            return Ok(Prepared {
                state: before.clone(),
                changes: Vec::new(),
                seen: None,
            });
        }
        let locked = self.locked()?.is_some();
        let known = self.known()?;
        let head = &known.head;
        let base = if locked { &self.base_tree()? } else { head };
        let checkout = Checkout {
            repo: self,
            before,
            head,
            base,
            target,
            goal,
            locked,
            force,
        };
        let mut state = before.clone();
        let mut changes = Vec::new();
        let mut space = Space::new(self)?;
        let names = checkout.paths(selected)?;
        // A file that still has its old size and time may hold the only copy
        // of an edit. Check its bytes before saying that it matches the lock.
        let files: Vec<_> = names
            .iter()
            .map(|p| (p.as_str(), base.get(p).copied()))
            .collect();
        let found = self.working_ids(&files);
        // Without a lock the files have the content of the last commit, or it is an error.
        let held = match locked && !matches!(goal, Goal::Remove) {
            true => {
                let at_stake = names.iter().zip(&found).filter_map(|(p, found)| {
                    let (id, _) = found.as_ref().ok()?.as_ref()?;
                    (target.tree.get(p) != Some(id)).then_some(*id)
                });
                self.held(at_stake.collect())?
            }
            false => BTreeSet::new(),
        };
        let mut seen = locked.then_some(known.seen);
        if matches!(goal, Goal::Lock)
            && let Some(seen) = &mut seen
        {
            seen.followed = Some(if matches!(selected, Selection::All) {
                target.tree.clone()
            } else {
                let mut follows = seen.followed.take().unwrap_or_else(|| head.clone());
                copy_paths(&mut follows, &names, &target.tree);
                follows
            });
        }
        for (p, found) in names.into_iter().zip(found) {
            let file = checkout.check(&p, found, &held)?;
            checkout.record(&mut state, &p, &file);
            if let Some(seen) = &mut seen {
                seen.note(&p, file.hint, file.new.filter(|_| file.actual == file.new));
            }
            if file.actual != file.new && (file.tracked || file.new.is_some()) {
                let local_stage = space.reserve(self, &p, file.new)?;
                changes.push(Change {
                    path: p,
                    old: file.actual,
                    new: file.new,
                    local_stage,
                });
            }
        }
        paths::names(state.tracked.keys())?;
        space.check()?;
        if locked {
            self.lock_stands()?;
        }
        Ok(Prepared {
            state,
            changes,
            seen,
        })
    }
    /// The error for a file whose content would be lost.
    fn pending(&self, p: &str, missing: bool, goal: Goal<'_>) -> Error {
        let rev = match goal {
            Goal::Revision(rev) | Goal::Worktree(rev) => Some(rev),
            Goal::Lock => Some("--lock"),
            Goal::Revert(..) | Goal::Switch(..) | Goal::Merge(..) | Goal::Abort => None,
            Goal::Pick(..) | Goal::Stash(..) | Goal::Remove | Goal::With(..) => None,
        };
        let word = crate::word(p);
        let force = |rev| format!("dvn checkout --force {rev} -- {word}");
        let e = |what: String| Error::conflict(what).named("pending-changes").about(p);
        if missing {
            let e = e(format!("{p} is tracked, and it is missing"));
            let e = match rev {
                Some(rev) => e.next("put it back", force(rev)),
                None if self.lock().is_some() => {
                    e.next("put it back", format!("dvn checkout --lock -- {word}"))
                }
                None => e.next("put it back", force("HEAD")),
            };
            return e.next("leave it out", format!("dvn rm --cached -- {word}"));
        }
        let e = e(format!("{p} has changes that are not committed")).next(
            "keep them",
            match goal {
                // The other files are those of another lock.
                Goal::Lock => format!("dvn commit -m \"...\" -- {word}"),
                _ if self.lock().is_some() => "dvn commit -m \"...\"".into(),
                // Without a lock, a commit takes what is staged, and -a every file.
                _ => "dvn commit -a -m \"...\"".into(),
            },
        );
        match (rev, goal) {
            (Some(rev), _) => e.next("destroy them", force(rev)),
            (None, Goal::Switch(..) | Goal::Merge(..) | Goal::Pick(..)) => {
                e.next("destroy them", format!("dvn restore -- {word}"))
            }
            (None, _) => e,
        }
    }
}

struct Entry {
    tracked: bool,
    actual: Option<Id>,
    hint: Option<Hint>,
    new: Option<Id>,
}

impl Checkout<'_> {
    fn paths(&self, selected: Selection<'_>) -> Result<Vec<String>> {
        let base = self.base;
        let target = self.target;
        // A staged deletion may be known only to the base. Check the
        // caller's order before sorting paths or reading working files.
        if let (Goal::Revision(rev), Selection::Paths(paths)) = (self.goal, selected) {
            for p in paths {
                if !target.tree.contains_key(p)
                    && !self.before.tracked.contains_key(p)
                    && !base.contains_key(p)
                {
                    return Err(self.repo.no_file(rev, p));
                }
            }
        }
        // A switch leaves alone what both commits have alike, with its changes.
        let switching = matches!(self.goal, Goal::Switch(..));
        let names: Vec<_> = if switching && !self.force && matches!(selected, Selection::All) {
            changed_paths(base, &target.tree).cloned().collect()
        } else {
            let names: BTreeSet<_> = match selected {
                Selection::All => base
                    .keys()
                    .chain(target.tree.keys())
                    .chain(self.before.tracked.keys())
                    .collect(),
                Selection::Paths(paths) => paths.iter().collect(),
            };
            names.into_iter().cloned().collect()
        };
        paths::names(names.iter())?;
        Ok(names)
    }

    /// Report errors in path order even when workers read ahead.
    fn check(&self, p: &str, found: Found, held: &BTreeSet<Id>) -> Result<Entry> {
        let goal = self.goal;
        let locked = self.locked;
        let to_lock = matches!(goal, Goal::Lock);
        let tracked = self.before.tracked.contains_key(p);
        let base = self.base.get(p).copied();
        let new = self.target.tree.get(p).copied();
        if !tracked && base.is_none() && new.is_none() {
            let e = Error::invalid(match to_lock {
                true => format!("{} has no file {p}", Lock::NAME),
                false => format!("neither this version nor the last has a file {p}"),
            });
            return Err(e
                .named("unknown-path")
                .next("list the files", "dvn status --json")
                .about(p));
        }
        let actual = found?;
        let hint = actual.as_ref().and_then(|(_, stamp)| stamp.hint());
        let actual = actual.map(|(id, _)| id);
        // What is put aside is what the index got. A file that changed since then
        // would be lost.
        if matches!(goal, Goal::Stash(..)) && tracked && actual != self.before.indexed(self.head, p)
        {
            return Err(scan::changed(p));
        }
        // Matching bytes on disk suffice for the working file alone. They
        // do not supply the stored version that the index or a branch needs.
        let only_worktree = matches!(goal, Goal::Worktree(_));
        if self.target.lacks(new) && (actual != new || !locked && !only_worktree) {
            return Err(self.repo.lacking(new, p, &self.target.from));
        }
        let taken = to_lock && actual == new;
        if !tracked && new.is_some() && actual.is_some() && !taken {
            return Err(
                Error::conflict(format!("{p} is not tracked, and it would be replaced"))
                    .named("destination-exists")
                    .next("track it", format!("dvn add -- {}", crate::word(p)))
                    .about(p),
            );
        }
        let lost = tracked
            && actual != new
            && actual.is_some_and(|actual| locked && !held.contains(&actual));
        // A file that only the lock names came with it, and nobody took it out here.
        let taken_out =
            !tracked && base.is_some() && (!locked || self.head.get(p) == base.as_ref());
        // What is staged and in no commit would be gone with the index entry.
        let staged = !locked && !only_worktree && self.before.staged.contains_key(p);
        let pending = match goal {
            Goal::Lock => lost,
            _ => {
                let added = tracked && base.is_none();
                lost || taken_out || added || staged || tracked && actual != base
            }
        };
        if !self.force {
            if matches!(goal, Goal::Remove) {
                self.repo
                    .check_removal(p, self.head.get(p).copied(), actual, false)?;
            } else if pending {
                return Err(self.repo.pending(p, tracked && actual.is_none(), goal));
            }
        }
        Ok(Entry {
            tracked,
            actual,
            hint,
            new,
        })
    }

    /// A worktree-only restore leaves the index intact. Otherwise the target
    /// is staged only if HEAD will stay behind.
    fn record(&self, state: &mut State, p: &str, file: &Entry) {
        let new = file.new;
        let only_worktree = matches!(self.goal, Goal::Worktree(_));
        if only_worktree {
            // The index is not touched. The file differs from it now, or may.
            if file.tracked && file.actual != new {
                state.tracked.insert(p.to_owned(), None);
            }
        } else if new.is_some() {
            // With a lock, a hint that stays true is kept. Without one, the next commit
            // finds all of them again.
            let hint = self.before.tracked.get(p).copied().flatten();
            let keep = self.locked && self.head.get(p) == new.as_ref();
            state.tracked.insert(p.to_owned(), hint.filter(|_| keep));
        } else {
            state.tracked.remove(p);
        }
        if !self.locked && !only_worktree {
            // The index has the file as the target does. Where `HEAD` stays, that is
            // staged, and where it moves to the target, nothing is.
            let moves = matches!(
                self.goal,
                Goal::Switch(..)
                    | Goal::Revert(..)
                    | Goal::Merge(_, Some(_))
                    | Goal::Pick(_, Some(_), _)
                    | Goal::Abort
                    | Goal::Stash(..)
            );
            match new.filter(|new| !moves && self.head.get(p) != Some(new)) {
                Some(new) => state.staged.insert(p.to_owned(), new),
                None => state.staged.remove(p),
            };
            // A file that is taken whole from a commit is settled by that.
            if let Some(merge) = &mut state.merge {
                merge.conflicts.remove(p);
            }
        }
    }
}

/// Required space per volume. Staging across devices would break atomic renames.
struct Space {
    db_device: u64,
    volumes: BTreeMap<u64, (PathBuf, u64)>,
}
impl Space {
    fn new(repo: &Repo) -> Result<Self> {
        Ok(Self {
            db_device: crate::space::device(&repo.db)?,
            volumes: BTreeMap::new(),
        })
    }
    fn reserve(&mut self, repo: &Repo, p: &str, new: Option<Id>) -> Result<bool> {
        paths::outside_git(p)?;
        let work = repo.root.join(p);
        let mut parent = work.parent().unwrap();
        while !parent.try_exists()? {
            parent = parent
                .parent()
                .ok_or_else(|| Error::conflict("missing repository root"))?
        }
        let device = crate::space::device(parent)?;
        let local_stage = device != self.db_device;
        if let Some(id) = new {
            let volume = self
                .volumes
                .entry(device)
                .or_insert_with(|| (parent.to_owned(), 0));
            volume.1 = volume
                .1
                .checked_add(repo.file_size(id)?)
                .ok_or_else(|| bad("restore byte count overflow"))?;
        }
        Ok(local_stage)
    }
    fn check(&self) -> Result<()> {
        for (dir, needed) in self.volumes.values() {
            crate::space::check(dir, *needed)?;
        }
        Ok(())
    }
}
