//! Use the published state to decide which working files survive an interrupted installation.
use super::{FOLDER, Plan, export::prepare_parents, move_synced};
use crate::{Error, Recovery, Repo, Result, bad, format::*, paths, scan};
use std::{fs, path::Path};

impl Repo {
    pub(crate) fn recover(&self) -> Result<Recovery> {
        crate::watch::within(None, || self.recover_now())
    }
    fn recover_now(&self) -> Result<Recovery> {
        let active = self.db.join("transactions/active");
        if !active.try_exists()? {
            return Ok(Recovery::Nothing);
        }
        let plan = Plan::load(&self.db)?;
        let published = self.state_id == plan.new;
        if !published && self.state_id != plan.old {
            return Err(bad("journal does not match HEAD"));
        }
        let dir = self.db.join("transactions").join(&plan.dir);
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
        let conflict = |p: &str, stage: &Path| {
            Error::conflict(format!(
                "an interrupted checkout cannot be undone, because {p} changed since. Move it to a new name first. What it was before is in {}",
                stage.display()
            ))
            .named("recovery-blocked")
            .about(p)
            .next("then put it back", "dvn recover")
        };
        for (n, c) in plan.changes.iter().enumerate().rev() {
            let stage = plan.stage(self, n);
            if c.local_stage {
                let m = match fs::symlink_metadata(&stage) {
                    Ok(m) => m,
                    // Deleted together with its parent directory. Nothing is left to move.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                };
                if !published {
                    paths::inspect(&self.root, &c.path)?;
                }
                if !m.is_dir() || paths::link(&m) {
                    return Err(bad("unsafe external staging directory"));
                }
            }
            let backup = stage.join(format!("old-{n}"));
            let temp = stage.join(format!("new-{n}"));
            let has_backup = backup.try_exists()?;
            if has_backup {
                let file = open_record(&backup)?;
                let mut builder = crate::pages::Builder::new(self.profile, None);
                scan::stream(file, self.profile, |i, b| builder.push(i, b.len() as u32))?;
                if Some(builder.finish()?) != c.old {
                    return Err(conflict(&c.path, &stage));
                }
            }
            if published {
                // The target is in history, so whatever the working path holds now is an
                // ordinary pending change. Only the superseded backup remains to clean up.
                if has_backup {
                    fs::remove_file(&backup)?;
                    sync_dir(&stage)?;
                }
            } else if has_backup {
                let work = self.root.join(&c.path);
                let actual = self.working_id(&c.path, None)?;
                if actual.is_some() {
                    if actual != c.new {
                        return Err(conflict(&c.path, &stage));
                    }
                    fs::remove_file(&work)?;
                    sync_dir(work.parent().unwrap())?;
                }
                prepare_parents(&self.root, &c.path)?;
                move_synced(&backup, &work)?;
            } else if c.old.is_none() && !temp.try_exists()? {
                // Withdraw an installed addition. Any other content belongs to the user.
                let work = self.root.join(&c.path);
                if self.working_id(&c.path, None)? == c.new {
                    fs::remove_file(&work)?;
                    sync_dir(work.parent().unwrap())?;
                }
            }
            // Without a backup the original was never moved, or is already back in place.
            // Keep staged files until the recovery decision itself is durable.
        }
        sync_dir(&dir)?;
        fs::remove_file(&active)?;
        sync_dir(active.parent().unwrap())?;
        for (n, c) in plan.changes.iter().enumerate() {
            let stage = plan.stage(self, n);
            let p = stage.join(format!("new-{n}"));
            if p.try_exists()? {
                fs::remove_file(p)?
            }
            if c.local_stage && stage.try_exists()? {
                fs::remove_dir(&stage)?;
                sync_dir(stage.parent().unwrap())?
            }
        }
        if folder.try_exists()? {
            fs::remove_file(folder)?
        }
        fs::remove_dir(dir)?;
        Ok(match published {
            true => Recovery::Finished,
            false => Recovery::Undone,
        })
    }
}
