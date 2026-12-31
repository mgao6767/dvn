//! The checkout journal and the names that survive an interrupted move.
use super::{Change, Location, Mount, export::prepare_parents};
use crate::{
    Error, Repo, Result, bad,
    format::*,
    model::State,
    paths,
    repo::{Journal, StagedState, Transaction},
};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Beside the files of a checkout whose repository is outside the working folder: which
/// folder that is, since nothing else ties them together.
pub(super) const FOLDER: &str = "folder";
// Older readers must refuse a pending addition before touching working files.
const ADDITIONS: u8 = b'A';
const WITHDRAWING: &str = "withdrawing";
const PREPARED: &str = "prepared";
const PREPARING: &str = "preparing"; // Earlier development builds.
pub(super) fn text(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        Error::invalid("the name of the working folder is not UTF-8").named("unsupported-path")
    })
}

pub(crate) fn active(db: &Path) -> PathBuf {
    db.join("transactions/active")
}

const TARGET: &str = "new-";
const NEXT: &str = "next-";
pub(super) const REBUILDING: &str = "rebuilding";

/// Both preparation and progress markers influence rollback. Check
/// even dangling links before allowing a move.
fn marker_exists(marker: &Path) -> Result<bool> {
    let marked = match fs::symlink_metadata(marker) {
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
    Ok(marked)
}

/// The first change whose original cannot yet have moved. Keep this
/// beside the journal even when the backup is on another volume.
fn progress(dir: &Path, count: usize) -> Result<Option<usize>> {
    let mut next = None;
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(number) = name.to_str().and_then(|s| s.strip_prefix(NEXT)) else {
            continue;
        };
        let n = number
            .parse::<usize>()
            .map_err(|_| bad("invalid checkout progress"))?;
        if n > count || number != n.to_string() || next.is_some() || !marker_exists(&entry.path())?
        {
            return Err(bad("invalid checkout progress"));
        }
        next = Some(n);
    }
    Ok(next)
}

pub(super) fn move_progress(dir: &Path, from: usize, to: usize) -> Result<()> {
    move_exclusive(
        &dir.join(format!("{NEXT}{from}")),
        &dir.join(format!("{NEXT}{to}")),
    )?;
    sync_dir(dir)
}

/// A backup can be the last copy of a working file. Never collect it
/// or an unfamiliar file in an abandoned transaction.
pub(crate) fn disposable(name: &str) -> bool {
    matches!(
        name,
        FOLDER | PREPARING | PREPARED | WITHDRAWING | REBUILDING
    ) || name
        .strip_prefix(NEXT)
        .or_else(|| name.strip_prefix(TARGET))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) struct Stage {
    pub(super) dir: PathBuf,
    n: usize,
}

impl Stage {
    pub(super) fn target(&self) -> PathBuf {
        self.dir.join(format!("{TARGET}{}", self.n))
    }

    pub(super) fn backup(&self) -> PathBuf {
        self.dir.join(format!("old-{}", self.n))
    }
}

pub(super) struct Plan {
    pub(super) kind: u8,
    pub(super) old: Id,
    pub(super) new: Id,
    pub(super) dir: String,
    pub(super) changes: Vec<Change>,
}

/// Validated once, before moving any files. Earlier writers could
/// leave a preparing marker, which only needs cleanup.
pub(super) struct Markers {
    pub(super) prepared: bool,
    preparing: bool,
    pub(super) withdrawing: bool,
    pub(super) next: Option<usize>,
}

impl Markers {
    /// After the original is back, even next-0 cannot distinguish a
    /// withdrawn file from a partial staging write. Remember the difference.
    pub(super) fn begin_withdrawal(&mut self, dir: &Path) -> Result<()> {
        if !self.withdrawing {
            synced_new(&dir.join(WITHDRAWING), &[])?;
            sync_dir(dir)?;
            self.withdrawing = true;
            stop("withdrawing");
        }
        Ok(())
    }

    pub(super) fn remove_prepared(&mut self, dir: &Path) -> Result<()> {
        if self.prepared {
            fs::remove_file(dir.join(PREPARED))?;
            self.prepared = false;
        }
        Ok(())
    }
}

impl Plan {
    pub(super) fn records_additions(&self) -> bool {
        self.kind == ADDITIONS
    }

