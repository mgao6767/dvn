//! The checkout journal and the names that survive an interrupted move.
use super::{Change, export::prepare_parents};
use crate::{Error, Repo, Result, bad, format::*, model::State, paths};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Beside the files of a checkout whose repository is outside the working folder: which
/// folder that is, since nothing else ties them together.
pub(super) const FOLDER: &str = "folder";
/// Until all targets have been staged, a missing new-N cannot tell us
/// whether an addition was installed. No working file has moved yet.
pub(super) const PREPARING: &str = "preparing";
pub(super) fn text(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        Error::invalid("the name of the working folder is not UTF-8").named("unsupported-path")
    })
}

pub(crate) fn active(db: &Path) -> PathBuf {
    db.join("transactions/active")
}

const TARGET: &str = "new-";

/// A backup can be the last copy of a working file. Never collect it
/// or an unfamiliar file in an abandoned transaction.
pub(crate) fn disposable(name: &str) -> bool {
    matches!(name, FOLDER | PREPARING)
        || name
            .strip_prefix(TARGET)
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) struct Stage {
    pub(super) dir: PathBuf,
    n: usize,
}

impl Stage {
    pub(super) fn target_name(&self) -> String {
        format!("{TARGET}{}", self.n)
    }

    pub(super) fn target(&self) -> PathBuf {
        self.dir.join(self.target_name())
    }

    pub(super) fn backup(&self) -> PathBuf {
        self.dir.join(format!("old-{}", self.n))
    }
}

pub(super) struct Plan {
    pub(super) old: Id,
    pub(super) new: Id,
    pub(super) dir: String,
    pub(super) changes: Vec<Change>,
}

impl Plan {
    fn adds_files(&self) -> bool {
        self.changes
            .iter()
            .any(|c| c.old.is_none() && c.new.is_some())
    }

    pub(super) fn directory(&self, repo: &Repo) -> PathBuf {
        repo.db.join("transactions").join(&self.dir)
    }

    pub(super) fn stage(&self, repo: &Repo, n: usize) -> Stage {
        let c = &self.changes[n];
        let dir = if c.local_stage {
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
        // Every new-N is durable. From here on, only installation
        // can take an addition out of its staging directory.
        if self.adds_files() {
            let dir = self.directory(repo);
            fs::remove_file(dir.join(PREPARING))?;
            sync_dir(&dir)?;
            stop("prepared");
        }
        Ok(())
    }

    pub(super) fn bytes(&self) -> Result<Vec<u8>> {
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
    pub(super) fn load(db: &Path) -> Result<Self> {
        let raw = read_small(&active(db))?;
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

impl Repo {
    /// Record both states and every path before staging the first file.
    pub(super) fn begin_install(&self, state: &mut State, changes: Vec<Change>) -> Result<Plan> {
        let name = format!("txn-{}", unique());
        let key = self.stage_state(state)?;
        let plan = Plan {
            old: self.state_id,
            new: key,
            dir: name,
            changes,
        };
        let dir = plan.directory(self);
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
            let stage = plan.stage(self, n).dir;
            fs::create_dir(&stage)?;
            sync_dir(stage.parent().unwrap())?;
        }
        if plan.adds_files() {
            synced_new(&dir.join(PREPARING), &[])?;
            sync_dir(&dir)?;
        }
        publish(&active(&self.db), &plan.bytes()?)?;
        stop("plan");
        Ok(plan)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build the two published layouts independently of the journal writer.
    #[test]
    fn checkout_journals_keep_their_original_bytes() {
        let db = tempfile::tempdir().unwrap();
        fs::create_dir(db.path().join("transactions")).unwrap();
        let active = db.path().join("transactions/active");
        for kind in *b"JW" {
            let mut data = vec![1; 32];
            data.extend([2; 32]);
            data.extend(b"\x05\0\0\0txn-7");
            data.extend(2u64.to_le_bytes());
            data.extend(b"\x01\0\0\0a\0\x01");
            data.extend([3; 32]);
            if kind == b'W' {
                data.push(1);
            }
            data.extend(b"\x01\0\0\0b\x01");
            data.extend([4; 32]);
            data.push(0);
            if kind == b'W' {
                data.push(0);
            }
            let raw = frame(kind, &data).unwrap();
            fs::write(&active, &raw).unwrap();
            let plan = Plan::load(db.path()).unwrap();
            assert_eq!(plan.old, [1; 32]);
            assert_eq!(plan.new, [2; 32]);
            assert_eq!(plan.dir, "txn-7");
            assert_eq!(plan.changes.len(), 2);
            let a = &plan.changes[0];
            let b = &plan.changes[1];
            assert_eq!((a.path.as_str(), a.old, a.new), ("a", None, Some([3; 32])));
            assert_eq!((b.path.as_str(), b.old, b.new), ("b", Some([4; 32]), None));
            assert_eq!(a.local_stage, kind == b'W');
            assert!(!b.local_stage);
            assert_eq!(plan.bytes().unwrap(), raw);

            // Reframe it so the decoder must reject the payload itself.
            *data.last_mut().unwrap() = 2;
            fs::write(&active, frame(kind, &data).unwrap()).unwrap();
            assert!(Plan::load(db.path()).is_err());
        }
    }

    #[test]
    fn cleanup_leaves_backups_and_unknown_files_alone() {
        for name in ["old-0", "new-", "new-x", "draft", "new-1.bak"] {
            assert!(!disposable(name), "{name}");
        }
        for name in ["new-0", "new-123", "preparing", "folder"] {
            assert!(disposable(name), "{name}");
        }
    }
}
