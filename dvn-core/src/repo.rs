mod commit;
mod open;
mod record;
mod refs;
mod resolve;
mod snapshot;
mod status;
mod verify;

use crate::{
    Error, Limits, Recovery, Result, Tracked,
    format::*,
    limits::Shares,
    lock::{self, Current, Lock},
    model::*,
    pack::Store,
    pages::{self, Level, Profile},
    paths, scan,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub use open::OpenOptions;

/// Gives the notes of a commit when it is made.
pub type Notes = Box<dyn FnOnce() -> BTreeMap<String, String> + Send>;

pub struct Repo {
    pub(crate) root: PathBuf,
    pub(crate) db: PathBuf,
    /// Whether the repository is outside the working folder.
    pub(crate) apart: bool,
    pub(crate) state: State,
    pub(crate) state_id: Id,
    pub(crate) profile: Profile,
    pub(crate) compact: bool,
    /// Whether packs may hold dense chunks, which commits make.
    pub(crate) dense: bool,
    _lock: File,
    pub(crate) writable: bool,
    warning: Option<Error>,
    recovery: Recovery,
    delta_depth: u8,
    device: Device,
    pub(crate) limits: Limits,
    /// `dvn.lock` in the root.
    pub(crate) current: Current,
    pub(crate) git: lock::History,
    /// Versions that got a name for as long as this is open.
    pub(crate) versions: BTreeMap<String, Lock>,
    /// What the commits made from now on say beside their message, by name, and who is
    /// still finding that out.
    pub(crate) notes: BTreeMap<String, String>,
    pub(crate) noting: std::sync::Mutex<Option<Notes>>,
    /// What FORMAT says that the repository may hold, and whether it says more since now.
    pub(crate) level: std::sync::Mutex<Level>,
    pub(crate) upgraded: std::sync::atomic::AtomicBool,
    pub(crate) branched: std::sync::atomic::AtomicBool,
    /// Contents that were taken out of the history on purpose.
    pub(crate) forgotten: BTreeSet<Id>,
    /// Consumed at the start of the next explicit commit attempt.
    pub(crate) amend: Option<Id>,
}

/// The ID of a working file and what it was like while it was read, if it is there.
pub(crate) type Found = Result<Option<(Id, scan::Stamp)>>;

#[non_exhaustive]
pub struct CommitProgress<'a> {
    pub path: &'a str,
    pub file_bytes: u64,
    pub logical_bytes: u64,
    pub new_payload_bytes: u64,
}

/// Where commits compute chunk IDs. The IDs are the same everywhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum Device {
    #[default]
    Cpu,
    /// Hash batches on the first CUDA device. If it is not `required`, any device failure
    /// falls back to the CPU. Needs a build with the `cuda` feature.
    Cuda { required: bool, batch_mib: usize },
}

/// Workers used when the caller states no preference. Measured commit throughput levels
/// off by eight, so larger machines keep their remaining cores.
pub fn default_workers() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(64))
}
pub(crate) fn now() -> Result<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|t| t.as_nanos().try_into().ok())
        .ok_or_else(|| Error::unsupported("clock outside supported range"))
}
pub(crate) fn utc(ns: i64) -> String {
    let seconds = ns.div_euclid(1_000_000_000);
    let day = seconds.div_euclid(86400) + 719468;
    let clock = seconds.rem_euclid(86400);
    // Number days from March 1 so the leap day falls at the end of its year.
    let era = day.div_euclid(146097);
    let ordinal = day.rem_euclid(146097);
    let y = (ordinal - ordinal / 1460 + ordinal / 36524 - ordinal / 146096) / 365;
    let doy = ordinal - (365 * y + y / 4 - y / 100);
    let m = (5 * doy + 2) / 153;
    let dom = doy - (153 * m + 2) / 5 + 1;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = era * 400 + y + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{dom:02}T{:02}:{:02}:{:02}Z",
        clock / 3600,
        clock / 60 % 60,
        clock % 60
    )
}

/// Files added, modified and removed between two versions.
pub(crate) fn count(old: &Tree, new: &Tree) -> (u64, u64, u64) {
    let (mut added, mut modified, mut removed) = (0, 0, 0);
    for (_, before, after) in changes(old, new) {
        match (before, after) {
            (None, _) => added += 1,
            (_, None) => removed += 1,
            _ => modified += 1,
        }
    }
    (added, modified, removed)
}

