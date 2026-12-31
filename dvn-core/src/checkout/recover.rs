//! Use the published state to decide which working files survive an interrupted installation.
use super::{
    Change, Location, Mount, Plan,
    export::prepare_parents,
    journal::{self, Markers, REBUILDING, Stage},
    move_synced, staged_file,
};
use crate::{Error, Recovery, Repo, Result, bad, format::*, paths, sink::Steady};
use std::{fs, path::Path};

/// An external stage can disappear along with its parent directory.
/// A different filesystem at that path can also hide the only backup.
fn external_stage(root: &Path, stage: &Path, mount: Option<Mount>, path: &str) -> Result<bool> {
    match fs::symlink_metadata(stage) {
        // A remounted volume can have a new device number. Look for
        // the transaction's own directory before consulting the hint.
        Ok(m) if m.is_dir() && !paths::link(&m) => Ok(true),
        Ok(_) => Err(bad("unsafe external staging directory")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let parent = super::existing_parent(stage)?;
            if stage.parent() != Some(parent)
                && let Some(expected) = mount
                && Mount::at(root, parent)? == expected
            {
                return Ok(false);
            }
            Err(Error::conflict(format!(
                "cannot find the checkout staging directory for {path}: {}",
                stage.display()
            ))
            .named("recovery-blocked")
            .about(path)
            .next("restore the original volume and retry", "dvn recover"))
        }
        Err(e) => Err(e.into()),
    }
}

fn discard_partial(stage: &Path) -> Result<()> {
    let partial = stage.join(REBUILDING);
    if partial.try_exists()? {
        fs::remove_file(partial)?;
    }
    Ok(())
}

/// Rollback runs backwards. Once the original is verified in place,
/// even a conflict at an earlier path must leave later edits alone.
fn original_in_place(dir: &Path, markers: &mut Markers, n: usize) -> Result<()> {
    if let Some(at) = markers.next
        && at > n
    {
        journal::move_progress(dir, at, n)?;
        markers.next = Some(n);
        stop(&format!("returned-{n}"));
    }
    Ok(())
}

impl Repo {
    /// No backup may mean that installation never reached this file, or
    /// that a previous rollback already returned it. Leave later edits alone.
    fn recover_missing_backup(
        &self,
        path: &str,
        old: Id,
        next: Option<usize>,
        n: usize,
        backup: &Path,
    ) -> Result<bool> {
        if next.is_some_and(|at| n >= at) {
            return Ok(false);
        }
        if self.working_id(path, None)? == Some(old) {
            if next.is_some() {
                // A previous rollback may have stopped after renaming the
                // backup but before syncing either side of the move.
                sync_dir(backup.parent().unwrap())?;
                sync_dir(self.root.join(path).parent().unwrap())?;
            }
            return Ok(false);
        }
        if next.is_none() {
            // Earlier journals cannot prove we touched this path.
            return Err(
                Error::conflict(format!("cannot locate the original of {path}"))
                    .named("recovery-blocked")
                    .about(path)
                    .next(
                        "put the original file or backup back and retry",
                        "dvn recover",
                    ),
            );
        }
        self.rebuild_backup(path, old, backup)?;
        stop(&format!("recovered-backup-{n}"));
        Ok(true)
    }

    /// Recreate a lost backup only from a named, saved version. Publish
    /// it under the ordinary backup name so retries use the same checks.
    fn rebuild_backup(&self, path: &str, old: Id, backup: &Path) -> Result<()> {
        if self.state.staged.get(path) != Some(&old)
            && self.tree(self.state.tip)?.get(path) != Some(&old)
        {
            return Err(Error::conflict(format!(
                "the missing checkout backup may hold the only copy of {path}"
            ))
            .named("recovery-blocked")
            .about(path)
            .next(
                "put the original backup or directory back and retry",
                "dvn recover",
            ));
        }
        let stage = backup.parent().unwrap();
        if !stage.try_exists()? {
            prepare_parents(&self.root, path)?;
            fs::create_dir(stage)?;
            sync_dir(stage.parent().unwrap())?;
        }
        let (file, mut tmp) = temporary(stage.join(REBUILDING))?;
        let mut writer = Steady::new(file, &tmp);
        self.restore(&self.store()?, old, self.shares().both(), None, &mut writer)?;
        writer.finish()?.sync_all()?;
        stop("rebuilt");
        install_temporary(&mut tmp, backup, false)?;
        sync_dir(stage)
    }

