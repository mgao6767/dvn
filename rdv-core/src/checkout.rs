use crate::{
    Error, FileState, Profile, Recovery, Repo, Restored, Result, bad,
    format::*,
    model::*,
    pack::Store,
    pages::{Cursor, Loaded, ahead},
    paths, scan,
    sink::Steady,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Write,
    path::{Component, Path, PathBuf},
};
/// Beside the files of a checkout whose repository is outside the working folder: which
/// folder that is, since nothing else ties them together.
pub(crate) const FOLDER: &str = "folder";
fn text(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        Error::invalid("the name of the working folder is not UTF-8").named("unsupported-path")
    })
}
struct Change {
    path: String,
    old: Option<Id>,
    new: Option<Id>,
    local_stage: bool,
}
struct Plan {
    old: Id,
    new: Id,
    dir: String,
    changes: Vec<Change>,
}
impl Plan {
    fn stage(&self, repo: &Repo, n: usize) -> PathBuf {
        let c = &self.changes[n];
        if c.local_stage {
            repo.root
                .join(&c.path)
                .parent()
                .unwrap()
                .join(format!(".rdv-{}-{n}", self.dir))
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
    fn load(db: &Path) -> Result<Self> {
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
fn prepare_parents(root: &Path, path: &str) -> Result<()> {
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
fn file_size(dir: &Path, profile: Profile, key: Id, loaded: Option<&Loaded>) -> Result<u64> {
    Ok(Cursor::open_loaded(dir, profile, key, loaded)?.size)
}
fn exists(dest: &Path) -> Error {
    let dest = dest.display().to_string();
    Error::conflict(format!(
        "{dest} exists already, and rdv does not replace it"
    ))
    .named("destination-exists")
    .about(dest)
}
impl Repo {
    pub(crate) fn file_size(&self, key: Id) -> Result<u64> {
        file_size(&self.db.join("manifests"), self.profile, key, None)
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
        let tree = self.tree(Some(self.resolve(rev)?))?;
        let key = *tree.get(p).ok_or_else(|| self.no_file(rev, p))?;
        let full = std::path::absolute(dest)?;
        let mut walk = PathBuf::new();
        for c in full.components() {
            walk.push(c);
            match c {
                Component::Normal(name) => {
                    paths::component(name.to_str().ok_or_else(|| {
                        Error::invalid("the destination is not UTF-8").named("unsupported-path")
                    })?)?;
                    if let Ok(m) = fs::symlink_metadata(&walk)
                        && paths::link(&m)
                    {
                        return Err(Error::conflict("the destination is behind a link")
                            .named("unsupported-path"));
                    }
                }
                Component::ParentDir => {
                    return Err(Error::invalid("the destination cannot contain ..")
                        .named("unsupported-path"));
                }
                _ => {}
            }
        }
        let parent = full
            .parent()
            .ok_or_else(|| {
                Error::invalid("the destination needs a file name").named("unsupported-path")
            })?
            .canonicalize()?;
        if parent.starts_with(self.db.canonicalize()?) {
            return Err(
                Error::invalid("the destination cannot be inside .rdv").named("unsupported-path")
            );
        }
        if full.try_exists()? {
            return Err(exists(dest));
        }
        let size = self.file_size(key)?;
        crate::space::check(&parent, size)?;
        let tmp = parent.join(format!(".rdv-export-{}", unique()));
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
    pub fn checkout(&mut self, rev: &str, selected: &[String], force: bool) -> Result<Restored> {
        self.mutation()?;
        let from = self.resolve(rev)?;
        let tree = self.tree(Some(from))?;
        for p in selected {
            let known = tree.contains_key(p) || self.state.tracked.contains_key(p);
            if !known && !self.tree(self.state.tip)?.contains_key(p) {
                return Err(self.no_file(rev, p));
            }
        }
        let files = self.install(tree, selected, force, Err(rev))?;
        Ok(Restored {
            from: hex(&from),
            commit: None,
            files,
        })
    }
    pub fn revert(&mut self, rev: &str) -> Result<Restored> {
        self.mutation()?;
        if rev != "HEAD" {
            return Err(Error::invalid("only the latest commit can be reverted")
                .next("undo the latest commit", "rdv revert HEAD"));
        }
        let c = self.commit_obj(self.resolve("HEAD")?)?;
        let parent = c.parent.ok_or_else(|| {
            Error::invalid("the first commit has nothing before it to go back to")
                .named("unknown-revision")
        })?;
        let tree_id = self.commit_obj(parent)?.tree;
        let tree = load_tree(&self.db.join("manifests"), tree_id)?;
        let files = self.install(tree, &[], false, Ok(tree_id))?;
        Ok(Restored {
            from: hex(&parent),
            commit: self.state.tip.map(|tip| hex(&tip)),
            files,
        })
    }
    /// The error for a file whose content would be lost. `rev` is what was to be checked
    /// out, if this is no revert.
    fn pending(&self, p: &str, missing: bool, rev: Option<&str>) -> Error {
        let word = crate::word(p);
        let force = |rev| format!("rdv checkout --force {rev} -- {word}");
        let e = |what: String| Error::conflict(what).named("pending-changes").about(p);
        if missing {
            let e = e(format!("{p} is tracked, and it is missing"));
            let e = match rev {
                Some(rev) => e.next("put it back", force(rev)),
                None => e.next("put it back", force("HEAD")),
            };
            return e.next("leave it out", format!("rdv rm --cached -- {word}"));
        }
        let e = e(format!("{p} has changes that are not committed"))
            .next("keep them", "rdv commit -m \"...\"");
        match rev {
            Some(rev) => e.next("destroy them", force(rev)),
            None => e,
        }
    }
    fn install(
        &mut self,
        target: Tree,
        selected: &[String],
        force: bool,
        // The tree of the new commit of a revert, or else the name of the revision.
        revert: std::result::Result<Id, &str>,
    ) -> Result<Vec<(String, FileState)>> {
        let head = self.tree(self.state.tip)?;
        let mut state = self.state.clone();
        let mut changes = Vec::new();
        let db_device = crate::space::device(&self.db)?;
        let mut space: BTreeMap<u64, (PathBuf, u64)> = BTreeMap::new();
        let names: BTreeSet<&String> = if selected.is_empty() {
            head.keys()
                .chain(target.keys())
                .chain(state.tracked.keys())
                .collect()
        } else {
            selected.iter().collect()
        };
        let names: Vec<String> = names.into_iter().cloned().collect();
        paths::names(names.iter())?;
        let files: Vec<_> = names
            .iter()
            .map(|p| (p.as_str(), head.get(p).copied()))
            .collect();
        let found = self.working_ids(&files);
        for (p, actual) in names.iter().cloned().zip(found) {
            let tracked = self.state.tracked.contains_key(&p);
            let base = head.get(&p).copied();
            let new = target.get(&p).copied();
            if !tracked && base.is_none() && new.is_none() {
                let e = Error::invalid(format!("neither this version nor the last has a file {p}"));
                return Err(e
                    .named("unknown-path")
                    .next("list the files", "rdv status --json")
                    .about(p));
            }
            let actual = actual?;
            if !tracked && new.is_some() && actual.is_some() {
                return Err(Error::conflict(format!(
                    "{p} is not tracked, and it would be replaced"
                ))
                .named("destination-exists")
                .next("track it", format!("rdv add -- {}", crate::word(&p)))
                .about(p));
            }
            if !force && (tracked != base.is_some() || tracked && actual != base) {
                return Err(self.pending(&p, tracked && actual.is_none(), revert.err()));
            }
            if new.is_some() {
                state.tracked.insert(p.clone(), None);
            } else {
                state.tracked.remove(&p);
            }
            if actual != new && (tracked || new.is_some()) {
                let work = self.root.join(&p);
                let mut parent = work.parent().unwrap();
                while !parent.try_exists()? {
                    parent = parent
                        .parent()
                        .ok_or_else(|| Error::conflict("missing repository root"))?
                }
                let device = crate::space::device(parent)?;
                let local_stage = device != db_device;
                if let Some(id) = new {
                    let volume = space
                        .entry(device)
                        .or_insert_with(|| (parent.to_owned(), 0));
                    volume.1 = volume
                        .1
                        .checked_add(self.file_size(id)?)
                        .ok_or_else(|| bad("restore byte count overflow"))?;
                }
                changes.push(Change {
                    path: p,
                    old: actual,
                    new,
                    local_stage,
                });
            }
        }
        paths::names(state.tracked.keys())?;
        for (dir, needed) in space.values() {
            crate::space::check(dir, *needed)?;
        }
        if let Ok(tree) = revert {
            state.tip =
                Some(self.new_commit(tree, &format!("Revert {}", hex(&self.resolve("HEAD")?)))?)
        }
        let store = self.store()?;
        let name = format!("txn-{}", unique());
        let dir = self.db.join("transactions").join(&name);
        let key = self.stage_state(&mut state)?;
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
        publish(&self.db.join("transactions/active"), &plan.bytes()?)?;
        stop("plan");
        let staged = self.stage(&store, &plan);
        if let Err(error) = staged {
            self.recover()?;
            return Err(error);
        }
        // From here on, stopping halfway would help nobody.
        let installed = crate::watch::within(None, || {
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
            self.switch(key, state)
        });
        // Reopen HEAD during recovery if its rename succeeded but directory sync failed.
        if let Err(e) = installed {
            return Err(e
                .told(|e| format!("{e}. The checkout is not finished"))
                .next("undo or finish it", "rdv recover"));
        }
        self.recover().map_err(|e| {
            e.told(|e| format!("the files are restored, but cleaning up failed: {e}"))
        })?;
        let state = |c: &Change| match (c.old, c.new) {
            (_, None) => FileState::Removed,
            (None, _) => FileState::Added,
            _ => FileState::Modified,
        };
        let files = plan.changes.iter().map(|c| (c.path.clone(), state(c)));
        Ok(files.collect())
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
            .next("then put it back", "rdv recover")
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OpenOptions;
    #[test]
    fn a_checkout_is_undone_only_in_its_own_folder() {
        let dir = std::env::temp_dir().join(format!("rdv-apart-{}", unique()));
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
