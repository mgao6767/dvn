use crate::{
    Reclaimed, Repo, Result,
    format::*,
    history::{Cache, Trees},
};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};
fn generated_name(s: &str) -> bool {
    let mut pieces = s.split('-');
    (0..3).all(|_| {
        pieces
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    }) && pieces.next().is_none()
}
fn pack_id(s: &str) -> Option<Id> {
    s.strip_suffix(".pack")
        .or_else(|| s.strip_suffix(".idx"))
        .and_then(|v| parse(v).ok())
}
fn repair_file(name: &str) -> bool {
    pack_id(name).is_some()
}

fn incoming_file(name: &str) -> bool {
    parse(name).is_ok()
}

fn staged_file(entry: &fs::DirEntry, disposable: fn(&str) -> bool) -> std::io::Result<Option<u64>> {
    if !entry.file_name().to_str().is_some_and(disposable) {
        return Ok(None);
    }
    // DirEntry::metadata does not follow links. Also exclude Windows reparse points.
    let meta = entry.metadata()?;
    Ok((meta.is_file() && !crate::paths::link(&meta)).then_some(meta.len()))
}

/// A transfer owns its records or packs, never a whole directory tree.
pub(crate) struct Scratch {
    path: PathBuf,
    disposable: fn(&str) -> bool,
}

impl Scratch {
    pub(crate) fn incoming(tmp: &Path) -> Result<Self> {
        let dir = Self::new(tmp, "incoming", incoming_file)?;
        stop("incoming-created");
        Ok(dir)
    }

    pub(crate) fn repair(tmp: &Path) -> Result<Self> {
        Self::new(tmp, "repair", repair_file)
    }

    fn new(tmp: &Path, prefix: &str, disposable: fn(&str) -> bool) -> Result<Self> {
        let path = tmp.join(format!("{prefix}-{}", unique()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&path)?;
        }
        #[cfg(not(unix))]
        fs::create_dir(&path)?;
        Ok(Self { path, disposable })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// No published name points into this directory. A failed write
    /// ends the transfer and a retry starts in a fresh directory.
    /// The receiver verifies the records again and syncs its own copies.
    pub(crate) fn put(&self, kind: u8, data: &[u8]) -> Result<Id> {
        use std::io::Write;
        put_with(&self.path, kind, data, |path, bytes| {
            let mut file = fs::File::create_new(path)?;
            stop("incoming-record");
            io_fault("incoming-record")?;
            Ok(file.write_all(bytes)?)
        })
    }

    fn clear(&self) -> std::io::Result<()> {
        if crate::paths::link(&self.path.symlink_metadata()?) {
            return Ok(());
        }
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            if staged_file(&entry, self.disposable)?.is_some() {
                fs::remove_file(entry.path())?;
            }
        }
        fs::remove_dir(&self.path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A nonempty directory stays put. gc can retry after an I/O error.
        let _ = self.clear();
    }
}

/// Only a writer can create or use these directories. Once gc holds
/// the lock, any remaining ones belong to interrupted operations.
fn staging(dir: &str, name: &str) -> Option<fn(&str) -> bool> {
    let (prefix, suffix) = name.split_once('-')?;
    if !generated_name(suffix) {
        return None;
    }
    match (dir, prefix) {
        ("transactions", "txn") => Some(crate::checkout::disposable),
        ("tmp", "repair") => Some(|s| repair_file(s) || temporary(s)),
        ("tmp", "incoming") => Some(|s| incoming_file(s) || temporary(s)),
        _ => None,
    }
}

fn temporary(name: &str) -> bool {
    name.strip_prefix("tmp-").is_some_and(generated_name)
}

/// The commits, trees, file records and pages reachable from the current
/// state and its reflogs. The pack catalogue may change during gc, but
/// the IDs of these objects do not.
#[derive(Default)]
pub(crate) struct Reachable {
    pub commits: HashSet<Id>,
    pub manifests: HashSet<Id>,
    pub files: Vec<Id>,
    pub forgotten: u64,
    held: u64,
}

impl Repo {
    pub(crate) fn reachable(&self, mut graph: Option<&mut Cache>) -> Result<Reachable> {
        let mut keys = HashMap::new();
        let mut order = Vec::new();
        let held = self.walk_kept(
            true,
            |id| match &mut graph {
                Some(cache) => cache.original(self, id),
                None => self.commit_obj(id),
            },
            |id, c| {
                keys.insert(id, c.tree);
                order.push((id, c.parent));
            },
        )?;
        if let Some(cache) = &mut graph {
            cache.retain(&keys);
        }
        let mut objects = Reachable {
            held,
            ..Default::default()
        };
        let mut files = HashSet::new();
        let mut trees = Trees::default();
        for (id, parent) in order {
            let key = keys[&id];
            let first = objects.manifests.insert(key);
            if !first && graph.as_ref().is_none_or(|cache| !cache.needs_filter(id)) {
                continue;
            }
            let tree = trees.load(self, id, key)?;
            if let Some(cache) = &mut graph {
                cache.compare(self, id, parent, &tree, &keys, &mut trees);
            }
            if first {
                objects
                    .files
                    .extend(tree.values().copied().filter(|f| files.insert(*f)));
            }
        }
        objects.commits = keys.into_keys().collect();
        // What the index holds may have no commit yet.
        objects.files.extend(
            self.state
                .staged
                .values()
                .copied()
                .filter(|f| files.insert(*f)),
        );
        objects.manifests.extend(files);
        let total = objects.files.len();
        objects.files.retain(|f| !self.forgotten.contains(f));
        objects.forgotten = (total - objects.files.len()) as u64;
        Ok(objects)
    }

