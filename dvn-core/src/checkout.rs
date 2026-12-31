mod export;
mod journal;
mod preflight;
mod recover;
mod restore;

use crate::{
    Error, FileState, Profile, Recovery, Repo, Result, bad,
    format::*,
    lock::Version,
    model::*,
    pack::Store,
    pages::{Cursor, Loaded, ahead},
    scan,
    sink::Steady,
};
use export::prepare_parents;
use journal::Plan;
pub(crate) use journal::{active, disposable};
use preflight::Prepared;
use std::{collections::BTreeSet, fs::File, io::Write, path::Path};

pub(crate) struct Change {
    pub path: String,
    old: Option<Id>,
    pub new: Option<Id>,
    stage: Location,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Location {
    Repository,
    // Older W and A journals did not record the mount.
    External(Option<Mount>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Mount {
    device: u64,
    inode: u64,
}

impl Mount {
    /// Identify the top directory on this device inside the working tree.
    /// A different directory on the same device can be mounted here too.
    #[cfg(unix)]
    fn at(root: &Path, parent: &Path) -> Result<Self> {
        use std::os::unix::fs::MetadataExt;
        let mut top = std::fs::metadata(parent)?;
        for dir in parent.ancestors().skip(1) {
            if !dir.starts_with(root) {
                break;
            }
            let m = std::fs::metadata(dir)?;
            if m.dev() != top.dev() {
                break;
            }
            top = m;
        }
        Ok(Self {
            device: top.dev(),
            inode: top.ino(),
        })
    }

    #[cfg(windows)]
    fn at(_: &Path, _: &Path) -> Result<Self> {
        // Windows rejects mount points and never creates external stages.
        Err(Error::conflict(
            "the checkout needs its original Unix volume",
        ))
    }
}

/// An explicit list may be empty, for example when both sides of a
/// merge made the same changes. Only `All` includes unnamed files.
#[derive(Clone, Copy)]
pub(crate) enum Selection<'a> {
    All,
    Paths(&'a [String]),
}

/// What a checkout is for.
#[derive(Clone, Copy)]
pub(crate) enum Goal<'a> {
    /// The files of this revision.
    Revision(&'a str),
    /// Those that the lock names.
    Lock,
    /// Take the named files out of the index and the working folder.
    Remove,
    /// A new commit with this tree, which undoes this commit.
    Revert(Id, Id),
    /// `HEAD` on this branch and commit, with the files of the commit.
    Switch(&'a Option<String>, Option<Id>),
    /// The working files alone, from this revision. The index stays as it is.
    Worktree(&'a str),
    /// The files that a merge changes. With a tree, a commit of it with two parents ends
    /// the merge. Without one the merge stays open, and what it changed is staged.
    Merge(&'a crate::model::Merging, Option<Id>),
    /// The files and the index as the commit we go back to has them, and no open merge.
    Abort,
    /// The files that a commit of a cherry-pick or a rebase changes. With a tree, a
    /// commit of it with one parent takes the place of the commit that is applied.
    /// Without one that commit stays open like a merge.
    /// The last is what a rebase was told to do with the commit: `PICK` or to make it
    /// one with the commit before it.
    Pick(&'a crate::model::Merging, Option<Id>, u8),
    /// For a stash, the state that an add of the working files would have published.
    /// Each file must still hold what was read then.
    Stash(&'a State),
    /// A goal, and something more that the state after it says.
    With(&'a Goal<'a>, &'a dyn Fn(&mut crate::model::State)),
}

/// Both preflight and recovery need the volume that holds a path,
/// even if a directory below the mount point is missing.
fn existing_parent(path: &Path) -> Result<&Path> {
    for parent in path.ancestors().skip(1) {
        if parent.try_exists()? {
            return Ok(parent);
        }
    }
    Err(Error::conflict("missing repository root"))
}

fn move_synced(from: &Path, to: &Path) -> Result<()> {
    move_exclusive(from, to)?;
    sync_dir(from.parent().unwrap())?;
    sync_dir(to.parent().unwrap())
}

/// Read a private checkout file without following links. Use the same
/// byte check for a target, a backup and a file withdrawn during rollback.
fn staged_file(path: &Path, profile: Profile) -> Result<(Id, scan::Stamp)> {
    let file = open_record(path)?;
    let stamp = scan::Stamp::from_file(&file)?;
    let mut builder = crate::pages::Builder::new(profile, None);
    scan::stream(file, profile, |i, b| builder.push(i, b.len() as u32))?;
    if scan::Stamp::from_file(&open_record(path)?)? != stamp {
        return Err(scan::changed(&path.display().to_string()));
    }
    Ok((builder.finish()?, stamp))
}

fn file_size(dir: &Path, profile: Profile, key: Id, loaded: Option<&Loaded>) -> Result<u64> {
    Ok(Cursor::open_loaded(dir, profile, key, loaded)?.size)
}
fn exists(dest: &Path) -> Error {
    // With the separators of this system throughout.
    let dest = dest.components().collect::<std::path::PathBuf>();
    let dest = dest.display().to_string();
    Error::conflict(format!(
        "{dest} exists already, and dvn does not replace it"
    ))
    .named("destination-exists")
    .about(dest)
}
impl Repo {
    pub(crate) fn file_size(&self, key: Id) -> Result<u64> {
        file_size(&self.db.join("manifests"), self.profile, key, None)
    }
    pub(crate) fn install(
        &mut self,
        target: &Version,
        selected: Selection<'_>,
        force: bool,
        goal: Goal<'_>,
    ) -> Result<Vec<(String, FileState)>> {
        self.install_as(target, selected, force, goal, None)
    }
    pub(crate) fn install_as(
        &mut self,
        target: &Version,
        selected: Selection<'_>,
        force: bool,
        goal: Goal<'_>,
        action: Option<String>,
    ) -> Result<Vec<(String, FileState)>> {
        self.worktree()?;
        // A stash can restore working files and still have an index to apply.
        let restore =
            action.is_none() && matches!(goal, Goal::Worktree(_) | Goal::Revision(_) | Goal::Lock);
        let (goal, more) = match goal {
            Goal::With(goal, more) => (*goal, Some(more)),
            goal => (goal, None),
        };
        let Prepared {
            mut state,
            changes,
            mut seen,
        } = self.preflight(target, selected, force, goal)?;
        if restore && changes.is_empty() && state == self.state {
            // Keep the checks of an ordinary restore even when there is
            // no generation to publish. A lock can name files we lack.
            if !matches!(goal, Goal::Lock) {
                self.store()?;
                self.check_tips(&state)?;
                self.mutation()?;
                self.amend = None;
            }
            stop("unchanged-restore");
            if let Some(seen) = seen {
                seen.save(&self.db);
            }
            return Ok(Vec::new());
        }
        let action = self
            .checkout_state(&mut state, goal, seen.is_some())?
            .or(action);
        if let Some(more) = more {
            more(&mut state)
        }
        let whole = matches!(
            goal,
            Goal::Switch(..) | Goal::Merge(..) | Goal::Abort | Goal::Pick(..) | Goal::Stash(..)
        );
        if changes.is_empty() && (whole || matches!(selected, Selection::Paths([]))) {
            self.save_state(state, action)?;
            return Ok(Vec::new());
        }
        let store = self.store()?;
        if !force {
            let replaced = changes
                .iter()
                .filter_map(|c| Some((c.path.as_str(), c.old?)));
            self.check_saved(&store, replaced)?;
        }
        let (plan, staged_state) = self.begin_install(state, changes)?;
        let staged = self.stage(&store, &plan);
        drop(store);
        if let Err(error) = staged {
            drop(plan);
            self.recover()?;
            return Err(error);
        }
        // From here on, stopping halfway would help nobody.
        let installed = crate::watch::within(None, || {
            self.replace_files(&plan, &staged_state, seen.as_mut())?;
            self.publish_state(staged_state, action)
        });
        // Reopen HEAD during recovery if its rename succeeded but directory sync failed.
        if let Err(e) = installed {
            return Err(e
                .told(|e| format!("{e}. The checkout is not finished"))
                .next("undo or finish it", "dvn recover"));
        }
        // Cleanup verifies the durable journal. Use those changes for
        // the report instead of keeping a second copy of every path.
        drop(plan);
        let (Recovery::Finished, changes) = self.recover().map_err(|e| {
            e.told(|e| format!("the files are restored, but cleaning up failed: {e}"))
        })?
        else {
            return Err(bad("missing checkout journal after publication"));
        };
        if let Some(seen) = seen {
            seen.save(&self.db)
        }
        let files = changes.into_iter().map(|c| {
            let state = match (c.old, c.new) {
                (_, None) => FileState::Removed,
                (None, _) => FileState::Added,
                _ => FileState::Modified,
            };
            (c.path, state)
        });
        Ok(files.collect())
    }
    /// Update the candidate state only after all working paths are safe.
    fn checkout_state(
        &self,
        state: &mut State,
        goal: Goal<'_>,
        locked: bool,
    ) -> Result<Option<String>> {
        match goal {
            Goal::Revert(tree, undone) => {
                if locked {
                    self.store_merges()?;
                    self.on_git_branch(state);
                }
                let message = format!("Revert {}", hex(&undone));
                let (commit, _) = self.new_commit(tree, &message, None)?;
                state.set_tip(Some(commit));
                if locked {
                    self.check_corrections(state)?;
                }
                return Ok(Some(format!("revert: {message}")));
            }
            Goal::Switch(head, tip) => {
                state.set_head(head.clone(), tip);
                // Only reset --hard comes here while a merge is open, and ends it.
                state.merge = None
            }
            Goal::Merge(merge, Some(tree)) => {
                let (commit, action) = self.merge_commit(tree, &merge.message, merge.theirs)?;
                state.set_tip(Some(commit));
                return Ok(Some(action));
            }
            Goal::Merge(merge, None) | Goal::Pick(merge, None, _) => {
                state.merge = Some(merge.clone())
            }
            Goal::Pick(merge, Some(tree), how) => {
                let (commit, action) = self.picked(tree, &merge.message, merge.theirs, how)?;
                state.set_tip(Some(commit));
                return Ok(Some(action));
            }
            Goal::Abort => state.merge = None,
            _ => {}
        }
        Ok(None)
    }
    /// Record the intent before the final read, so time spent syncing
    /// progress cannot hide an edit. Retract it if we never tried the move.
    fn check_original(&self, c: &Change, dir: &Path, next: usize, n: usize) -> Result<()> {
        if c.old.is_some() {
            journal::move_progress(dir, next, n + 1)?;
            stop(&format!("moving-{n}"));
        }
        let error = match self.working_id(&c.path, None) {
            Ok(actual) if actual == c.old => return Ok(()),
            Ok(_) => scan::changed(&c.path),
            Err(error) => error,
        };
        if c.old.is_some() {
            journal::move_progress(dir, n + 1, next)?;
        }
        Err(error)
    }

    fn replace_files(
        &self,
        plan: &Plan,
        staged: &crate::repo::StagedState,
        mut seen: Option<&mut crate::seen::Seen>,
    ) -> Result<()> {
        plan.prepared(self)?;
        staged.verify(self)?;
        let dir = plan.directory(self);
        let mut next = 0;
        for (n, c) in plan.changes.iter().enumerate() {
            prepare_parents(&self.root, &c.path)?;
            let work = self.root.join(&c.path);
            let stage = plan.stage(self, n);
            self.check_original(c, &dir, next, n)?;
            if c.old.is_some() {
                next = n + 1;
                move_synced(&work, &stage.backup())?;
                stop(&format!("backup-{n}"))
            }
            // Check the actual staged bytes after the backup, as close
            // as possible to the rename. A failed check leaves old-N safe.
            let hint = if let Some(expected) = c.new {
                let target = stage.target();
                let (actual, stamp) = staged_file(&target, self.profile)?;
                if actual != expected {
                    return Err(bad(format!(
                        "checkout target for {} does not match its ID",
                        c.path
                    )));
                }
                move_synced(&target, &work)?;
                stop(&format!("install-{n}"));
                stamp.hint()
            } else {
                None
            };
            if let Some(seen) = &mut seen {
                seen.note(&c.path, hint, c.new);
            }
        }
        Ok(())
    }
    /// Write every new version beside the working files.
    fn stage(&self, store: &Store, plan: &Plan) -> Result<()> {
        let manifests = self.db.join("manifests");
        let shares = self.shares().beside(store.base_cost());
        let whole = self.shares();
        let new: Vec<_> = plan
            .changes
            .iter()
            .enumerate()
            .filter_map(|(n, c)| Some((n, c.new?)))
            .collect();
        for group in new.chunks(crate::pages::AHEAD) {
            let keys: Vec<_> = group.iter().map(|(_, key)| *key).collect();
            let loaded = ahead(&manifests, self.profile, &keys, self.limits.ahead());
            let mut small = Vec::new();
            let mut held = 0;
            for &(n, key) in group {
                let size = file_size(&manifests, self.profile, key, Some(&loaded))?;
                if size >= scan::SMALL {
                    self.stage_small(store, plan, &loaded, &std::mem::take(&mut small))?;
                    held = 0;
                    let stage = plan.stage(self, n);
                    let path = stage.target();
                    let mut f = Steady::new(File::create_new(&path)?, &path);
                    self.restore(store, key, whole.both(), Some(&loaded), &mut f)?;
                    f.finish()?.sync_all()?;
                    sync_dir(&stage.dir)?;
                    stop(&format!("staged-{n}"));
                    continue;
                }
                held += size as usize;
                if held > shares.room / 3 || small.len() == OPEN {
                    self.stage_small(store, plan, &loaded, &std::mem::take(&mut small))?;
                    held = size as usize;
                }
                small.push((n, key));
            }
            self.stage_small(store, plan, &loaded, &small)?;
        }
        Ok(())
    }
    /// The same for several files that fit in memory together. Decoding uses all workers.
    /// The files are created one by one and then synced together.
    fn stage_small(
        &self,
        store: &Store,
        plan: &Plan,
        loaded: &Loaded,
        files: &[(usize, Id)],
    ) -> Result<()> {
        let workers = self.shares().beside(store.base_cost()).workers;
        let contents = crate::parallel::map(workers, files, |&(_, key)| -> Result<Vec<u8>> {
            let mut bytes = Vec::new();
            self.restore(store, key, (1, 0), Some(loaded), &mut bytes)?;
            Ok(bytes)
        });
        let mut written = Vec::new();
        for (&(n, _), bytes) in files.iter().zip(contents) {
            let mut file = File::create_new(plan.stage(self, n).target())?;
            file.write_all(&bytes?)?;
            written.push(file);
        }
        crate::parallel::map(WRITERS, &written, |file| file.sync_all())
            .into_iter()
            .collect::<std::io::Result<()>>()?;
        drop(written);
        let stages: BTreeSet<_> = files
            .iter()
            .map(|&(n, _)| plan.stage(self, n).dir)
            .collect();
        stages.iter().try_for_each(|stage| sync_dir(stage))?;
        files.iter().for_each(|(n, _)| stop(&format!("staged-{n}")));
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::journal::{FOLDER, text};
    use super::*;
    use crate::OpenOptions;
    use std::fs;

    #[test]
    fn checkout_reports_the_paths_it_replaced_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        Repo::init(root).unwrap();
        let mut repo = Repo::open(root, true).unwrap();
        for name in ["a", "b", "unchanged"] {
            fs::write(root.join(name), name).unwrap();
        }
        repo.track(&["b".into(), "a".into(), "unchanged".into()], true)
            .unwrap();
        repo.commit("first").unwrap();
        fs::remove_file(root.join("a")).unwrap();
        fs::write(root.join("b"), "different").unwrap();
        fs::write(root.join("c"), "extra").unwrap();
        repo.track(&["c".into()], true).unwrap();

        let restored = repo.checkout("HEAD", &[], true).unwrap();
        assert_eq!(
            restored.files,
            [
                ("a".into(), FileState::Added),
                ("b".into(), FileState::Modified),
                ("c".into(), FileState::Removed),
            ]
        );
        assert!(repo.checkout("HEAD", &[], false).unwrap().files.is_empty());
    }

    /// Leave the repository as a checkout does that ends after it moved this file away.
    pub fn interrupt(repo: &Repo, path: &str, new: &str) {
        let mut plan = Plan {
            kind: b'J',
            old: repo.state_id,
            new: [7; 32],
            dir: format!("txn-{}", unique()),
            changes: vec![Change {
                path: path.into(),
                old: repo.working_id(path, None).unwrap(),
                new: None,
                stage: Location::Repository,
            }],
        };
        let dir = repo.db.join("transactions").join(&plan.dir);
        fs::create_dir(&dir).unwrap();
        let target = dir.join("new-0");
        fs::write(&target, new).unwrap();
        plan.changes[0].new = Some(staged_file(&target, repo.profile).unwrap().0);
        publish(&repo.db.join("transactions/active"), &plan.bytes().unwrap()).unwrap();
        move_synced(&repo.root.join(path), &dir.join("old-0")).unwrap()
    }
    #[test]
    fn a_checkout_is_undone_only_in_its_own_folder() {
        let dir = std::env::temp_dir().join(format!("dvn-apart-{}", unique()));
        let (work, other, store) = (dir.join("work"), dir.join("other"), dir.join("store"));
        fs::create_dir_all(&work).unwrap();
        fs::create_dir(&other).unwrap();
        Repo::init_apart(&work, &store, Profile::Gear, true).unwrap();
        let open = |work: &Path, writable| {
            let options = OpenOptions {
                store: Some(store.clone()),
                writable,
                ..OpenOptions::default()
            };
            Repo::open_by(work, &options)
        };
        let old = open(&work, false).unwrap().state_id;
        // A checkout that ended before it moved the first file.
        let begin = || {
            let plan = Plan {
                kind: b'J',
                old,
                new: [7; 32],
                dir: format!("txn-{}", unique()),
                changes: Vec::new(),
            };
            let txn = store.join("transactions").join(&plan.dir);
            fs::create_dir(&txn).unwrap();
            let root = work.canonicalize().unwrap();
            fs::write(txn.join(FOLDER), text(&root).unwrap()).unwrap();
            let active = store.join("transactions/active");
            publish(&active, &plan.bytes().unwrap()).unwrap()
        };
        begin();
        assert_eq!(open(&other, true).err().unwrap().name, "recovery-blocked");
        assert!(open(&other, false).unwrap().warning().is_some());
        assert!(matches!(
            open(&work, true).unwrap().recovery(),
            Recovery::Undone
        ));
        begin();
        // The folder itself was moved.
        fs::remove_dir(&other).unwrap();
        fs::rename(&work, &other).unwrap();
        assert!(matches!(
            open(&other, true).unwrap().recovery(),
            Recovery::Undone
        ));
        let left = fs::read_dir(store.join("transactions")).unwrap().count();
        assert_eq!(left, 0);
        fs::remove_dir_all(dir).unwrap()
    }
}
