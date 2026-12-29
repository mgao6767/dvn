//! Decide which working files to read, then publish the verified result.
//! An add prepares an index for its caller. A commit publishes the state
//! itself, before bringing a Git lock up to date.
use super::{
    CommitProgress, Repo, count,
    snapshot::{Check, Snapshot},
};
use crate::{
    Committed, Error, Limits, Result,
    format::*,
    lock::{self, Lock, Version},
    model::{State, Tree, copy_paths},
    paths, scan,
    seen::Seen,
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    ops::ControlFlow,
};

/// An explicit request lives only for this attempt, including on cancellation.
struct Request<'a> {
    message: &'a str,
    amend: Option<Id>,
}

/// The caller can unwind from a progress callback and reuse the repository.
struct TemporaryLimits<'a> {
    repo: &'a mut Repo,
    usual: Limits,
}
impl Drop for TemporaryLimits<'_> {
    fn drop(&mut self) {
        self.repo.limits = self.usual;
        self.usual.apply(self.repo.dense);
    }
}

/// Files to read, and the tree that already holds the unselected files.
struct Selection {
    names: Vec<(String, u64)>,
    tree: Tree,
    /// The lock can name versions that are not held here.
    elsewhere: Tree,
}

/// With a lock, the last commit, the lock and the working files may each
/// have followed a different version.
struct Linked {
    head: Tree,
    followed: Tree,
}

impl Linked {
    /// Only versions held here can serve as bases for a new scan.
    fn held(&self, base: &Version) -> Tree {
        let mut held = base.tree.clone();
        held.retain(|_, id| !base.lacks(Some(*id)));
        for (p, id) in &self.head {
            held.entry(p.clone()).or_insert(*id);
        }
        held
    }
}

impl Snapshot<'_> {
    fn record(&self, state: &mut State) {
        state.packs.extend_from_slice(&self.packs);
        for (p, stamp) in &self.stamps {
            state.tracked.insert((*p).clone(), stamp.hint());
        }
    }
    fn reindex(&self, state: &mut State, was: &Tree, head: &Tree, index: &Tree) {
        state.set_index(was, head, index);
        // set_index drops stale hints. Every file just read has a fresh one.
        self.record(state);
    }
}

