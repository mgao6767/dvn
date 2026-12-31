//! Create the on-disk layout and retain the lock for a new clone.
use super::{OpenOptions, Repo};
use crate::{
    Error, Limits, Result,
    format::*,
    model::State,
    pages::{Level, Profile},
    paths,
};
use std::{
    fs::{self, File},
    path::Path,
};

/// Both are full names.
pub(super) fn separate(work: &Path, store: &Path) -> Result<()> {
    if store.starts_with(work) || work.starts_with(store) {
        return Err(Error::invalid(
            "the folder for the history has to be outside the working folder, and not around it",
        )
        .named("unsupported-path"));
    }
    Ok(())
}
pub(super) const DIRS: [&str; 6] = [
    "commits",
    "manifests",
    "states",
    "packs",
    "tmp",
    "transactions",
];

/// An empty clone can be discarded only while it has exactly its
/// original layout. Leave unfamiliar files and partial transfers in place.
fn only_entries(dir: &Path, names: &[&str]) -> Result<bool> {
    let metadata = fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || paths::link(&metadata) {
        return Ok(false);
    }
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if !name.to_str().is_some_and(|s| names.contains(&s)) {
            return Ok(false);
        }
    }
    Ok(true)
}

impl Repo {
    pub fn init(cwd: &Path) -> Result<()> {
        Self::init_with_profile(cwd, Profile::Gear)
    }
    pub fn init_with_profile(cwd: &Path, profile: Profile) -> Result<()> {
        Self::init_with_storage(cwd, profile, true)
    }
    pub fn init_with_storage(cwd: &Path, profile: Profile, compact: bool) -> Result<()> {
        if Self::worktree_exists(cwd)? {
            let repo = Self::open(cwd, false)?;
            if !repo.bare() && repo.profile == profile && repo.compact == compact {
                return Ok(());
            }
            return Err(
                Error::conflict("the existing repository uses different storage settings")
                    .named("destination-exists"),
            );
        }
        Self::create(&cwd.join(".dvn"), profile, compact, false).map(drop)
    }

    fn worktree_exists(cwd: &Path) -> Result<bool> {
        if let Some(root) = paths::existing_repo(cwd)?
            && !paths::elsewhere(cwd, &root)
        {
            if root == cwd {
                return Ok(true);
            }
            return Err(Error::conflict("this folder is in a repository already")
                .named("destination-exists"));
        }
        // A new history beside the one that rdv kept would hide it.
        if let Some(earlier) = paths::earlier(cwd) {
            return Err(earlier);
        }
        Ok(false)
    }

    /// Keep the new repository locked from the first write through
    /// transfer and checkout. Another writer must not get a turn in between.
    pub(crate) fn create_clone(
        root: &Path,
        profile: Profile,
        compact: bool,
        bare: bool,
        limits: Limits,
    ) -> Result<Self> {
        let limits = limits.check()?;
        let db = if bare {
            root.to_path_buf()
        } else {
            if Self::worktree_exists(root)? {
                return Err(Error::conflict("this folder is in a repository already")
                    .named("destination-exists"));
            }
            root.join(".dvn")
        };
        let lock = Self::create(&db, profile, compact, bare)?;
        stop("clone-created");
        let options = OpenOptions {
            writable: true,
            limits,
            ..OpenOptions::default()
        };
        Self::open_locked(root.to_path_buf(), db, false, bare, &options, lock)
    }

    /// The directories may already be gone on the second check. Every
    /// remaining file must still match the one initialization wrote.
    fn has_clone_metadata(&self, initial: Id, named: Id) -> Result<bool> {
        self.check_ownership()?;
        let db = &self.db;
        let files = ["FORMAT", "HEAD", ".gitignore", "lock"];
        let header = self
            .profile
            .header(self.compact, *self.level.lock().unwrap());
        let states = db.join("states");
        if !only_entries(db, &[&DIRS[..], &files].concat())?
            || !only_entries(&states, &[&hex(&initial), &hex(&named)])?
            || self.lock_file.metadata()?.len() != 0
            || read_small(&db.join(".gitignore"))? != b"*\n"
            || read_small(&db.join("FORMAT"))? != header
        {
            return Ok(false);
        }
        for id in [initial, named] {
            get(&states, b'S', id)?;
        }
        Ok(true)
    }

