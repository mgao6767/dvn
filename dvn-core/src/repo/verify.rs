use super::Repo;
use crate::{
    Damage, Damaged, Error, Result, Verified,
    format::*,
    model::*,
    pack::{Check, Store, Tables},
    pages::{self, Profile},
    paths, scan,
    table::layout::Layout,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
};

impl Repo {
    /// Before giving up a working or staged copy, make sure the stored one can
    /// be read. A matching file ID alone says nothing about damage to a pack.
    pub(crate) fn check_saved<'a>(
        &self,
        store: &Store,
        files: impl Iterator<Item = (&'a str, Id)>,
    ) -> Result<()> {
        // The store starts with the packs of the current state. A commit
        // or a stash may have appended packs it has already checked.
        let mut used = vec![Vec::new(); self.state.packs.len()];
        let dir = self.db.join("manifests");
        let (recent, limits) = store.shared(self.shares().both());
        let failed = |path: &str, e: Error| {
            if e.path.is_some() || e.kind() == crate::ErrorKind::Cancelled {
                return e;
            }
            e.told(|why| format!("the stored copy of {path} cannot be read: {why}"))
                .about(path)
        };
        let mut checked = BTreeSet::new();
        let mut files = files.filter(|(_, id)| checked.insert(*id)).peekable();
        while files.peek().is_some() {
            let group: Vec<_> = files.by_ref().take(pages::AHEAD).collect();
            let ids: Vec<_> = group.iter().map(|&(_, id)| id).collect();
            let loaded = pages::ahead(&dir, self.profile, &ids, self.limits.ahead());
            crate::parallel::ordered(
                limits,
                |(_, check): &(&str, Check)| check.cost(store),
                |(path, check)| check.run(store, &recent).map_err(|e| failed(path, e)),
                |()| Ok(()),
                |push| {
                    for (path, file) in group {
                        let chunk = |id, n| {
                            if let Some(check) = store.first_use(id, n, &mut used)? {
                                push((path, check))?;
                            }
                            Ok(())
                        };
                        pages::visit(&dir, self.profile, file, Some(&loaded), |_| {}, chunk)
                            .map_err(|e| failed(path, e))?;
                    }
                    Ok(())
                },
            )?;
        }
        Ok(())
    }
    /// Stream validated chunks of a historical file to the caller's writer.
    /// A failing writer may already have received a prefix of the file.
    pub fn write_revision_file(&self, rev: &str, path: &str, out: impl Write) -> Result<()> {
        paths::key(path)?;
        let key = self.file_in(rev, path)?;
        self.restore(&self.store()?, key, self.shares().both(), None, out)
    }
    /// Read and check every stored byte.
    pub fn verify(&self) -> Result<Verified> {
        Ok(self.verify_store(&self.checked_store()?)?.0)
    }
    pub(crate) fn checked_store(&self) -> Result<Store> {
        if self.profile == Profile::Fixed {
            for &file in &self.forgotten {
                crate::identity::recorded(self, file)?;
            }
        }
        self.store()
    }
    /// Restore damaged records from matching chunks in working files. Only an
    /// exact repair is installed. Neither the index nor any working file changes.
    pub fn repair(&mut self) -> Result<Verified> {
        self.worktree()?;
        self.repair_with(None)
    }
    pub(crate) fn repair_with(&mut self, address: Option<&str>) -> Result<Verified> {
        self.mutation()?;
        let store = self.checked_store()?;
        let failure = match self.verify_store(&store) {
            Ok((verified, _)) => return Ok(verified),
            Err(e) if e.kind() == crate::ErrorKind::Integrity => e,
            Err(e) => return Err(e),
        };
        let mut chunks = BTreeMap::new();
        let damage = self.damage_in(&store, &mut chunks)?;
        if damage.history.is_some() || !damage.commits.is_empty() {
            return Err(failure);
        }
        chunks.retain(|_, sound| !*sound);
        if chunks.is_empty() {
            return Err(failure);
        }
        let mut repairs = crate::pack::Repairs::default();
        if !self.bare() {
            self.working_repairs(&store, damage, &mut chunks, &mut repairs)?;
        }
        if let Some(address) = address
            && !chunks.is_empty()
        {
            self.remote_repairs(address, &store, chunks.into_keys().collect(), &mut repairs)?;
        }
        repairs.install(store, |trial| self.verify_store(trial).map(drop))?;
        self.verify()
    }
    fn working_repairs(
        &self,
        store: &Store,
        damage: Damage,
        chunks: &mut BTreeMap<(Id, u32), bool>,
        repairs: &mut crate::pack::Repairs,
    ) -> Result<()> {
        let tmp = self.db.join("tmp");
        let names: BTreeSet<_> = damage.files.into_iter().map(|f| f.path).collect();
        for path in names {
            if chunks.is_empty() {
                break;
            }
            if paths::inspect(&self.root, &path)?.is_none() {
                continue;
            }
            let mut file = open_record(&self.root.join(path))?;
            let size = file.metadata()?.len();
            let layout = if self.dense && size >= scan::SMALL {
                let layout = Layout::read(size, |bytes, at| read_at(&file, bytes, at));
                // On Windows a positional read also moves the file cursor.
                std::io::Seek::rewind(&mut file)?;
                layout
            } else {
                None
            };
            let mut offset = 0;
            scan::stream(file, self.profile, |key, bytes| {
                crate::watch::read(bytes.len())?;
                let chunk = (key, bytes.len() as u32);
                if chunks.contains_key(&chunk)
                    && repairs.supply(store, &tmp, key, bytes, || {
                        Tables::shape(layout.as_ref(), offset, bytes)
                    })?
                {
                    chunks.remove(&chunk);
                }
                offset += bytes.len() as u64;
                Ok(())
            })?;
        }
        Ok(())
    }
    /// Find every version of a file that cannot be restored, after `verify` failed.
    pub fn damage(&self) -> Result<Damage> {
        self.damage_in(&self.store()?, &mut BTreeMap::new())
    }
    fn damage_in(&self, store: &Store, chunks: &mut BTreeMap<(Id, u32), bool>) -> Result<Damage> {
        let manifests = self.db.join("manifests");
        let mut damage = Damage::default();
        let mut files: BTreeMap<Id, bool> = BTreeMap::new();
        let mut known = BTreeSet::new();
        let mut inspect = |path: String, file: Id, commit: Option<Id>| -> Result<()> {
            if self.forgotten.contains(&file) {
                return Ok(());
            }
            let sound = match files.get(&file) {
                Some(sound) => *sound,
                None => {
                    let sound = self.sound(store, file, chunks)?;
                    files.insert(file, sound);
                    sound
                }
            };
            if !sound && known.insert((path.clone(), file)) {
                damage.files.push(Damaged {
                    path,
                    commit: commit.map_or_else(|| crate::index::INDEX.into(), |id| hex(&id)),
                });
            }
            Ok(())
        };
        let (mut open, mut met) = (self.kept_starts()?, BTreeSet::new());
        open.reverse();
        while let Some(id) = open.pop() {
            if !met.insert(id) {
                continue;
            }
            let Ok(commit) = self.commit_obj(id) else {
                damage.history.get_or_insert(hex(&id));
                continue;
            };
            open.extend(commit.parents());
            let Ok(tree) = load_tree(&manifests, commit.tree) else {
                damage.commits.push(hex(&id));
                continue;
            };
            for (path, file) in tree {
                inspect(path, file, Some(id))?;
            }
        }
        // Prefer a commit when the same version is also staged.
        for (path, &file) in &self.state.staged {
            inspect(path.clone(), file, None)?;
        }
        Ok(damage)
    }
    /// Whether all chunks of a file can be read. `known` are those that were tried.
    fn sound(
        &self,
        store: &Store,
        file: Id,
        known: &mut BTreeMap<(Id, u32), bool>,
    ) -> Result<bool> {
        let Ok(manifest) = self.manifest(file) else {
            return Ok(false);
        };
        let new: BTreeSet<_> = manifest
            .chunks
            .iter()
            .filter(|chunk| !known.contains_key(*chunk))
            .copied()
            .collect();
        crate::parallel::ordered(
            self.shares().both(),
            |&(_, n)| store.cost(n as usize),
            |(id, n)| match store.read_near(id, n, &Default::default()) {
                Err(e) if e.kind() == crate::ErrorKind::Cancelled => Err(e),
                read => Ok(((id, n), read.is_ok())),
            },
            |(chunk, sound)| {
                known.insert(chunk, sound);
                Ok(())
            },
            |push| new.into_iter().try_for_each(push),
        )?;
        Ok(manifest.chunks.iter().all(|chunk| known[chunk]))
    }
    pub(crate) fn verify_store(&self, store: &Store) -> Result<(Verified, crate::pack::Live)> {
        self.verify_files(store, &mut self.reachable(None)?)
    }
    pub(crate) fn verify_files(
        &self,
        store: &Store,
        objects: &mut crate::maintenance::Reachable,
    ) -> Result<(Verified, crate::pack::Live)> {
        store.verify_physical()?;
        let (recent, limits) = store.shared(self.shares().both());
        let marks = std::cell::RefCell::new(store.verification_map());
        // The chunks that files are made of. The others that are read are what they build on.
        let mut direct = store.verification_map();
        let manifests = self.db.join("manifests");
        for group in objects.files.chunks(pages::AHEAD) {
            let loaded = pages::ahead(&manifests, self.profile, group, self.limits.ahead());
            crate::parallel::ordered(
                limits,
                |check: &Check| check.cost(store),
                |check| check.verify(store, &recent),
                |seen| {
                    for (segment, position) in seen {
                        marks.borrow_mut()[segment][(position / 64) as usize] |=
                            1u64 << (position % 64);
                    }
                    Ok(())
                },
                |push| {
                    let mut check = |b, n| {
                        let pending = store.unverified(b, n, &marks.borrow(), &mut direct)?;
                        if let Some(check) = pending {
                            push(check)?;
                        }
                        Ok(())
                    };
                    for &f in group {
                        let loaded = Some(&loaded);
                        pages::visit(
                            &manifests,
                            self.profile,
                            f,
                            loaded,
                            |page| {
                                objects.manifests.insert(page);
                            },
                            &mut check,
                        )?;
                    }
                    Ok(())
                },
            )?;
        }
        let marks = marks.into_inner();
        let chunks: u64 = marks
            .iter()
            .flatten()
            .map(|w| u64::from(w.count_ones()))
            .sum();
        Ok((
            Verified {
                commits: objects.commits.len() as u64,
                files: objects.files.len() as u64,
                chunks,
                forgotten: objects.forgotten,
            },
            crate::pack::Live {
                orphans: marks != direct,
                direct,
            },
        ))
    }
}