    pub fn gc(&mut self, dry: bool) -> Result<Reclaimed> {
        if !dry {
            self.mutation()?;
            // What the reflog has held long enough is let go first, as in Git.
            self.reflog_expire(crate::Expire::Usual)?;
        }
        let source = self.checked_store()?;
        let mut graph = (!dry).then(|| Cache::open(self, false));
        let mut objects = self.reachable(graph.as_mut())?;
        let (_, live) = self.verify_files(&source, &mut objects)?;
        let plan = source.plan(&live.direct)?;
        let groups = plan.groups;
        let reduction = self.state.packs.len() - groups.len();
        let (mut garbage, mut empty_dirs, stale_bytes) = self.garbage(&objects)?;
        let stale_count = garbage.len();
        // Per removed segment: pack header/footer, framed index/count/digest, state ID.
        let savings =
            plan.dead_bytes + reduction as u64 * (56 + 56 + 32 + if self.compact { 32 } else { 0 });
        if !dry {
            let tmp = self.db.join("tmp");
            let catalogue = if savings > 0 {
                source.consolidate(&groups, &live, &tmp)?
            } else {
                self.state.packs.clone()
            };
            if savings > 0 || catalogue != self.state.packs {
                let load = |catalogue: &[Id]| -> Result<crate::pack::Store> {
                    let packs = self.db.join("packs");
                    let store = crate::pack::Store::open(
                        &packs,
                        catalogue,
                        self.profile,
                        self.compact,
                        self.limits,
                    )?;
                    Ok(store.with_dense(self.dense))
                };
                let candidate = load(&catalogue)?;
                self.verify_files(&candidate, &mut objects)?;
                stop("gc-sealed");
                let mut state = self.state.clone();
                state.packs = catalogue;
                let key = self.stage_state(&mut state)?;
                self.switch(key, state)?;
                // Failed earlier compactions may have left the very pack just adopted.
                // Derive the sweep list again from the published catalogue.
                (garbage, empty_dirs, _) = self.garbage(&objects)?;
            }
            drop(source);
            // A saved walk may hold a copy of a commit being pruned.
            let commits = self.db.join("commits");
            let prune = garbage.iter().any(|p| p.parent() == Some(&commits));
            if let Some(graph) = graph {
                graph.maintain(self, prune)?;
            }
            for p in garbage {
                fs::remove_file(&p)?;
                stop("gc-sweep");
            }
            for dir in empty_dirs {
                fs::remove_dir(dir)?
            }
            for d in [
                "states",
                "commits",
                "manifests",
                "packs",
                "tmp",
                "transactions",
                "",
            ] {
                sync_dir(&self.db.join(d))?;
            }
        }
        Ok(Reclaimed {
            dry,
            files: stale_count as u64,
            bytes: stale_bytes,
            packed_bytes: savings,
            packs: if savings > 0 { reduction as u64 } else { 0 },
            held: objects.held,
        })
    }
    fn garbage(&self, objects: &Reachable) -> Result<(Vec<PathBuf>, Vec<PathBuf>, u64)> {
        // The directory can report a different spelling of a live ID
        // from the one used to open it on a case-insensitive filesystem.
        let packs: HashSet<_> = self.state.packs.iter().copied().collect();
        let mut garbage: Vec<PathBuf> = Vec::new();
        let mut empty_dirs = Vec::new();
        let mut bytes = 0u64;
        for dir in [
            "states",
            "commits",
            "manifests",
            "packs",
            "tmp",
            "transactions",
            "",
        ] {
            for item in fs::read_dir(self.db.join(dir))? {
                let item = item?;
                let path = item.path();
                let filename = item.file_name();
                let s = filename.to_string_lossy();
                if let Some(disposable) = staging(dir, &s)
                    && item.file_type()?.is_dir()
                    && !crate::paths::link(&item.metadata()?)
                {
                    // A backup, link or unrecognised entry pins the entire
                    // directory for manual recovery.
                    let mut staged = Vec::new();
                    let mut recognised = true;
                    for file in fs::read_dir(&path)? {
                        let file = file?;
                        let Some(len) = staged_file(&file, disposable)? else {
                            recognised = false;
                            break;
                        };
                        staged.push((file.path(), len));
                    }
                    if recognised {
                        for (p, n) in staged {
                            garbage.push(p);
                            bytes += n;
                        }
                        empty_dirs.push(path);
                    }
                    continue;
                }
                let stale = temporary(&s)
                    || match dir {
                        "states" => parse(&s).is_ok_and(|id| id != self.state_id),
                        "commits" => parse(&s).is_ok_and(|id| !objects.commits.contains(&id)),
                        "manifests" => parse(&s).is_ok_and(|id| !objects.manifests.contains(&id)),
                        "packs" => pack_id(&s).is_some_and(|id| !packs.contains(&id)),
                        // Also the packs that a fetch over HTTPS gathers there.
                        "tmp" => generated_name(&s) || pack_id(&s).is_some(),
                        _ => false,
                    };
                if stale && item.file_type()?.is_file() {
                    bytes += item.metadata()?.len();
                    garbage.push(path)
                }
            }
        }
        Ok((garbage, empty_dirs, bytes))
    }
}

#[test]
fn incoming_records_are_checked_before_reuse() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = Scratch::incoming(tmp.path()).unwrap();
    let key = dir.put(b'T', b"tree").unwrap();
    let path = dir.path().join(hex(&key));
    assert_eq!(fs::read(&path).unwrap(), frame(b'T', b"tree").unwrap());
    assert_eq!(dir.put(b'T', b"tree").unwrap(), key);
    fs::write(&path, frame(b'T', b"other").unwrap()).unwrap();
    assert!(dir.put(b'T', b"tree").is_err());
    assert_eq!(fs::read(path).unwrap(), frame(b'T', b"other").unwrap());
}

#[test]
fn transfer_cleanup_leaves_unknown_files_and_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let id = hex(&[1; 32]);
    for (scratch, name) in [
        (Scratch::incoming(tmp.path()).unwrap(), id.clone()),
        (Scratch::repair(tmp.path()).unwrap(), format!("{id}.pack")),
    ] {
        let path = scratch.path().to_owned();
        let owned = path.join(name);
        fs::write(&owned, b"received").unwrap();
        fs::write(path.join("notes"), b"keep").unwrap();
        let nested = path.join(hex(&[2; 32]));
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("notes"), b"nested").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("notes", path.join(hex(&[3; 32]))).unwrap();
        drop(scratch);
        assert!(!owned.exists());
        assert_eq!(fs::read(path.join("notes")).unwrap(), b"keep");
        assert_eq!(fs::read(nested.join("notes")).unwrap(), b"nested");
        #[cfg(unix)]
        assert!(path.join(hex(&[3; 32])).is_symlink());
    }
}