    pub(super) fn directory(&self, repo: &Repo) -> PathBuf {
        repo.db.join("transactions").join(&self.dir)
    }

    pub(super) fn stage(&self, repo: &Repo, n: usize) -> Stage {
        let c = &self.changes[n];
        let dir = if c.stage != Location::Repository {
            repo.root
                .join(&c.path)
                .parent()
                .unwrap()
                .join(format!(".dvn-{}-{n}", self.dir))
        } else {
            self.directory(repo)
        };
        Stage { dir, n }
    }

    pub(super) fn prepared(&self, repo: &Repo) -> Result<()> {
        // Only installation can now take an addition out of staging.
        if self.records_additions() {
            let dir = self.directory(repo);
            synced_new(&dir.join(PREPARED), &[])?;
            sync_dir(&dir)?;
            stop("prepared");
        }
        Ok(())
    }

    pub(super) fn markers(&self, repo: &Repo) -> Result<Markers> {
        let dir = self.directory(repo);
        let metadata = fs::symlink_metadata(&dir)?;
        if !metadata.is_dir() || paths::link(&metadata) {
            return Err(bad("invalid recovery directory"));
        }
        let folder = dir.join(FOLDER);
        if repo.apart && folder.try_exists()? {
            let was = read_small(&folder)?;
            let was = Path::new(std::str::from_utf8(&was).map_err(|_| bad("invalid folder"))?);
            // A folder that is gone was moved here.
            if was.is_dir() && was != repo.root.canonicalize()? {
                let was = was.display().to_string();
                return Err(Error::conflict(format!(
                    "a checkout was interrupted in {was}. Open the repository with that folder first"
                ))
                .named("recovery-blocked")
                .about(was));
            }
        }
        Ok(Markers {
            prepared: marker_exists(&dir.join(PREPARED))?,
            withdrawing: marker_exists(&dir.join(WITHDRAWING))?,
            preparing: marker_exists(&dir.join(PREPARING))?,
            next: progress(&dir, self.changes.len())?,
        })
    }

    pub(super) fn retire(&self, repo: &Repo, journal: Journal, mut markers: Markers) -> Result<()> {
        let dir = self.directory(repo);
        // Keep staged files until the recovery decision itself is durable.
        sync_dir(&dir)?;
        journal.retire(repo)?;
        for (n, c) in self.changes.iter().enumerate() {
            let files = self.stage(repo, n);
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
        if markers.withdrawing {
            fs::remove_file(dir.join(WITHDRAWING))?;
        }
        markers.remove_prepared(&dir)?;
        if markers.preparing {
            fs::remove_file(dir.join(PREPARING))?;
        }
        if let Some(at) = markers.next {
            fs::remove_file(dir.join(format!("{NEXT}{at}")))?;
        }
        let folder = dir.join(FOLDER);
        if folder.try_exists()? {
            fs::remove_file(folder)?
        }
        fs::remove_dir(dir)?;
        Ok(())
    }

    pub(super) fn bytes(&self) -> Result<Vec<u8>> {
        let mut v = self.old.to_vec();
        v.extend(self.new);
        string(&mut v, &self.dir)?;
        v.extend((self.changes.len() as u64).to_le_bytes());
        for c in &self.changes {
            string(&mut v, &c.path)?;
            opt(&mut v, c.old);
            opt(&mut v, c.new);
            if self.kind != b'J' {
                match c.stage {
                    Location::Repository => v.push(0),
                    Location::External(None) => v.push(1),
                    Location::External(Some(mount)) => {
                        v.push(2);
                        v.extend(mount.device.to_le_bytes());
                        v.extend(mount.inode.to_le_bytes());
                    }
                }
            }
        }
        frame(self.kind, &v)
    }
    pub(super) fn load(db: &Path) -> Result<(Self, Journal)> {
        let raw = read_small(&active(db))?;
        let kind = match raw.get(5) {
            Some(&ADDITIONS) => ADDITIONS,
            Some(b'W') => b'W',
            _ => b'J',
        };
        let mut r = Reader(unframe(&raw, kind, None)?);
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
                stage: if kind == b'J' {
                    Location::Repository
                } else {
                    match r.take(1)?[0] {
                        0 => Location::Repository,
                        1 => Location::External(None),
                        2 => Location::External(Some(Mount {
                            device: r.u64()?,
                            inode: r.u64()?,
                        })),
                        _ => return Err(bad("invalid staging location flag")),
                    }
                },
            })
        }
        r.end()?;
        paths::names(changes.iter().map(|c| &c.path))?;
        Ok((
            Self {
                kind,
                old,
                new,
                dir,
                changes,
            },
            Transaction::Checkout.journal(&raw),
        ))
    }
}

