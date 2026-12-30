//! Use the published state to decide which working files survive an interrupted installation.
use super::{
    Change, Location, Mount, Plan,
    export::prepare_parents,
    journal::{self, FOLDER},
    move_synced,
};
use crate::{Error, Recovery, Repo, Result, bad, format::*, paths, scan};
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

impl Repo {
    /// A directory that disappeared on the right volume may just have
    /// moved. Its backups can still be the only copies of unsaved edits.
    fn check_missing_backups(&self, missing: &[(&str, Id)]) -> Result<()> {
        if missing.is_empty() {
            return Ok(());
        }
        let head = self.tree(self.state.tip)?;
        for &(path, old) in missing {
            if head.get(path) != Some(&old) && self.state.staged.get(path) != Some(&old) {
                return Err(Error::conflict(format!(
                    "the missing checkout directory may hold the only copy of {path}"
                ))
                .named("recovery-blocked")
                .about(path)
                .next("put the original directory back and retry", "dvn recover"));
            }
        }
        drop(head);
        self.check_saved(&self.store()?, missing.iter().copied())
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
        let plan = Plan::load(&self.db)?;
        let published = self.state_id == plan.new;
        if !published && self.state_id != plan.old {
            return Err(bad("journal does not match HEAD"));
        }
        let dir = plan.directory(self);
        let metadata = fs::symlink_metadata(&dir)?;
        if !metadata.is_dir() || paths::link(&metadata) {
            return Err(bad("invalid recovery directory"));
        }
        let folder = dir.join(FOLDER);
        if self.apart && folder.try_exists()? {
            let was = read_small(&folder)?;
            let was = Path::new(std::str::from_utf8(&was).map_err(|_| bad("invalid folder"))?);
            // A folder that is gone was moved here.
            if was.is_dir() && was != self.root.canonicalize()? {
                let was = was.display().to_string();
                return Err(Error::conflict(format!(
                    "a checkout was interrupted in {was}. Open the repository with that folder first"
                ))
                .named("recovery-blocked")
                .about(was));
            }
        }
        let (marker, records_preparation) = plan.preparation(&dir);
        // A marker can authorize withdrawing a working file. Check it
        // before touching any path, including when the link is dangling.
        let marked = match fs::symlink_metadata(&marker) {
            Ok(m) if m.is_file() && !paths::link(&m) && m.len() == 0 => true,
            Ok(_) => {
                return Err(bad(format!(
                    "invalid checkout marker: {}",
                    marker.display()
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        let prepared = records_preparation && marked;
        let conflict = |p: &str, stage: &Path| {
            Error::conflict(format!(
                "an interrupted checkout cannot be undone, because {p} changed since. Move it to a new name first. What it was before is in {}",
                stage.display()
            ))
            .named("recovery-blocked")
            .about(p)
            .next("then put it back", "dvn recover")
        };
        let mut missing = Vec::new();
        for (n, c) in plan.changes.iter().enumerate().rev() {
            let files = plan.stage(self, n);
            let stage = &files.dir;
            if let Location::External(mount) = c.stage {
                if !external_stage(&self.root, stage, mount, &c.path)? {
                    if !published && let Some(old) = c.old {
                        missing.push((c.path.as_str(), old));
                    }
                    continue;
                }
                if !published {
                    paths::inspect(&self.root, &c.path)?;
                }
            }
            let backup = files.backup();
            let temp = files.target();
            let has_backup = backup.try_exists()?;
            if has_backup {
                let file = open_record(&backup)?;
                let mut builder = crate::pages::Builder::new(self.profile, None);
                scan::stream(file, self.profile, |i, b| builder.push(i, b.len() as u32))?;
                if Some(builder.finish()?) != c.old {
                    return Err(conflict(&c.path, stage));
                }
            }
            if published {
                // The target is in history, so whatever the working path holds now is an
                // ordinary pending change. Only the superseded backup remains to clean up.
                if has_backup {
                    fs::remove_file(&backup)?;
                    sync_dir(stage)?;
                }
            } else if has_backup || (c.old.is_none() && prepared) {
                // A backup proves that installation began. For additions
                // only a durable preparation marker can prove as much.
                let installed = c.new.is_some() && !temp.try_exists()?;
                if !installed && !has_backup {
                    continue;
                }
                let work = self.root.join(&c.path);
                let actual = self.working_id(&c.path, None)?;
                if installed && actual == c.new {
                    // Reverse the installation. The staged file tells a
                    // retry to leave even an identical later edit alone.
                    move_synced(&work, &temp)?;
                    stop(&format!("withdraw-{n}"));
                } else if has_backup && actual.is_some() {
                    return Err(conflict(&c.path, stage));
                }
                if has_backup {
                    prepare_parents(&self.root, &c.path)?;
                    move_synced(&backup, &work)?;
                }
            }
        }
        self.check_missing_backups(&missing)?;
        // Keep staged files until the recovery decision itself is durable.
        sync_dir(&dir)?;
        fs::remove_file(&active)?;
        sync_dir(active.parent().unwrap())?;
        for (n, c) in plan.changes.iter().enumerate() {
            let files = plan.stage(self, n);
            let stage = &files.dir;
            let p = files.target();
            if p.try_exists()? {
                fs::remove_file(p)?
            }
            if c.stage != Location::Repository && stage.try_exists()? {
                fs::remove_dir(stage)?;
                sync_dir(stage.parent().unwrap())?
            }
        }
        if marked {
            fs::remove_file(marker)?;
        }
        if folder.try_exists()? {
            fs::remove_file(folder)?
        }
        fs::remove_dir(dir)?;
        Ok(match published {
            true => (Recovery::Finished, plan.changes),
            false => (Recovery::Undone, Vec::new()),
        })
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
        let missing = [("draft", old)];
        let file = repo.db.join("manifests").join(hex(&old));
        let original = fs::read(&file).unwrap();
        fs::write(&file, b"damaged").unwrap();
        assert!(repo.check_missing_backups(&missing).is_err());
        fs::write(&file, original).unwrap();
        repo.check_missing_backups(&missing).unwrap();
    }
}
