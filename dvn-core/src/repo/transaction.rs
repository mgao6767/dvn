//! Only one writer can be installing files, updating tags or pruning
//! objects. Only the writer or recovery that verified its journal may retire it.
use super::Repo;
use crate::{Error, Result, bad, format::*, scan};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Transaction {
    Checkout,
    References,
    Sweep,
}

impl Transaction {
    pub(crate) fn path(self, db: &Path) -> PathBuf {
        match self {
            Self::Checkout => crate::checkout::active(db),
            Self::References => db.join("transactions/refs"),
            Self::Sweep => db.join("transactions/sweep"),
        }
    }

    pub(super) fn pending(db: &Path) -> Result<Option<Self>> {
        let mut pending = None;
        for kind in [Self::Checkout, Self::References, Self::Sweep] {
            match fs::symlink_metadata(kind.path(db)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e.into()),
                Ok(_) if pending.is_some() => {
                    return Err(bad("multiple repository transactions are pending"));
                }
                Ok(_) => pending = Some(kind),
            }
        }
        Ok(pending)
    }

    pub(crate) fn journal(self, bytes: &[u8]) -> Journal {
        Journal {
            kind: self,
            digest: blake3::hash(bytes),
        }
    }

    pub(crate) fn record(self, repo: &Repo, bytes: &[u8]) -> Result<Journal> {
        repo.check_transaction(None)?;
        let path = self.path(&repo.db);
        install_record(&path, bytes, false)?;
        sync_dir(path.parent().unwrap())?;
        Ok(self.journal(bytes))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Journal {
    kind: Transaction,
    digest: blake3::Hash,
}

fn changed() -> Error {
    Error::conflict("the pending transaction changed. Reopen the repository")
        .named("repository-busy")
}

impl Repo {
    /// A second opener can finish a transaction or start a different
    /// one without moving HEAD. Check both the journal and the generation.
    pub(crate) fn check_transaction(&self, expected: Option<Journal>) -> Result<()> {
        if Transaction::pending(&self.db)? != expected.map(|journal| journal.kind) {
            return Err(changed());
        }
        if let Some(journal) = expected {
            let path = journal.kind.path(&self.db);
            if blake3::hash(&read_small(&path)?) != journal.digest {
                return Err(bad("the recovery plan changed during the transaction"));
            }
        }
        self.check_ownership()
    }
}

impl Journal {
    /// While applying a batch, match the file itself between tag writes.
    /// Reading the full plan for every tag would take quadratic time.
    pub(crate) fn watch(self, repo: &Repo) -> Result<impl Fn() -> Result<()> + '_> {
        let path = self.kind.path(&repo.db);
        if !path.try_exists()? {
            return Err(changed());
        }
        let stamp = scan::Stamp::from_file(&open_record(&path)?)?;
        repo.check_transaction(Some(self))?;
        Ok(move || {
            if !path.try_exists()? || scan::Stamp::from_file(&open_record(&path)?)? != stamp {
                return Err(changed());
            }
            repo.check_ownership()
        })
    }

    pub(crate) fn retire(self, repo: &Repo) -> Result<()> {
        repo.check_transaction(Some(self))?;
        let path = self.kind.path(&repo.db);
        fs::remove_file(&path)?;
        sync_dir(path.parent().unwrap())
    }
}