impl Repo {
    pub fn set_device(&mut self, device: Device) {
        self.device = device;
    }
    /// Change the limits for the operations that follow.
    pub fn set_limits(&mut self, limits: Limits) -> Result<()> {
        self.limits = limits.check()?;
        self.limits.apply(self.dense);
        Ok(())
    }
    pub(crate) fn shares(&self) -> Shares {
        self.limits.reading()
    }
    /// Limit the delta chains that later commits create. Only storage experiments need
    /// this: every reader accepts chains up to the format's own limit of two.
    #[doc(hidden)]
    pub fn set_delta_depth(&mut self, depth: u8) {
        self.delta_depth = depth.min(crate::codec::MAX_DEPTH)
    }
    /// Describes an interrupted checkout that a reader had to leave unresolved.
    pub fn warning(&self) -> Option<&Error> {
        self.warning.as_ref()
    }
    /// How a checkout that was interrupted ended when the repository was opened.
    pub fn recovery(&self) -> Recovery {
        self.recovery
    }
    /// Whether this is a repository without working files.
    pub fn bare(&self) -> bool {
        self.state.settings.bare
    }
    /// What needs working files or an index is not done in a bare repository.
    pub(crate) fn worktree(&self) -> Result<()> {
        match self.bare() {
            false => Ok(()),
            true => Err(Error::invalid(
                "this repository is bare: it has no working files and no index",
            )
            .named("bare-repository")
            .next("work in a clone of it", "dvn clone PATH")),
        }
    }
    pub(crate) fn mutation(&self) -> Result<()> {
        if self.db.join("transactions/active").try_exists()? {
            Err(Error::conflict(
                "reopen the repository to recover the pending checkout",
            ))
        } else if self.db.join("transactions/refs").try_exists()? {
            Err(Error::conflict(
                "reopen the repository to recover the pending references",
            ))
        } else if self.writable {
            self.check_incoming_lock()
        } else {
            Err(Error::invalid("operation needs a writer lock"))
        }
    }
    pub fn path(&self, cwd: &Path, input: &str) -> Result<String> {
        paths::relative(&self.root, cwd, input)
    }
    pub fn track(&mut self, paths: &[String], add: bool) -> Result<Tracked> {
        self.worktree()?;
        self.mutation()?;
        let mut state = self.state.clone();
        let mut done = Tracked::default();
        for p in paths {
            crate::paths::key(p)?;
            if !add {
                state.staged.remove(p);
                if state.tracked.remove(p).is_none() {
                    return Err(Error::invalid(format!("{p} is not tracked"))
                        .named("unknown-path")
                        .about(p.clone())
                        .next("list the files", "dvn status --json"));
                }
                done.changed.push(p.clone());
                continue;
            }
            if lock::is_lock(p) {
                return Err(lock::itself(p));
            }
            paths::outside_git(p)?;
            if crate::paths::inspect(&self.root, p)?.is_none() {
                return Err(scan::missing(p));
            }
            if state.tracked.contains_key(p) {
                done.already += 1;
                continue;
            }
            state.tracked.insert(p.clone(), None);
            done.changed.push(p.clone())
        }
        crate::paths::names(state.tracked.keys())?;
        if !add {
            self.check_untrack(&done.changed)?;
        }
        if state.tracked != self.state.tracked {
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?;
        }
        Ok(done)
    }
    pub(crate) fn commit_obj(&self, key: Id) -> Result<Commit> {
        if let Some((commit, _)) = self.git.merges.get(&key) {
            return Ok(commit.clone());
        }
        Commit::load(&self.db.join("commits"), key)
    }
    pub(crate) fn tree(&self, key: Option<Id>) -> Result<Tree> {
        match key {
            None => Ok(Tree::new()),
            Some(i) => self.tree_of(i, self.commit_obj(i)?.tree),
        }
    }
    pub(crate) fn tree_of(&self, commit: Id, tree: Id) -> Result<Tree> {
        match self.git.merges.get(&commit) {
            Some((_, files)) => Ok(files.clone()),
            None => load_tree(&self.db.join("manifests"), tree),
        }
    }
    pub(crate) fn manifest(&self, key: Id) -> Result<Manifest> {
        let mut chunks = Vec::new();
        let size = pages::visit(
            &self.db.join("manifests"),
            self.profile,
            key,
            None,
            |_| {},
            |i, n| {
                chunks.push((i, n));
                Ok(())
            },
        )?;
        Ok(Manifest { size, chunks })
    }
    pub(crate) fn store(&self) -> Result<Store> {
        self.store_for(&self.state)
    }
    pub(crate) fn store_for(&self, state: &State) -> Result<Store> {
        Ok(Store::open(
            &self.db.join("packs"),
            &state.packs,
            self.profile,
            self.compact,
            self.limits,
        )?
        .with_dense(self.dense))
    }
    /// Hash a working file. Its committed version only speeds up finding the same chunks.
    pub(crate) fn working_id(&self, p: &str, earlier: Option<Id>) -> Result<Option<Id>> {
        let found = self.working_id_with(self.shares().both(), p, earlier)?;
        Ok(found.map(|(id, _)| id))
    }
    fn working_id_with(&self, threads: (usize, usize), p: &str, earlier: Option<Id>) -> Found {
        let manifests = self.db.join("manifests");
        let earlier = earlier.map(|file| scan::Earlier {
            manifests: &manifests,
            file,
            place: None,
        });
        scan::file_id(&self.root, p, self.profile, threads, earlier)
    }
    pub(crate) fn small(&self, path: &str) -> bool {
        fs::symlink_metadata(self.root.join(path)).is_ok_and(|m| m.len() < scan::SMALL)
    }
    /// Hash the small ones of several working files, one file per thread. The others are
    /// left out, because each of them can use all threads.
    fn small_ids(&self, files: &[(&str, Option<Id>)]) -> Vec<Option<Found>> {
        crate::parallel::map(self.shares().workers, files, |&(p, earlier)| {
            self.small(p)
                .then(|| self.working_id_with((1, 0), p, earlier))
        })
    }
    /// Hash working files, small ones together and large ones each on all threads.
    pub(crate) fn working_ids(&self, files: &[(&str, Option<Id>)]) -> Vec<Found> {
        self.small_ids(files)
            .into_iter()
            .zip(files)
            .map(|(found, &(p, earlier))| {
                found.unwrap_or_else(|| self.working_id_with(self.shares().both(), p, earlier))
            })
            .collect()
    }
    pub(crate) fn restore(
        &self,
        store: &Store,
        key: Id,
        limits: (usize, usize),
        loaded: Option<&pages::Loaded>,
        mut out: impl Write,
    ) -> Result<()> {
        let (recent, limits) = store.shared(limits);
        crate::parallel::ordered(
            limits,
            |&(_, n)| store.cost(n as usize),
            |(i, n)| store.read_near(i, n, &recent),
            |bytes| {
                out.write_all(&bytes)?;
                io_fault("restore-write")
            },
            |push| {
                let manifests = self.db.join("manifests");
                let chunk = |i, n| push((i, n));
                pages::visit(&manifests, self.profile, key, loaded, |_| {}, chunk).map(drop)
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::open::DIRS;
    use super::*;
    #[test]
    fn folders_that_were_empty_may_be_missing() {
        let root = std::env::temp_dir().join(format!("dvn-folders-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Repo::init(&root).unwrap();
        let empty = |db: &Path| {
            let gone = DIRS
                .iter()
                .filter(|dir| fs::remove_dir(db.join(dir)).is_ok());
            gone.count()
        };
        // Nothing was committed, and only the first state is there.
        assert_eq!(empty(&root.join(".dvn")), 5);
        let mut repo = Repo::open(&root, true).unwrap();
        fs::write(root.join("t.csv"), "a,b\n1,2\n").unwrap();
        repo.track(&["t.csv".into()], true).unwrap();
        repo.commit("first").unwrap();
        drop(repo);
        assert_eq!(empty(&root.join(".dvn")), 2);
        let repo = Repo::open(&root, false).unwrap();
        repo.verify().unwrap();
        drop(repo);
        // A folder that held something is not made up.
        fs::remove_dir_all(root.join(".dvn/states")).unwrap();
        let e = Repo::open(&root, false).err().unwrap();
        assert_eq!(e.name, "damaged-data", "{e:?}");
        // Something else in the place of a folder is still refused.
        fs::remove_dir(root.join(".dvn/tmp")).unwrap();
        fs::write(root.join(".dvn/tmp"), "").unwrap();
        assert!(Repo::open(&root, false).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
    #[test]
    fn chunks_read_near_others_are_the_same() {
        let root = std::env::temp_dir().join(format!("dvn-near-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Repo::init(&root).unwrap();
        let mut repo = Repo::open(&root, true).unwrap();
        // A column is added, and later rows go, so chunks build on several older ones.
        let row = |n: u64, wide: bool| {
            let x = n.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let more = if wide {
                format!(",{}", x >> 50)
            } else {
                String::new()
            };
            format!("{n},{:016x},{}{more}\n", x ^ x >> 29, x >> 40)
        };
        let all = 0..60_000u64;
        let versions: [String; 3] = [
            all.clone().map(|n| row(n, false)).collect(),
            all.clone().map(|n| row(n, true)).collect(),
            all.filter(|n| n % 5000 > 9).map(|n| row(n, true)).collect(),
        ];
        let mut files = Vec::new();
        for text in &versions {
            fs::write(root.join("t.csv"), text).unwrap();
            repo.track(&["t.csv".into()], true).unwrap();
            repo.commit("next").unwrap();
            let tree = repo.tree(repo.state.tip).unwrap();
            files.push(repo.manifest(tree["t.csv"]).unwrap());
        }
        let store = repo.store().unwrap();
        let (shared, _) = store.shared((4, 64 << 20));
        let (recent, _) = store.versions((4, 64 << 20));
        let none = crate::recent::Recent::default();
        for pair in files.windows(2) {
            let longest = pair[0].chunks.len().max(pair[1].chunks.len());
            for n in 0..longest {
                for &(key, len) in pair.iter().filter_map(|file| file.chunks.get(n)) {
                    let bytes = store.read(key, len).unwrap();
                    assert!(id(b'B', &bytes) == key);
                    for recent in [&recent, &shared, &none] {
                        assert!(store.read_near(key, len, recent).unwrap()[..] == bytes[..]);
                        assert!(recent.holds().1);
                        // A wrong length is found out, however recent the chunk is.
                        assert!(store.read_near(key, len + 1, recent).is_err());
                    }
                }
            }
        }
        assert!(recent.holds().0 > 1 && shared.holds().0 > 1 && none.holds().0 == 0);
        drop(repo);
        fs::remove_dir_all(root).unwrap();
    }
}