impl Repo {
    /// Record both states and every path before staging the first file.
    pub(super) fn begin_install(
        &self,
        state: State,
        changes: Vec<Change>,
    ) -> Result<(Plan, StagedState)> {
        let name = format!("txn-{}", unique());
        let mut staged = self.stage_state(state)?;
        let kind = if changes.iter().any(|c| c.old.is_none() && c.new.is_some()) {
            ADDITIONS
        } else if changes.iter().any(|c| c.stage != Location::Repository) {
            b'W'
        } else {
            b'J'
        };
        let plan = Plan {
            kind,
            old: self.state_id,
            new: staged.id(),
            dir: name,
            changes,
        };
        let dir = plan.directory(self);
        fs::create_dir(&dir)?;
        if plan.changes.iter().any(|c| c.old.is_some()) {
            synced_new(&dir.join("next-0"), &[])?;
            sync_dir(&dir)?;
        }
        if self.apart {
            let root = self.root.canonicalize()?;
            synced_new(&dir.join(FOLDER), text(&root)?.as_bytes())?;
            sync_dir(&dir)?;
        }
        for (n, c) in plan
            .changes
            .iter()
            .enumerate()
            .filter(|(_, c)| c.stage != Location::Repository)
        {
            prepare_parents(&self.root, &c.path)?;
            let stage = plan.stage(self, n).dir;
            fs::create_dir(&stage)?;
            sync_dir(stage.parent().unwrap())?;
        }
        staged.record_journal(self, Transaction::Checkout, &plan.bytes()?)?;
        stop("plan");
        Ok((plan, staged))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_offline_backup_keeps_the_journal_until_the_volume_returns() {
        let root = tempfile::tempdir().unwrap();
        check_hidden_backup(root.path(), None);
    }

    #[cfg(unix)]
    #[test]
    fn moving_a_directory_on_the_same_mount_keeps_the_unsaved_draft() {
        let root = tempfile::tempdir().unwrap();
        let work = root.path();
        check_hidden_backup(work, Some(Mount::at(work, work).unwrap()));
    }

    fn check_hidden_backup(work: &Path, mount: Option<Mount>) {
        Repo::init(work).unwrap();
        let repo = Repo::open(work, true).unwrap();
        let volume = work.join("volume");
        let offline = work.join("offline");
        fs::create_dir(&volume).unwrap();
        let path = "volume/draft";
        fs::write(work.join(path), b"unsaved").unwrap();

        // Simulate external staging without requiring mount privileges.
        let change = Change {
            path: path.into(),
            old: repo.working_id(path, None).unwrap(),
            new: None,
            stage: Location::External(mount),
        };
        let (plan, staged) = repo
            .begin_install(repo.state.clone(), vec![change])
            .unwrap();
        repo.replace_files(&plan, &staged, None).unwrap();
        let journal = active(&repo.db);
        let before = fs::read(&journal).unwrap();
        drop(repo);
        fs::rename(&volume, &offline).unwrap();

        let reader = Repo::open(work, false).unwrap();
        assert_eq!(reader.warning().unwrap().name, "recovery-blocked");
        drop(reader);
        let error = Repo::open(work, true).err().unwrap();
        assert_eq!(error.name, "recovery-blocked");
        assert_eq!(fs::read(&journal).unwrap(), before);
        fs::rename(&offline, &volume).unwrap();
        let repo = Repo::open(work, true).unwrap();
        assert!(matches!(repo.recovery(), crate::Recovery::Undone));
        assert_eq!(fs::read(work.join(path)).unwrap(), b"unsaved");
        assert!(!journal.exists());
    }

    #[test]
    fn an_old_journal_cannot_prove_an_addition_was_installed() {
        for kind in *b"JW" {
            for writable in [false, true] {
                let root = tempfile::tempdir().unwrap();
                let work = root.path();
                Repo::init(work).unwrap();
                let mut repo = Repo::open(work, true).unwrap();
                fs::write(work.join("b"), b"staged").unwrap();
                repo.add(work, &["b".into()], Default::default(), |_| {
                    std::ops::ControlFlow::Continue(())
                })
                .unwrap();
                fs::write(work.join("b"), b"later").unwrap();
                let head = repo.state_id;
                let staged = repo.state.staged.clone();
                let dir = repo.db.join("transactions/txn-7");
                fs::create_dir(&dir).unwrap();
                let external = work.join(".dvn-txn-7-0");
                if kind == b'W' {
                    fs::create_dir(&external).unwrap();
                }

                // At both plan and install-0 the old writer left no new-0.
                // A file created after plan can have the exact target ID.
                fs::write(work.join("a"), b"updated").unwrap();
                let mut data = head.to_vec();
                data.extend([7; 32]);
                string(&mut data, "txn-7").unwrap();
                data.extend(1u64.to_le_bytes());
                string(&mut data, "a").unwrap();
                opt(&mut data, None);
                opt(&mut data, repo.working_id("a", None).unwrap());
                if kind == b'W' {
                    data.push(1);
                }
                fs::write(active(&repo.db), frame(kind, &data).unwrap()).unwrap();
                drop(repo);

                for write in [writable, true] {
                    let repo = Repo::open(work, write).unwrap();
                    assert_eq!(repo.state_id, head);
                    assert_eq!(repo.state.staged, staged);
                    assert_eq!(fs::read(work.join("a")).unwrap(), b"updated");
                    assert_eq!(fs::read(work.join("b")).unwrap(), b"later");
                    assert!(!active(&repo.db).exists());
                    assert!(!dir.exists() && !external.exists());
                }
            }
        }
    }

    /// Build each layout independently of the journal writer.
    #[test]
    fn checkout_journals_keep_their_original_bytes() {
        let db = tempfile::tempdir().unwrap();
        fs::create_dir(db.path().join("transactions")).unwrap();
        let active = db.path().join("transactions/active");
        let mounted = Location::External(Some(Mount {
            device: 0x0807060504030201,
            inode: 0x100f0e0d0c0b0a09,
        }));
        for (kind, location) in [
            (b'J', Location::Repository),
            (b'W', Location::External(None)),
            (b'A', Location::External(None)),
            (b'W', mounted),
            (b'A', mounted),
        ] {
            let mut data = vec![1; 32];
            data.extend([2; 32]);
            data.extend(b"\x05\0\0\0txn-7");
            data.extend(2u64.to_le_bytes());
            data.extend(b"\x01\0\0\0a\0\x01");
            data.extend([3; 32]);
            match location {
                Location::Repository => {}
                Location::External(None) => data.push(1),
                Location::External(Some(_)) => {
                    data.push(2);
                    data.extend(1..=16);
                }
            }
            data.extend(b"\x01\0\0\0b\x01");
            data.extend([4; 32]);
            data.push(0);
            if kind != b'J' {
                data.push(0);
            }
            let raw = frame(kind, &data).unwrap();
            fs::write(&active, &raw).unwrap();
            let (plan, _) = Plan::load(db.path()).unwrap();
            assert_eq!(plan.old, [1; 32]);
            assert_eq!(plan.new, [2; 32]);
            assert_eq!(plan.dir, "txn-7");
            assert_eq!(plan.changes.len(), 2);
            let a = &plan.changes[0];
            let b = &plan.changes[1];
            assert_eq!((a.path.as_str(), a.old, a.new), ("a", None, Some([3; 32])));
            assert_eq!((b.path.as_str(), b.old, b.new), ("b", Some([4; 32]), None));
            assert_eq!(a.stage, location);
            assert_eq!(b.stage, Location::Repository);
            assert_eq!(plan.bytes().unwrap(), raw);

            // Reframe it so the decoder must reject the payload itself.
            for flag in [2, 3] {
                // Missing device number or unknown flag.
                *data.last_mut().unwrap() = flag;
                fs::write(&active, frame(kind, &data).unwrap()).unwrap();
                assert!(Plan::load(db.path()).is_err());
            }
        }
    }

    #[test]
    fn cleanup_leaves_backups_and_unknown_files_alone() {
        for name in ["old-0", "new-", "new-x", "draft", "new-1.bak"] {
            assert!(!disposable(name), "{name}");
        }
        for name in ["new-0", "new-123", "preparing", "prepared", "folder"] {
            assert!(disposable(name), "{name}");
        }
    }
}