impl Repo {
    pub fn commit(&mut self, message: &str) -> Result<Committed> {
        self.commit_with_limits(message, self.limits.threads, self.limits.memory_mib)
    }
    pub fn commit_with_limits(
        &mut self,
        message: &str,
        threads: usize,
        memory_mib: usize,
    ) -> Result<Committed> {
        self.commit_with_progress(message, threads, memory_mib, |_| {
            std::ops::ControlFlow::Continue(())
        })
    }
    /// Return Break from the callback to cancel before publication. Any sealed,
    /// unpublished records remain eligible for garbage collection.
    pub fn commit_with_progress(
        &mut self,
        message: &str,
        threads: usize,
        memory_mib: usize,
        mut progress: impl FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Committed> {
        let request = Request {
            message,
            amend: self.amend.take(),
        };
        let usual = self.limits;
        self.set_limits(Limits {
            threads,
            memory_mib,
            ..usual
        })?;
        let active = TemporaryLimits { repo: self, usual };
        active.repo.commit_selected(request, &[], &mut progress)
    }
    /// Commit only these files, or all tracked files if none is named. The others stay as
    /// they were in the last commit and are not read. If there is a lock, the files are
    /// compared with it instead, the others stay as it names them, and it is written after
    /// the commit.
    pub fn commit_files(
        &mut self,
        message: &str,
        files: &[String],
        mut progress: impl FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Committed> {
        let request = Request {
            message,
            amend: self.amend.take(),
        };
        self.commit_selected(request, files, &mut progress)
    }
    fn commit_selected(
        &mut self,
        request: Request<'_>,
        files: &[String],
        progress: &mut dyn FnMut(CommitProgress<'_>) -> ControlFlow<()>,
    ) -> Result<Committed> {
        self.commit_now(request, files, progress)
            .map_err(|e| match e.path.clone() {
                Some(p) if e.name == "file-not-found" => {
                    let word = crate::word(&p);
                    let known = self.base_tree().is_ok_and(|t| t.contains_key(&p));
                    let from = match self.lock() {
                        Some(_) => "--lock",
                        None => "--force HEAD",
                    };
                    let e = e.next("leave it out", format!("dvn rm --cached -- {word}"));
                    match known {
                        true => e.next("put it back", format!("dvn checkout {from} -- {word}")),
                        false => e,
                    }
                }
                _ => e,
            })
    }
    fn commit_now(
        &mut self,
        request: Request<'_>,
        files: &[String],
        progress: &mut dyn FnMut(CommitProgress<'_>) -> ControlFlow<()>,
    ) -> Result<Committed> {
        self.worktree()?;
        self.mutation()?;
        let locked = self.locked()?.is_some();
        if !locked {
            self.check_commit(files)?;
        }
        let base = self.base()?;
        let linked = if locked {
            let head = self.tree(self.state.tip)?;
            self.check_lock_before()?;
            let followed = Seen::load(&self.db)
                .followed
                .unwrap_or_else(|| head.clone());
            Some(Linked { head, followed })
        } else {
            None
        };
        let mut state = self.state.clone();
        let Selection {
            names,
            tree,
            elsewhere,
        } = self.select_files(&mut state, files, &base, linked.as_ref())?;
        let old = match &linked {
            None => Cow::Borrowed(&base.tree),
            Some(link) => Cow::Owned(link.held(&base)),
        };
        let saved = self.snapshot(&names, &old, tree, Check::Reused, progress)?;
        drop(old);
        let mut named = Cow::Borrowed(&saved.tree);
        let follow = if let Some(link) = linked {
            if files.is_empty() {
                self.behind(&base, &link.followed, &|p| saved.tree.get(p).copied())?;
            }
            self.lock_stands()?;
            saved.record(&mut state);
            let follows = if files.is_empty() {
                saved.tree.clone()
            } else {
                let mut follows = link.followed.clone();
                copy_paths(&mut follows, files, &saved.tree);
                follows
            };
            if !elsewhere.is_empty() {
                named.to_mut().extend(elsewhere);
            }
            Some((link, follows))
        } else {
            let was = self.state.index(&base.tree);
            if files.is_empty() {
                saved.reindex(&mut state, &was, &saved.tree, &saved.tree);
            } else {
                let mut index = was.clone();
                copy_paths(&mut index, files, &saved.tree);
                saved.reindex(&mut state, &was, &saved.tree, &index);
            }
            None
        };
        self.publish_commit(request, state, &saved, &base.tree, &named, follow)
    }

    /// Prepare a candidate index without ever replacing the live one.
    pub(crate) fn stage_files(
        &self,
        state: &mut State,
        (base, was): (&Version, &Tree),
        files: &[String],
        gone: &[String],
        stash: bool,
        progress: &mut dyn FnMut(CommitProgress<'_>) -> ControlFlow<()>,
    ) -> Result<u64> {
        if files.is_empty() && gone.is_empty() {
            return Ok(0);
        }
        let head = &base.tree;
        let mut index = was.clone();
        let remove = |index: &mut Tree| {
            for p in gone {
                index.remove(p);
            }
        };
        if files.is_empty() {
            remove(&mut index);
            state.set_index(was, head, &index);
            return Ok(0);
        }
        let Selection { names, tree, .. } = self.select_files(state, files, base, None)?;
        let check = if stash {
            Check::WithStash
        } else {
            Check::Reused
        };
        let saved = self.snapshot(&names, head, tree, check, progress)?;
        copy_paths(&mut index, files, &saved.tree);
        remove(&mut index);
        saved.reindex(state, was, head, &index);
        Ok(saved.payload)
    }

    fn check_commit(&self, files: &[String]) -> Result<()> {
        // No markers are in an unmerged file, so it is settled by name and not in passing.
        self.settled()?;
        if self.state.merge.is_some() && !files.is_empty() {
            let (what, command, name) = self.under_way().unwrap_or_default();
            return Err(Error::conflict(format!(
                "a {what} is under way, and its commit takes every file"
            ))
            .named(name)
            .next(
                match what {
                    "merge" => "end the merge",
                    _ => "end it",
                },
                format!("{command} --continue"),
            )
            .next("or go back to before it", format!("{command} --abort")));
        }
        Ok(())
    }

    fn select_files(
        &self,
        state: &mut State,
        files: &[String],
        base: &Version,
        linked: Option<&Linked>,
    ) -> Result<Selection> {
        let previous = &base.tree;
        let chosen: BTreeSet<&String> = files.iter().collect();
        let mut names: BTreeSet<String> = state
            .tracked
            .keys()
            .filter(|p| files.is_empty() || chosen.contains(*p))
            .cloned()
            .collect();
        if let Some(link) = linked {
            let whole = files.is_empty();
            // A file that came with the lock and was put here since. Nobody left it out, so it is
            // not one that was removed.
            for (p, id) in previous {
                let came = !names.contains(p) && link.followed.get(p) != Some(id);
                if came && (whole || chosen.contains(p)) && paths::inspect(&self.root, p)?.is_some()
                {
                    names.insert(p.clone());
                }
            }
            if whole {
                // What is certain without reading anything.
                self.behind(base, &link.followed, &|p| {
                    let named = base.tree.get(p).copied();
                    names.contains(p).then(|| named.unwrap_or_default())
                })?
            }
        }
        // Keep the lengths for scheduling small files. The scan still checks
        // each path and reads its bytes, even if the length has not changed.
        let mut selected = Vec::with_capacity(names.len());
        let mut gone = Vec::new();
        let mut pending = names.into_iter();
        while pending.len() != 0 {
            let batch: Vec<_> = pending.by_ref().take(crate::pages::AHEAD).collect();
            let sizes = crate::parallel::map(self.limits.threads.min(4), &batch, |p| {
                if linked.is_some() {
                    // A missing linked file must still go through the scan.
                    return Ok(Some(
                        std::fs::symlink_metadata(self.root.join(p)).map_or(u64::MAX, |m| m.len()),
                    ));
                }
                paths::inspect(&self.root, p).map(|m| m.map(|m| m.len()))
            });
            for (p, size) in batch.into_iter().zip(sizes) {
                match size? {
                    Some(len) => selected.push((p, len)),
                    None => gone.push(p),
                }
            }
        }
        if !files.is_empty() {
            let known = |p| previous.contains_key(p) || state.tracked.contains_key(p);
            if let Some(p) = chosen.iter().find(|p| !known(**p)) {
                let e = Error::invalid(format!("{p} is not tracked"))
                    .named("unknown-path")
                    .about(p.to_string());
                return Err(match paths::inspect(&self.root, p)? {
                    Some(_) => e.next("track it", format!("dvn add -- {}", crate::word(p))),
                    None => e.next("list the files", "dvn status --json"),
                });
            }
        }
        for p in gone {
            state.tracked.remove(&p);
        }
        let mut tree = Tree::new();
        let mut elsewhere = Tree::new();
        if !files.is_empty() {
            tree = previous.clone();
            tree.retain(|p, _| !chosen.contains(p));
            paths::names(tree.keys().chain(selected.iter().map(|(p, _)| p)))?;
            if let Some(link) = linked {
                for (p, id) in previous {
                    if tree.contains_key(p) && base.lacks(Some(*id)) {
                        elsewhere.insert(p.clone(), *id);
                        match link.head.get(p) {
                            Some(held) => tree.insert(p.clone(), *held),
                            None => tree.remove(p),
                        };
                    }
                }
            }
        }
        Ok(Selection {
            names: selected,
            tree,
            elsewhere,
        })
    }

    fn unchanged_commit(&self, tree_id: Id, lock: Option<(&Tree, &Tree)>) -> Result<Option<Id>> {
        let locked = lock.is_some();
        let merging = self.state.merge.as_ref().filter(|_| !locked);
        let parent = self.commit_parent()?;
        if locked
            && self.git.writing
            && (self.git.missing
                || (self.needed()?.commit.is_some()
                    && parent.is_none()
                    && !self.state.settings.remotes.is_empty()))
        {
            return Err(Error::invalid("a parent of the data commit is not here")
                .named("not-held")
                .next("bring the history", "dvn fetch"));
        }
        let same = match parent {
            Some(tip) if merging.is_none() && self.commit_obj(tip)?.tree == tree_id => Some(tip),
            // The state may have been published just before the lock write failed.
            _ if lock.is_some_and(|(previous, named)| named != previous)
                && (!self.git.writing
                    || self.git.branch.is_some() && self.git.branch == self.state.head) =>
            {
                self.state.tip.filter(|id| {
                    self.commit_obj(*id)
                        .is_ok_and(|c| c.tree == tree_id && c.parent == parent)
                })
            }
            _ => None,
        };
        Ok(same)
    }

    fn publish_commit(
        &mut self,
        request: Request<'_>,
        mut state: State,
        saved: &Snapshot<'_>,
        previous: &Tree,
        named: &Tree,
        follow: Option<(Linked, Tree)>,
    ) -> Result<Committed> {
        let locked = follow.is_some();
        let same = match request.amend {
            Some(_) => None,
            None => self.unchanged_commit(saved.id, locked.then_some((previous, named)))?,
        };
        let (tip, action) = if let Some(id) = same {
            (id, None)
        } else {
            if locked {
                self.store_merges()?;
                self.on_git_branch(&mut state);
            }
            let (tip, action) = self.new_commit(saved.id, request.message, request.amend)?;
            state.set_tip(Some(tip));
            if locked {
                self.check_corrections(&state)?;
            }
            (tip, Some(action))
        };
        let seen = follow.map(|(link, follows)| {
            let after = if same.is_some() {
                &link.head
            } else {
                &saved.tree
            };
            let seen = self.settle(
                &mut state,
                (&link.head, after),
                &saved.tree,
                &saved.stamps,
                link.followed,
            );
            (seen, follows)
        });
        let new = same.is_none();
        if new {
            let key = self.stage_stored(&mut state)?;
            self.switch_logged(key, state, action)?;
        } else if state.tracked != self.state.tracked || state.staged != self.state.staged {
            // A checkout leaves no status hints. This scan just verified fresh ones.
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?;
        }
        // HEAD is durable. A retry can finish the lock without a second commit.
        let lock_written = match seen {
            Some((seen, follows)) => {
                if new {
                    self.git.merged = None;
                }
                self.follow(named, new.then_some(tip), seen, follows)?
            }
            None => false,
        };
        let (added, modified, removed) = if new {
            count(previous, named)
        } else {
            (0, 0, 0)
        };
        Ok(Committed {
            id: hex(&tip),
            head: (!locked).then(|| self.head()),
            new,
            added,
            modified,
            removed,
            tracked_bytes: saved.total,
            stored_bytes: if new { saved.payload } else { 0 },
            reused_bytes: if new { saved.reused } else { saved.total },
            repeated_bytes: if new { saved.pending } else { 0 },
            lock_written,
            base_bytes: saved.base_bytes,
            amended: None,
        })
    }
    fn check_lock_before(&self) -> Result<()> {
        match self.state.tracked.keys().find(|p| lock::is_lock(p)) {
            Some(p) => Err(lock::itself(p).next(
                "leave it out",
                format!("dvn rm --cached -- {}", crate::word(p)),
            )),
            None => Ok(()),
        }
    }
    /// Refuse a commit of all files that would take back what Git did to the lock. That is
    /// where the lock names something else than when the files last followed it, and `now`
    /// is not what it names. It may be the work of a colleague or of another branch.
    fn behind(
        &self,
        base: &Version,
        followed: &Tree,
        now: &dyn Fn(&String) -> Option<Id>,
    ) -> Result<()> {
        let paths: BTreeSet<&String> = base.tree.keys().chain(followed.keys()).collect();
        let paths = paths.into_iter().filter(|p| {
            let named = base.tree.get(*p);
            named != followed.get(*p) && now(p).as_ref() != named
        });
        let paths: Vec<&String> = paths.collect();
        let Some(p) = paths.first().copied() else {
            return Ok(());
        };
        let named = base.tree.get(p).copied();
        let (name, why) = match named {
            _ if base.lacks(named) => (
                "not-held",
                "names a version of {} that is not held here, and the commit would take that back. Copy that version to its place, or name the files to commit",
            ),
            Some(_) => (
                "behind-lock",
                "names another version of {} since Git changed it, and the commit would take that back",
            ),
            None => (
                "behind-lock",
                "no longer names {} since Git changed it, and the commit would bring it back",
            ),
        };
        let here = |p: &&String| paths::inspect(&self.root, p).is_ok_and(|m| m.is_some());
        let here = paths.into_iter().filter(here).take(20);
        let words: Vec<String> = here.map(|p| crate::word(p)).collect();
        let why = format!("{} {}", Lock::NAME, why.replace("{}", p));
        let e = match base.lacks(named) {
            true => Error::invalid(why),
            false => Error::conflict(why),
        };
        let mut e = e.named(name).about(p.clone());
        if name == "behind-lock" {
            e = e.next("bring the data along", "dvn checkout --lock")
        }
        e = e.next("see what differs", "dvn status --lock");
        Err(match words.is_empty() {
            true => e,
            false => e.next(
                "commit what is here instead",
                format!("dvn commit -m \"...\" -- {}", words.join(" ")),
            ),
        })
    }
    /// Make the hints true for the last commit after this one: they say that a file is as
    /// it is there. What is known about other content is returned.
    fn settle(
        &self,
        state: &mut State,
        (before, after): (&Tree, &Tree),
        tree: &Tree,
        stamps: &[(&String, scan::Stamp)],
        followed: Tree,
    ) -> Seen {
        let mut seen = Seen::load(&self.db);
        seen.followed = Some(followed);
        let read: BTreeMap<&String, &scan::Stamp> = stamps.iter().map(|(p, s)| (*p, s)).collect();
        for (p, hint) in &mut state.tracked {
            let (known, id) = match read.get(p) {
                Some(stamp) => (stamp.hint(), tree.get(p)),
                None => (*hint, before.get(p)),
            };
            let same = id == after.get(p);
            if read.contains_key(p) || !same && known.is_some() {
                seen.note(p, known, id.copied().filter(|_| !same))
            }
            *hint = known.filter(|_| same)
        }
        seen.retain(|p| state.tracked.contains_key(p));
        seen
    }
}
