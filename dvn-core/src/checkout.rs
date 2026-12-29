mod export;
mod preflight;
mod recover;
mod restore;

use crate::{
    Error, FileState, Profile, Repo, Result, bad,
    format::*,
    lock::Version,
    model::*,
    pack::Store,
    pages::{Cursor, Loaded, ahead},
    paths, scan,
    sink::Steady,
};
use export::prepare_parents;
use preflight::Prepared;
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

/// Beside the files of a checkout whose repository is outside the working folder: which
/// folder that is, since nothing else ties them together.
pub(crate) const FOLDER: &str = "folder";
/// Until all targets have been staged, a missing new-N cannot tell us
/// whether an addition was installed. No working file has moved yet.
pub(crate) const PREPARING: &str = "preparing";
fn text(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        Error::invalid("the name of the working folder is not UTF-8").named("unsupported-path")
    })
}
pub(crate) struct Change {
    pub path: String,
    old: Option<Id>,
    pub new: Option<Id>,
    local_stage: bool,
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
pub(crate) struct Plan {
    old: Id,
    new: Id,
    dir: String,
    pub changes: Vec<Change>,
}

impl Plan {
    fn adds_files(&self) -> bool {
        self.changes
            .iter()
            .any(|c| c.old.is_none() && c.new.is_some())
    }