    /// Pass the published changes to the Git lock check on open. It must
    /// use the same journal that recovery verified before retiring it.
    pub(crate) fn recover(&self) -> Result<(Recovery, Vec<Change>)> {
        crate::watch::within(None, || self.recover_now())
    }
    fn recover_now(&self) -> Result<(Recovery, Vec<Change>)> {
        let active = journal::active(&self.db);
        if !active.try_exists()? {
            return Ok((Recovery::Nothing, Vec::new()));
        }
        self.check_ownership()?;
        let (plan, journal) = Plan::load(&self.db)?;
        let published = self.state_id == plan.new;
        if !published && self.state_id != plan.old {
            return Err(bad("journal does not match HEAD"));
        }
        let dir = plan.directory(self);
        let mut markers = plan.markers(self)?;
        // A retry can find the real backup back in place. Discard any
        // incomplete reconstruction even when we no longer need it.
        if !published && markers.next.is_some() {
            discard_partial(&dir)?;
        }
        for (n, c) in plan.changes.iter().enumerate().rev() {
            let files = plan.stage(self, n);
            let stage = &files.dir;
            if let Location::External(mount) = c.stage {
                if !external_stage(&self.root, stage, mount, &c.path)?
                    && (published || c.old.is_none() || markers.next.is_some_and(|at| n >= at))
                {
                    continue;
                }
                if !published {
                    paths::inspect(&self.root, &c.path)?;
                    if markers.next.is_some() {
                        discard_partial(stage)?;
                    }
                }
            }
            if published {
                self.discard_backup(c, &files)?;
            } else {
                self.rollback_file(&plan, n, &files, &dir, &mut markers)?;
            }
        }
        if !published && markers.withdrawing {
            // All working files are settled. Rescuing an edited new-N
            // removes it from staging. A retry must no longer interpret
            // that absence as permission to withdraw an addition.
            if plan.records_additions() {
                markers.remove_prepared(&dir)?;
                sync_dir(&dir)?;
                stop("withdrawn");
            }
            self.check_withdrawals(&plan)?;
        }
        plan.retire(self, journal, markers)?;
        Ok(match published {
            true => (Recovery::Finished, plan.changes),
            false => (Recovery::Undone, Vec::new()),
        })
    }

    fn check_backup(&self, change: &Change, backup: &Path) -> Result<()> {
        if Some(staged_file(backup, self.profile)?.0) != change.old {
            return Err(Error::conflict(format!(
                "the checkout backup for {} changed: {}",
                change.path,
                backup.display()
            ))
            .named("recovery-blocked")
            .about(&change.path)
            .next(
                "save the changed backup and put the original back before retrying",
                "dvn recover",
            ));
        }
        Ok(())
    }

    /// After publication the working path belongs to the user. Only
    /// the superseded backup remains to clean up.
    fn discard_backup(&self, change: &Change, files: &Stage) -> Result<()> {
        let backup = files.backup();
        if backup.try_exists()? {
            self.check_backup(change, &backup)?;
            fs::remove_file(backup)?;
            sync_dir(&files.dir)?;
        }
        Ok(())
    }

    fn rollback_file(
        &self,
        plan: &Plan,
        n: usize,
        files: &Stage,
        dir: &Path,
        markers: &mut Markers,
    ) -> Result<()> {
        let change = &plan.changes[n];
        let backup = files.backup();
        let has_backup = match (backup.try_exists()?, change.old) {
            (false, Some(old)) => {
                self.recover_missing_backup(&change.path, old, markers.next, n, &backup)?
            }
            (present, _) => present,
        };
        if has_backup {
            // Never take away the working copy without a verified original.
            self.check_backup(change, &backup)?;
        } else if change.old.is_some() {
            return original_in_place(dir, markers, n);
        } else if !plan.records_additions() || !markers.prepared {
            return Ok(());
        }

        let target = files.target();
        let installed = change.new.is_some() && !target.try_exists()?;
        if !installed && !has_backup {
            return Ok(());
        }
        if change.new.is_some() {
            markers.begin_withdrawal(dir)?;
        }
        let work = self.root.join(&change.path);
        let actual = self.working_id(&change.path, None)?;
        if installed && actual == change.new {
            // The staged file tells a retry to leave even an identical later edit alone.
            move_synced(&work, &target)?;
            stop(&format!("withdraw-{n}"));
        } else if has_backup && actual.is_some() {
            return Err(Error::conflict(format!(
                "an interrupted checkout cannot be undone, because {} changed since. Move it to a new name first. What it was before is in {}",
                change.path,
                files.dir.display()
            ))
            .named("recovery-blocked")
            .about(&change.path)
            .next("then put it back", "dvn recover"));
        }
        if has_backup {
            prepare_parents(&self.root, &change.path)?;
            stop(&format!("returning-{n}"));
            // The original can change through an open handle while the
            // working file is being checked and moved aside.
            self.check_backup(change, &backup)?;
            move_synced(&backup, &work)?;
            original_in_place(dir, markers, n)?;
        }
        Ok(())
    }

    /// An editor can keep writing to a file after recovery has renamed
    /// it back to new-N. Do not retire the journal over those edits.
    fn check_withdrawals(&self, plan: &Plan) -> Result<()> {
        for (n, change) in plan.changes.iter().enumerate() {
            let target = plan.stage(self, n).target();
            if target.try_exists()? && Some(staged_file(&target, self.profile)?.0) != change.new {
                return Err(Error::conflict(format!(
                    "a file moved aside for {} changed: {}",
                    change.path,
                    target.display()
                ))
                .named("recovery-blocked")
                .about(&change.path)
                .next(
                    "move the changed file to a safe name and retry",
                    "dvn recover",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_staged_copy_must_be_readable_before_giving_up_a_missing_backup() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path();
        Repo::init(work).unwrap();
        let mut repo = Repo::open(work, true).unwrap();
        fs::write(work.join("draft"), b"staged").unwrap();
        repo.add(work, &["draft".into()], Default::default(), |_| {
            std::ops::ControlFlow::Continue(())
        })
        .unwrap();
        let old = repo.state.staged["draft"];
        let backup = work.join("old-0");
        let file = repo.db.join("manifests").join(hex(&old));
        let original = fs::read(&file).unwrap();
        fs::write(&file, b"damaged").unwrap();
        assert!(repo.rebuild_backup("draft", old, &backup).is_err());
        assert!(!backup.exists());
        fs::write(&file, original).unwrap();
        repo.rebuild_backup("draft", old, &backup).unwrap();
        assert_eq!(fs::read(backup).unwrap(), b"staged");
    }
}
