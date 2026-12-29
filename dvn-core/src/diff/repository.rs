//! Compare selected files without confusing storage IDs with the IDs a
//! report gives to a reader. A lock can supply a size for data absent here.
use super::{DiffOptions, Outcome, Pair, select::Versions, working};
use crate::{
    Profile, Repo, Result,
    format::Id,
    found::{DiffItem, Sink},
    identity,
    lock::not_held,
    pack::Store,
    pages,
    report::Names,
};
use std::{collections::BTreeSet, path::PathBuf};

struct Comparison<'a> {
    repo: &'a Repo,
    versions: &'a Versions,
    opts: &'a DiffOptions,
    manifests: PathBuf,
    store: Option<Store>,
    portable: bool,
}

impl Repo {
    pub(super) fn differences(
        &self,
        revs: &[String],
        selected: &[String],
        opts: &DiffOptions,
        out: &mut dyn Sink<DiffItem>,
    ) -> Result<Outcome> {
        let versions = Versions::resolve(self, revs, opts)?;
        let selection = versions.select(self, selected)?;
        let mut outcome = selection.begin(opts, out)?;
        let streaming = out.each().is_some();
        let diff = Comparison::new(self, &versions, opts, streaming)?;
        let limits = self.shares().both();
        let mut seen = Names::default();
        let mut old_ids = None;
        let mut compare = |path: &str, working| {
            let Some(pair) = diff.pair(path, working)? else {
                return Ok(());
            };
            outcome.different += u64::from(!selection.unmerged(path));
            let mut report = pair.report(opts, &mut seen, out);
            pair.compare(&mut report, limits, |ids| diff.counts(ids, &mut old_ids))?;
            outcome.complete &= !report.partial;
            Ok(())
        };
        if versions.new.is_some() {
            for &path in &selection.names {
                compare(path, None)?;
            }
        } else {
            working::visit(
                self,
                &selection.names,
                &diff.manifests,
                &versions.old.tree,
                diff.portable,
                streaming,
                compare,
            )?;
        }
        seen.check(opts)?;
        outcome.finish(opts, &crate::report::files(outcome.compared), out)?;
        Ok(outcome)
    }
}

impl<'a> Comparison<'a> {
    fn new(
        repo: &'a Repo,
        versions: &'a Versions,
        opts: &'a DiffOptions,
        streaming: bool,
    ) -> Result<Self> {
        // A historical summary can skip the packs unless fixed files
        // need their Gear IDs for JSON or a callback.
        let portable = repo.profile == Profile::Fixed && (opts.json || streaming);
        let store = if versions.new.is_none() || opts.bytes || opts.plain() || portable {
            Some(repo.store()?)
        } else {
            None
        };
        Ok(Self {
            repo,
            versions,
            opts,
            manifests: repo.db.join("manifests"),
            store,
            portable,
        })
    }

    fn public(&self, file: Option<Id>, missing: bool) -> Result<(Option<Id>, Profile)> {
        match (file, &self.store) {
            (Some(id), _) if self.portable && missing && self.repo.forgotten.contains(&id) => {
                Ok(match identity::forgotten(self.repo, id)? {
                    Some(public) => (Some(public), Profile::Gear),
                    None => (file, Profile::Fixed),
                })
            }
            (Some(id), Some(store)) if self.portable && !missing => {
                Ok((Some(identity::stored(self.repo, store, id)?), Profile::Gear))
            }
            _ => Ok((file, Profile::Gear)),
        }
    }

    fn pair<'p>(
        &'p self,
        path: &'p str,
        working: Option<working::Read>,
    ) -> Result<Option<Pair<'p>>> {
        let was = &self.versions.old;
        let now = self.versions.new.as_ref();
        let old = was.tree.get(path).copied();
        let new = match now {
            Some(version) => version.tree.get(path).copied(),
            None => working.as_ref().map(|file| file.id),
        };
        if old == new {
            return Ok(None);
        }
        let kind = match (old, new) {
            (None, _) => "added",
            (_, None) => "removed",
            _ => "modified",
        };
        let lacks = (was.lacks(old), now.is_some_and(|v| v.lacks(new)));
        let missing = match lacks {
            (true, _) if !was.named && !old.is_some_and(|id| self.repo.forgotten.contains(&id)) => {
                return Err(not_held(path, &was.from));
            }
            (true, true) => Some("both"),
            (true, false) => Some("old"),
            (false, true) => Some("new"),
            (false, false) => None,
        };
        let (before, old_profile) = self.public(old, lacks.0)?;
        let (after, new_profile) = match working.as_ref().and_then(|file| file.portable) {
            Some(id) => (Some(id), Profile::Gear),
            None => self.public(new, lacks.1)?,
        };
        let place = working.as_ref().map(|_| self.repo.root.join(path));
        let changes = if missing.is_some() {
            let old_size = old
                .map(|id| was.bytes(self.repo, path, id))
                .transpose()?
                .unwrap_or(0);
            let new_size = match (working, new, now) {
                (Some(file), _, _) => file.manifest.size,
                (_, Some(id), Some(version)) => version.bytes(self.repo, path, id)?,
                _ => 0,
            };
            pages::Changes {
                old_size,
                new_size,
                regions: Vec::new(),
            }
        } else {
            self.changes(old, new, working)?
        };
        Ok(Some(Pair {
            kind,
            names: (None, path),
            ids: (before, after),
            profiles: (old_profile, new_profile),
            changes,
            places: (None, place),
            store: self.store.as_ref(),
            not_held: missing,
        }))
    }

    fn changes(
        &self,
        old: Option<Id>,
        new: Option<Id>,
        working: Option<working::Read>,
    ) -> Result<pages::Changes> {
        if let (Some(old), Some(new)) = (old, new)
            && self.versions.new.is_some()
            && !self.opts.bytes
            && !self.opts.plain()
        {
            return pages::changes(
                &self.manifests,
                self.repo.profile,
                old,
                new,
                self.repo.limits.ahead(),
            );
        }
        let manifest = |id| self.repo.manifest(id);
        let old = old.map(manifest).transpose()?.unwrap_or_default();
        let new = match working {
            Some(file) => file.manifest,
            None => new.map(manifest).transpose()?.unwrap_or_default(),
        };
        Ok(Pair::whole(old, new))
    }

    /// Storage views count chunks absent from all old files, including
    /// those outside the path selection. Build that list at most once.
    fn counts(
        &self,
        ids: &BTreeSet<Id>,
        old_ids: &mut Option<Vec<Id>>,
    ) -> Result<(usize, Option<usize>)> {
        if !ids.is_empty() && old_ids.is_none() {
            let was = &self.versions.old;
            let held = was.tree.values().filter(|id| !was.lacks(Some(**id)));
            let mut files: Vec<_> = held.copied().collect();
            files.sort_unstable();
            files.dedup();
            *old_ids = Some(pages::chunk_ids(
                &self.manifests,
                self.repo.profile,
                &files,
                self.repo.limits.ahead(),
            )?);
        }
        let known = old_ids.as_deref().unwrap_or_default();
        let absent = ids
            .iter()
            .filter(|i| known.binary_search(i).is_err())
            .count();
        let mut misses = 0;
        if self.versions.new.is_none()
            && let Some(store) = &self.store
        {
            for i in ids {
                misses += usize::from(!store.contains(i)?)
            }
        }
        Ok((absent, Some(misses)))
    }
}
