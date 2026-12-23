use crate::{
    Error, Profile, Repo, Result, bad,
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
impl Repo {
    fn file_size(&self, key: Id) -> Result<u64> {
        file_size(&self.db.join("manifests"), self.profile, key, None)
    }
    pub fn export(&self, rev: &str, p: &str, dest: &Path) -> Result<()> {
        if dest.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(Error::invalid("parent traversal in export path"));
        }
        #[cfg(windows)]
        if dest.components().any(|c|matches!(c, Component::Prefix(prefix) if !matches!(prefix.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::UNC(_, _)))) {
            return Err(Error::invalid("unsupported Windows device path"));
        }
        let tree = self.tree(Some(self.resolve(rev)?))?;
        let key = *tree
            .get(p)
            .ok_or_else(|| Error::invalid(format!("path absent in {rev}: {p}")))?;
        let full = std::path::absolute(dest)?;
        let mut walk = PathBuf::new();
        for c in full.components() {
            walk.push(c);
            match c {
                Component::Normal(name) => {
                    paths::component(
                        name.to_str()
                            .ok_or_else(|| Error::invalid("non-UTF-8 export path"))?,
                    )?;
                    if let Ok(m) = fs::symlink_metadata(&walk)
                        && paths::link(&m)
                    {
                        return Err(Error::conflict("linked export location"));
                    }
                }
                Component::ParentDir => {
                    return Err(Error::invalid("parent traversal in export path"));
                }
                _ => {}
            }
        }
        let parent = full
            .parent()
            .ok_or_else(|| Error::invalid("export needs a filename"))?
            .canonicalize()?;
        if parent.starts_with(self.db.canonicalize()?) {
            return Err(Error::invalid("cannot export inside .rdv"));
        }
        if full.try_exists()? {
            return Err(Error::conflict("export destination already exists"));
        }
        crate::space::check(&parent, self.file_size(key)?)?;
        let tmp = parent.join(format!(".rdv-export-{}", unique()));
        let mut f = Steady::new(File::create_new(&tmp)?, &tmp);
        let result = (|| {
            self.restore(&self.store()?, key, self.shares().both(), None, &mut f)?;
            f.finish()?.sync_all()?;
            install_export(&tmp, &full).map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    Error::conflict("export destination already exists")
                } else {
                    Error::unsupported(format!("publishing verified export: {e}"))
                }
            })?;
            sync_dir(&parent)
        })();
        if tmp.try_exists()? {
            fs::remove_file(tmp)?;
        }
        result
    }
    pub fn checkout(&mut self, rev: &str, selected: &[String], force: bool) -> Result<()> {
        self.mutation()?;
        let tree = self.tree(Some(self.resolve(rev)?))?;
        self.install(tree, selected, force, None)
    }
    pub fn revert(&mut self, rev: &str) -> Result<()> {
        self.mutation()?;
        if rev != "HEAD" {
            return Err(Error::invalid("only revert HEAD is supported"));
        }
        let c = self.commit_obj(self.resolve("HEAD")?)?;
        let parent = c
            .parent
            .ok_or_else(|| Error::invalid("first commit has no parent"))?;
        let tree_id = self.commit_obj(parent)?.tree;
        let tree = load_tree(&self.db.join("manifests"), tree_id)?;
        self.install(tree, &[], false, Some(tree_id))
    }
    fn install(
        &mut self,
        target: Tree,
        selected: &[String],
        force: bool,
        revert: Option<Id>,
    ) -> Result<()> {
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
                return Err(Error::invalid(format!("unknown path: {p}")));
            }
            let actual = actual?;
            if !tracked && new.is_some() && actual.is_some() {
                return Err(Error::conflict(format!("untracked collision: {p}")));
            }
            if !force && (tracked != base.is_some() || tracked && actual != base) {
                return Err(Error::conflict(format!(
                    "pending change: {p} (use --force to discard)"
                )));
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
        if let Some(tree) = revert {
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
        let installed = (|| {
            for (n, c) in plan.changes.iter().enumerate() {
                prepare_parents(&self.root, &c.path)?;
                if self.working_id(&c.path, None)? != c.old {
                    return Err(Error::conflict(format!(
                        "worktree changed during checkout: {}",
                        c.path
                    )));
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
        })();
        // Reopen HEAD during recovery if its rename succeeded but directory sync failed.
        if let Err(e) = installed {
            return Err(Error {
                code: e.code,
                message: format!("{e}. Checkout journal retained. Run rdv recover."),
            });
        }
        self.recover().map_err(|e| Error {
            code: e.code,
            message: format!("checkout published, cleanup pending: {e}"),
        })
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
    pub(crate) fn recover(&self) -> Result<()> {
        let active = self.db.join("transactions/active");
        if !active.try_exists()? {
            return Ok(());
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
        let conflict = |p: &str, stage: &Path| {
            Error::conflict(format!(
                "checkout recovery needs attention for {p}. Move the working file to a new name and run rdv recover to put the original back. Its backup is in {}",
                stage.display()
            ))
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
        fs::remove_dir(dir)?;
        Ok(())
    }
}