    fn stage(&self, repo: &Repo, n: usize) -> PathBuf {
        let c = &self.changes[n];
        if c.local_stage {
            repo.root
                .join(&c.path)
                .parent()
                .unwrap()
                .join(format!(".dvn-{}-{n}", self.dir))
        } else {
            repo.db.join("transactions").join(&self.dir)
        }
    }
    fn bytes(&self) -> Result<Vec<u8>> {
        let mut v = self.old.to_vec();
        v.extend(self.new);
        string(&mut v, &self.dir)?;
        v.extend((self.changes.len() as u64).to_le_bytes());
        let extended = self.changes.iter().any(|c| c.local_stage);
        for c in &self.changes {
            string(&mut v, &c.path)?;
            opt(&mut v, c.old);
            opt(&mut v, c.new);
            if extended {
                v.push(u8::from(c.local_stage))
            }
        }
        frame(if extended { b'W' } else { b'J' }, &v)
    }
    pub fn load(db: &Path) -> Result<Self> {
        let raw = read_small(&db.join("transactions/active"))?;
        let extended = raw.get(5) == Some(&b'W');
        let mut r = Reader(unframe(&raw, if extended { b'W' } else { b'J' }, None)?);
        let old = r.id()?;
        let new = r.id()?;
        if new == old {
            return Err(bad("journal reuses the published state"));
        }
        let dir = r.string()?;
        if !dir.starts_with("txn-") || !dir[4..].bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            return Err(bad("invalid transaction directory"));
        }
        let mut changes = Vec::new();
        for _ in 0..r.u64()? {
            let path = r.string()?;
            if changes
                .last()
                .is_some_and(|prev: &Change| prev.path >= path)
            {
                return Err(bad("unsorted journal paths"));
            }
            paths::key(&path)?;
            changes.push(Change {
                path,
                old: r.opt()?,
                new: r.opt()?,
                local_stage: extended
                    && match r.take(1)?[0] {
                        0 => false,
                        1 => true,
                        _ => return Err(bad("invalid staging location flag")),
                    },
            })
        }
        r.end()?;
        paths::names(changes.iter().map(|c| &c.path))?;
        Ok(Self {
            old,
            new,
            dir,
            changes,
        })
    }
}
fn move_synced(from: &Path, to: &Path) -> Result<()> {
    rename_entry(from, to, false)?;
    sync_dir(from.parent().unwrap())?;
    sync_dir(to.parent().unwrap())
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
        selected: &[String],
        force: bool,
        goal: Goal<'_>,
    ) -> Result<Vec<(String, FileState)>> {
        self.install_as(target, selected, force, goal, None)
    }
    pub(crate) fn install_as(
        &mut self,
        target: &Version,
        selected: &[String],
        force: bool,
        goal: Goal<'_>,
        action: Option<String>,
    ) -> Result<Vec<(String, FileState)>> {
        self.worktree()?;
        let (goal, more) = match goal {
            Goal::With(goal, more) => (*goal, Some(more)),
            goal => (goal, None),
        };
        let Prepared {
            mut state,
            changes,
            mut seen,
        } = self.preflight(target, selected, force, goal)?;
        if matches!(goal, Goal::Lock) && changes.is_empty() && state.tracked == self.state.tracked {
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
        if whole && changes.is_empty() {
            let key = self.stage_state(&mut state)?;
            self.switch_logged(key, state, action)?;
            return Ok(Vec::new());
        }
        let store = self.store()?;
        if !force {
            let replaced = changes
                .iter()
                .filter_map(|c| Some((c.path.as_str(), c.old?)));
            self.check_saved(&store, replaced)?;
        }
        let plan = self.begin_install(&mut state, changes)?;
        if let Err(error) = self.stage(&store, &plan) {
            self.recover()?;
            return Err(error);
        }
        if let Some(seen) = &mut seen {
            // Moving a file changes neither its size nor its time.
            for (n, c) in plan.changes.iter().enumerate() {
                let stamp = match c.new {
                    Some(_) => scan::stamp(&plan.stage(self, n), &format!("new-{n}"))?,
                    None => None,
                };
                seen.note(&c.path, stamp.and_then(|stamp| stamp.hint()), c.new)
            }
        }
        // From here on, stopping halfway would help nobody.
        let installed = crate::watch::within(None, || {
            self.replace_files(&plan)?;
            self.switch_logged(plan.new, state, action)
        });
        // Reopen HEAD during recovery if its rename succeeded but directory sync failed.
        if let Err(e) = installed {
            return Err(e
                .told(|e| format!("{e}. The checkout is not finished"))
                .next("undo or finish it", "dvn recover"));
        }
        self.recover().map_err(|e| {
            e.told(|e| format!("the files are restored, but cleaning up failed: {e}"))
        })?;
        if let Some(seen) = seen {
            seen.save(&self.db)
        }
        let state = |c: &Change| match (c.old, c.new) {
            (_, None) => FileState::Removed,
            (None, _) => FileState::Added,
            _ => FileState::Modified,
        };
        let files = plan.changes.iter().map(|c| (c.path.clone(), state(c)));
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
    /// Record both states and every path before staging the first file.
    fn begin_install(&self, state: &mut State, changes: Vec<Change>) -> Result<Plan> {
        let name = format!("txn-{}", unique());
        let dir = self.db.join("transactions").join(&name);
        let key = self.stage_state(state)?;
        let plan = Plan {
            old: self.state_id,
            new: key,
            dir: name,
            changes,
        };
        fs::create_dir(&dir)?;
        if self.apart {
            let root = self.root.canonicalize()?;
            synced_new(&dir.join(FOLDER), text(&root)?.as_bytes())?
        }
        for (n, c) in plan
            .changes
            .iter()
            .enumerate()
            .filter(|(_, c)| c.local_stage)
        {
            prepare_parents(&self.root, &c.path)?;
            let stage = plan.stage(self, n);
            fs::create_dir(&stage)?;
            sync_dir(stage.parent().unwrap())?;
        }
        if plan.adds_files() {
            synced_new(&dir.join(PREPARING), &[])?;
            sync_dir(&dir)?;
        }
        publish(&self.db.join("transactions/active"), &plan.bytes()?)?;
        stop("plan");
        Ok(plan)
    }
    /// Recheck each working file just before replacing it. If one changed
    /// after preflight, recovery can still restore the earlier paths.
    fn replace_files(&self, plan: &Plan) -> Result<()> {
        // Every new-N is durable. From here on, only installation
        // can take an addition out of its staging directory.
        if plan.adds_files() {
            let dir = self.db.join("transactions").join(&plan.dir);
            fs::remove_file(dir.join(PREPARING))?;
            sync_dir(&dir)?;
            stop("prepared");
        }
        for (n, c) in plan.changes.iter().enumerate() {
            prepare_parents(&self.root, &c.path)?;
            if self.working_id(&c.path, None)? != c.old {
                return Err(scan::changed(&c.path));
            }
            let work = self.root.join(&c.path);
            let dir = plan.stage(self, n);
            if c.old.is_some() {
                move_synced(&work, &dir.join(format!("old-{n}")))?;
                stop(&format!("backup-{n}"))
            }
            if c.new.is_some() {
                move_synced(&dir.join(format!("new-{n}")), &work)?;
                stop(&format!("install-{n}"))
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
                    let path = plan.stage(self, n).join(format!("new-{n}"));
                    let mut f = Steady::new(File::create_new(&path)?, &path);
                    self.restore(store, key, whole.both(), Some(&loaded), &mut f)?;
                    f.finish()?.sync_all()?;
                    sync_dir(&plan.stage(self, n))?;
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
            let mut file = File::create_new(plan.stage(self, n).join(format!("new-{n}")))?;
            file.write_all(&bytes?)?;
            written.push(file);
        }
        crate::parallel::map(WRITERS, &written, |file| file.sync_all())
            .into_iter()
            .collect::<std::io::Result<()>>()?;
        drop(written);
        let stages: BTreeSet<_> = files.iter().map(|&(n, _)| plan.stage(self, n)).collect();
        stages.iter().try_for_each(|stage| sync_dir(stage))?;
        files.iter().for_each(|(n, _)| stop(&format!("staged-{n}")));
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::OpenOptions;
    use crate::Recovery;
    /// Leave the repository as a checkout does that ends after it moved this file away.
    pub fn interrupt(repo: &Repo, path: &str, new: &str) {
        let plan = Plan {
            old: repo.state_id,
            new: [7; 32],
            dir: format!("txn-{}", unique()),
            changes: vec![Change {
                path: path.into(),
                old: repo.working_id(path, None).unwrap(),
                new: Some([9; 32]),
                local_stage: false,
            }],
        };
        let dir = repo.db.join("transactions").join(&plan.dir);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("new-0"), new).unwrap();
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
