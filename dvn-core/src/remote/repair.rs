//! Repair uses a transfer source without fetching any history or refs.
use crate::{
    Repo, Result,
    format::{Id, stop, unique},
    pack::{Repairs, Store},
};

impl Repo {
    /// Repair from working files and ask a named remote for the remaining chunks.
    /// No commit or branch is brought along. This also works in a bare repository.
    pub fn repair_from(&mut self, remote: &str) -> Result<crate::Verified> {
        let (_, address) = self.remote(Some(remote))?;
        self.repair_with(Some(&address))
    }
    pub(crate) fn remote_repairs(
        &self,
        address: &str,
        store: &Store,
        chunks: Vec<(Id, u32)>,
        repairs: &mut Repairs,
    ) -> Result<()> {
        let (mut other, _) = self.reach(address, false)?;
        let tmp = self.db.join("tmp");
        // A normal fetch skips chunks in the index, including damaged ones.
        // Hide just those chunks and keep incoming packs apart from the ones in use.
        let dir = tempfile::Builder::new()
            .prefix(&format!("repair-{}", unique()))
            .rand_bytes(0)
            .tempdir_in(&tmp)?;
        let wanted: Vec<_> = chunks.iter().map(|&(key, _)| key).collect();
        let mut incoming = repairs.receiving(store, dir.path(), &wanted);
        other
            .source(self.limits)?
            .chunks(&mut incoming, &wanted, dir.path(), &tmp)?;
        other.end();
        stop("repair-received");
        for (key, len) in chunks {
            repairs.take(store, &tmp, &incoming, key, len)?;
        }
        Ok(())
    }
}
