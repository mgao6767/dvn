//! Build a working manifest and both IDs in one pass. A manifest holds
//! chunk IDs and lengths. The data itself remains in the working file.
use crate::{Profile, Repo, Result, format::Id, identity, model::Manifest, pages, paths, scan};
use std::path::Path;

pub(super) struct Read {
    pub manifest: Manifest,
    pub id: Id,
    pub portable: Option<Id>,
    stamp: scan::Stamp,
}

impl Read {
    pub fn file(
        root: &Path,
        path: &str,
        profile: Profile,
        limits: (usize, usize),
        earlier: Option<scan::Earlier<'_>>,
        portable: bool,
    ) -> Result<Self> {
        let mut builder = pages::Builder::new(profile, None);
        let mut public = portable.then(identity::FileId::new);
        let mut chunks = Vec::new();
        let (size, stamp) = scan::scan(root, path, profile, limits, earlier, |id, bytes| {
            if let Some(file) = &mut public {
                file.push(bytes)?;
            }
            let len = bytes.len() as u32;
            chunks.push((id, len));
            builder.push(id, len)
        })?;
        Ok(Self {
            manifest: Manifest { size, chunks },
            id: builder.finish()?,
            portable: public.map(identity::FileId::finish).transpose()?,
            stamp,
        })
    }
}

/// Small files can be hashed side by side. Limit the number of manifests
/// kept while earlier files are reported. A callback can stop the walk at
/// any file, so it must see that file before we read another.
pub(super) fn visit(
    repo: &Repo,
    names: &[&str],
    manifests: &Path,
    old: &crate::model::Tree,
    portable: bool,
    streaming: bool,
    mut compare: impl FnMut(&str, Option<Read>) -> Result<()>,
) -> Result<()> {
    let shares = repo.shares();
    let workers = if streaming { 1 } else { shares.workers };
    for batch in names.chunks(workers * 16) {
        let ready = crate::parallel::map(workers, batch, |&path| {
            if workers == 1 || !repo.state.tracked.contains_key(path) || !repo.small(path) {
                return None;
            }
            Some(Read::file(
                &repo.root,
                path,
                repo.profile,
                (1, 0),
                None,
                portable,
            ))
        });
        for (&path, ready) in batch.iter().zip(ready) {
            let file = if let Some(read) = ready {
                let file = read?;
                if old.get(path) == Some(&file.id) {
                    continue;
                }
                // A preceding report may have taken a long time.
                if scan::stamp(&repo.root, path)?.as_ref() != Some(&file.stamp) {
                    return Err(scan::changed(path));
                }
                Some(file)
            } else if repo.state.tracked.contains_key(path)
                && paths::inspect(&repo.root, path)?.is_some()
            {
                let earlier = old.get(path).map(|&file| scan::Earlier {
                    manifests,
                    file,
                    place: None,
                });
                Some(Read::file(
                    &repo.root,
                    path,
                    repo.profile,
                    shares.both(),
                    earlier,
                    portable,
                )?)
            } else {
                None
            };
            compare(path, file)?;
        }
    }
    Ok(())
}