    /// A matching HEAD alone cannot prove ownership. Keep the writer
    /// lock until all the files created by initialization are gone.
    pub(crate) fn discard_empty_clone(self, initial: Id, named: Id) -> Result<()> {
        if self.bare() || self.state_id != named || !self.has_clone_metadata(initial, named)? {
            return Ok(());
        }
        let db = &self.db;
        let empty = DIRS.into_iter().filter(|dir| *dir != "states");
        for dir in empty.clone() {
            if !only_entries(&db.join(dir), &[])? {
                return Ok(());
            }
        }
        // Remove only directories that an opener can recreate. If a
        // late file blocks removal, the repository remains usable.
        stop("clone-discard");
        self.check_ownership()?;
        for dir in empty {
            fs::remove_dir(db.join(dir))?;
        }
        if !self.has_clone_metadata(initial, named)? {
            return Ok(());
        }
        // Retire the header before the state it promises. Never recurse.
        fs::remove_file(db.join("FORMAT"))?;
        fs::remove_file(db.join("HEAD"))?;
        let states = db.join("states");
        for id in [initial, named] {
            fs::remove_file(states.join(hex(&id)))?;
        }
        fs::remove_dir(states)?;
        fs::remove_file(db.join(".gitignore"))?;
        fs::remove_file(db.join("lock"))?;
        drop(self.lock_file);
        fs::remove_dir(db)?;
        Ok(())
    }

    /// Make the folder `dir` a repository without working files, which others push to
    /// and clone. The folder is new or empty.
    pub fn init_bare(dir: &Path, profile: Profile, compact: bool) -> Result<()> {
        let dir = std::path::absolute(dir)?;
        if let Some(parent) = dir.parent() {
            fs::create_dir_all(parent)?
        }
        Self::create(&dir, profile, compact, true).map(drop)
    }
    /// Keep the history of the folder `work` in the new folder `store`, which is neither
    /// inside `work` nor around it. Nothing is written to `work`. To open it, name both in
    /// [`OpenOptions`]. The repository does not record where `work` is, so that can be moved.
    pub fn init_apart(work: &Path, store: &Path, profile: Profile, compact: bool) -> Result<()> {
        let unnamed =
            || Error::invalid("the folder for the history needs a name").named("unsupported-path");
        let work = work.canonicalize()?;
        let store = std::path::absolute(store)?;
        let name = store.file_name().ok_or_else(unnamed)?;
        let parent = store.parent().ok_or_else(unnamed)?;
        // Look where it would be before any folder is made.
        let mut there = parent;
        while !there.try_exists()? {
            there = there.parent().ok_or_else(unnamed)?
        }
        let rest = store.strip_prefix(there).map_err(|_| unnamed())?;
        if rest.components().any(|c| c.as_os_str() == "..") {
            return Err(unnamed());
        }
        separate(&work, &there.canonicalize()?.join(rest))?;
        fs::create_dir_all(parent)?;
        Self::create(&parent.join(name), profile, compact, false).map(drop)
    }
    fn create(db: &Path, profile: Profile, compact: bool, bare: bool) -> Result<File> {
        let exists = || {
            let db = db.display().to_string();
            let what = match bare {
                true => "exists already and is not empty",
                false => "exists already",
            };
            Error::conflict(format!("{db} {what}"))
                .named("destination-exists")
                .about(db)
        };
        match fs::create_dir(db) {
            Ok(()) => {}
            // A bare repository may take a folder that is there and empty.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let m = fs::symlink_metadata(db)?;
                if !bare || !m.is_dir() || paths::link(&m) || fs::read_dir(db)?.next().is_some() {
                    return Err(exists());
                }
            }
            Err(e) => return Err(e.into()),
        }
        let lock = File::create_new(db.join("lock"))?;
        lock.lock()?;
        for dir in DIRS {
            fs::create_dir(db.join(dir))?
        }
        let mut state = State::default();
        state.settings.bare = bare;
        let key = put(&db.join("states"), b'S', &state.encode()?)?;
        publish(&db.join("HEAD"), hex(&key).as_bytes())?;
        // Data in a folder that Git tracks is not to end up in Git through the back door.
        synced_new(&db.join(".gitignore"), b"*\n")?;
        // That it is bare is said in a part of the state, which the header has to allow.
        let level = match bare {
            true => Level::Names,
            false => Level::Notes,
        };
        synced_new(&db.join("FORMAT"), &profile.header(compact, level))?;
        sync_dir(db)?;
        if let Some(parent) = db.parent() {
            sync_dir(parent)?;
        }
        Ok(lock)
    }
}
