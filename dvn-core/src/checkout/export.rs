use super::exists;
use crate::{Error, Repo, Result, format::*, paths, sink::Steady};
use std::{
    fs::{self, File},
    path::{Component, Path},
};

// Publish the verified sibling without ever replacing a concurrently created name.
#[cfg(windows)]
fn install_export(tmp: &Path, destination: &Path) -> std::io::Result<()> {
    rename_entry(tmp, destination, false)
}

#[cfg(not(windows))]
fn install_export(tmp: &Path, destination: &Path) -> std::io::Result<()> {
    fs::hard_link(tmp, destination)?;
    fs::remove_file(tmp)
}
pub(super) fn prepare_parents(root: &Path, path: &str) -> Result<()> {
    paths::outside_git(path)?;
    paths::inspect(root, path)?;
    let mut parent = root.to_path_buf();
    for c in Path::new(path).parent().unwrap().components() {
        let next = parent.join(c);
        if !next.try_exists()? {
            fs::create_dir(&next)?;
            sync_dir(&parent)?
        }
        parent = next;
    }
    paths::inspect(root, path)?;
    Ok(())
}

impl Repo {
    /// Write files of a commit into a folder, each at its path there: those that are
    /// selected, or all of them. Nothing is replaced. If one of the places is taken, or a
    /// content is not here, nothing is written. Returns the number of files and their bytes.
    pub fn export_into(&self, rev: &str, selected: &[String], dest: &Path) -> Result<(u64, u64)> {
        if dest.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(
                Error::invalid("the destination cannot contain ..").named("unsupported-path")
            );
        }
        let full = std::path::absolute(dest)?;
        let there = full.ancestors().find(|dir| dir.exists());
        let there = there.map(|dir| dir.canonicalize()).transpose()?;
        if let Some(there) = &there
            && there.starts_with(self.db.canonicalize()?)
        {
            return Err(
                Error::invalid("the destination cannot be inside .dvn").named("unsupported-path")
            );
        }
        let version = self.version(rev)?;
        let chosen: Vec<&String> = match selected {
            [] => version.tree.keys().collect(),
            _ => selected.iter().collect(),
        };
        let mut bytes = 0;
        for path in &chosen {
            let id = version.tree.get(*path);
            let id = *id.ok_or_else(|| self.no_file(rev, path))?;
            if version.lacks(Some(id)) {
                return Err(self.lacking(Some(id), path, rev));
            }
            bytes += version.bytes(self, path, id)?;
            let to = dest.join(path);
            match fs::symlink_metadata(&to) {
                Ok(_) => return Err(exists(&to)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        if let Some(there) = &there {
            crate::space::check(there, bytes)?
        }
        for path in &chosen {
            let to = dest.join(path);
            if let Some(folder) = to.parent() {
                fs::create_dir_all(folder)?
            }
            self.export(rev, path, &to)?;
        }
        Ok((chosen.len() as u64, bytes))
    }
    /// Write one file of a commit to a new place. Returns its size.
    pub fn export(&self, rev: &str, p: &str, dest: &Path) -> Result<u64> {
        if dest.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(
                Error::invalid("the destination cannot contain ..").named("unsupported-path")
            );
        }
        #[cfg(windows)]
        if dest.components().any(|c|matches!(c, Component::Prefix(prefix) if !matches!(prefix.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::UNC(_, _)))) {
            return Err(Error::invalid("the destination is a device").named("unsupported-path"));
        }
        let key = self.file_in(rev, p)?;
        let full = std::path::absolute(dest)?;
        let portable = |path: &Path| -> Result<()> {
            for c in path.components() {
                match c {
                    Component::Normal(name) => {
                        paths::component(name.to_str().ok_or_else(|| {
                            Error::invalid("the destination is not UTF-8").named("unsupported-path")
                        })?)?
                    }
                    Component::ParentDir => {
                        return Err(Error::invalid("the destination cannot contain ..")
                            .named("unsupported-path"));
                    }
                    _ => {}
                }
            }
            Ok(())
        };
        portable(&full)?;
        let (Some(parent), Some(name)) = (full.parent(), full.file_name()) else {
            return Err(
                Error::invalid("the destination needs a file name").named("unsupported-path")
            );
        };
        // Links to the folder are followed, since a person gave this name: /tmp is one on macOS.
        // From here on only the real folder counts.
        let parent = parent.canonicalize()?;
        portable(&parent)?;
        let full = parent.join(name);
        if parent.starts_with(self.db.canonicalize()?) {
            return Err(
                Error::invalid("the destination cannot be inside .dvn").named("unsupported-path")
            );
        }
        // A link counts as a file that is there, also if it leads nowhere.
        match fs::symlink_metadata(&full) {
            Ok(_) => return Err(exists(dest)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let size = self.file_size(key)?;
        crate::space::check(&parent, size)?;
        let tmp = parent.join(format!(".dvn-export-{}", unique()));
        let mut f = Steady::new(File::create_new(&tmp)?, &tmp);
        let result = (|| {
            self.restore(&self.store()?, key, self.shares().both(), None, &mut f)?;
            f.finish()?.sync_all()?;
            install_export(&tmp, &full).map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    exists(dest)
                } else {
                    Error::unsupported(format!("publishing verified export: {e}"))
                }
            })?;
            sync_dir(&parent)
        })();
        if tmp.try_exists()? {
            fs::remove_file(tmp)?;
        }
        result.map(|()| size)
    }
}
