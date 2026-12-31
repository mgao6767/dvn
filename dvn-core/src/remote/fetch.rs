//! Fetch branches, follow reachable tags and publish local tracking names.
use super::{
    Info, Other,
    answer::{Fetched, NameChange, RemoteBranch},
    receive::Received,
};
use crate::{
    Error, Repo, Result,
    format::{Id, hex, stop},
    history::{Ancestry, Cache, History},
    model::{HEADS, REMOTES, State},
    names,
    tags::{self, Update},
};
use std::{borrow::Cow, collections::BTreeSet};

/// A bare clone writes local branches. Other fetches update only
/// remote-tracking names, optionally removing names missing at the source.
#[derive(Clone, Copy)]
pub(super) enum Refs {
    Clone { bare: bool, detached: Option<Id> },
    Tracking { prune: bool },
}

#[derive(Default)]
struct Changes {
    updates: Vec<(String, Id)>,
    removed: Vec<String>,
}

impl Refs {
    fn select(self, state: &State, remote: &str, info: &Info) -> Result<Changes> {
        let prefix = match self {
            Self::Clone { bare: true, .. } => HEADS.to_string(),
            _ => format!("{REMOTES}{remote}/"),
        };
        let mut changes = Changes::default();
        for (branch, id) in &info.heads {
            names::branch(branch)?;
            let full = format!("{prefix}{branch}");
            if state.refs.get(&full) != Some(id) {
                changes.updates.push((full, *id));
            }
        }
        if let Self::Tracking { prune: true } = self {
            let live: BTreeSet<_> = info.heads.iter().map(|(name, _)| name.as_str()).collect();
            for (full, _) in state.refs.range(prefix.clone()..) {
                let Some(branch) = full.strip_prefix(&prefix) else {
                    break;
                };
                if !live.contains(branch) {
                    changes.removed.push(full.clone());
                }
            }
        }
        Ok(changes)
    }

    /// Determine fast-forwards only after receiving the new commits.
    fn apply(
        self,
        repo: &Repo,
        state: &mut Cow<'_, State>,
        changes: Changes,
    ) -> Result<Vec<RemoteBranch>> {
        let prefix = match self {
            Self::Clone { bare: true, .. } => HEADS,
            _ => REMOTES,
        };
        let mut branches = Vec::new();
        for (full, id) in changes.updates {
            let name = full[prefix.len()..].to_string();
            let old = state.to_mut().refs.insert(full, id);
            let how = match old {
                None => NameChange::New,
                Some(old) if History::is_ancestor(repo, old, id)? => NameChange::Forward,
                Some(_) => NameChange::Forced,
            };
            branches.push(RemoteBranch {
                name,
                old: old.map(|id| hex(&id)),
                new: Some(hex(&id)),
                how,
            });
        }
        for full in changes.removed {
            let old = state.to_mut().refs.remove(&full);
            branches.push(RemoteBranch {
                name: full[prefix.len()..].to_string(),
                old: old.map(|id| hex(&id)),
                new: None,
                how: NameChange::Deleted,
            });
        }
        if let Self::Clone { bare, detached } = self {
            if let Some(id) = detached {
                state.to_mut().set_head(None, Some(id));
            } else if bare {
                state.to_mut().tip = state.head.as_ref().and_then(|branch| state.branch(branch));
            }
        }
        Ok(branches)
    }
}

impl Repo {
    /// Only new tag names pointing into an advertised history follow the
    /// branches. Avoid walking the history when all names are already known.
    fn following_tags(&self, state: &State, info: &Info, tips: &[Id]) -> Result<Vec<Update>> {
        if info.tags.is_empty() {
            return Ok(Vec::new());
        }
        let mut taken: BTreeSet<_> = self
            .tag_names()?
            .into_iter()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        taken.extend(state.branch_names().map(str::to_ascii_lowercase));
        let mut updates = Vec::new();
        for (key, (name, id)) in tags::by_name(&info.tags)? {
            if !taken.contains(&key) {
                updates.push(Update {
                    name: name.clone(),
                    old: None,
                    new: *id,
                });
            }
        }
        if !updates.is_empty() {
            let missing =
                Ancestry::default().unreachable(self, tips, updates.iter().map(|tag| tag.new))?;
            updates.retain(|tag| !missing.contains(&tag.new));
        }
        Ok(updates)
    }

    /// Only changed tips need a transfer. The lock, tags and pruning
    /// still depend on the complete advertisement.
    pub(super) fn take(
        &mut self,
        remote: &str,
        address: &str,
        info: &Info,
        other: &mut Other,
        refs: Refs,
    ) -> Result<Fetched> {
        let changes = refs.select(&self.state, remote, info)?;
        let mut tips: Vec<_> = changes.updates.iter().map(|(_, id)| *id).collect();
        // In a new clone tags and detached HEAD are roots in their own right.
        // Ordinary fetch continues to follow only tags in branch history.
        if let Refs::Clone { detached, .. } = refs {
            tips.extend(detached);
            tips.extend(info.tags.iter().map(|(_, id)| *id));
        }
        let Received {
            copied,
            commits,
            trees,
        } = if tips.is_empty() {
            Received::default()
        } else {
            self.receive(&mut *other.source(self)?, &tips, None)?
        };

        let mut state = Cow::Borrowed(&self.state);
        if !copied.packs.is_empty() {
            state.to_mut().packs.extend(&copied.packs);
        }
        let branches = refs.apply(self, &mut state, changes)?;
        let updates = match refs {
            // Clone preflights all names and receives each tag as a root.
            Refs::Clone { .. } => info
                .tags
                .iter()
                .map(|(name, id)| Update {
                    name: name.clone(),
                    old: None,
                    new: *id,
                })
                .collect(),
            Refs::Tracking { .. } => {
                tips = info.heads.iter().map(|(_, id)| *id).collect();
                self.following_tags(&state, info, &tips)?
            }
        };
        let data = self.fetched_lock(&tips)?;
        let tags = if !updates.is_empty()
            || !branches.is_empty()
            || !copied.packs.is_empty()
            || state.tip != self.state.tip
        {
            let staged = self.stage_state(state.into_owned())?;
            if self.lock().is_some() {
                stop("fetch-lock");
                self.lock_stands()?;
            }
            self.publish_refs(staged, updates, "fetch-tags")?
        } else {
            Vec::new()
        };
        Cache::fetched(self, &commits, trees);
        Ok(Fetched {
            data,
            remote: remote.to_string(),
            address: address.to_string(),
            branches,
            tags,
            copied,
        })
    }

    /// Bring what the branches of a remote lead to, and note where they are. No working
    /// file and no branch of this repository changes.
    pub fn fetch(&mut self, remote: Option<&str>, prune: bool) -> Result<Fetched> {
        self.fetch_from(remote, prune, None)
    }
    pub(super) fn fetch_from(
        &mut self,
        remote: Option<&str>,
        prune: bool,
        want: Option<&str>,
    ) -> Result<Fetched> {
        self.mutation()?;
        self.locked()?;
        let (remote, address) = self.remote(remote)?;
        let (mut other, info) = self.reach(&address, super::Access::Fetch)?;
        // A tracking ref can outlive its branch. Only this advertisement
        // tells a pull what it may merge, even if no commits are new.
        if let Some(branch) = want
            && info.tip(branch).is_none()
        {
            other.end();
            return Err(Error::invalid(format!("{remote} has no branch {branch}"))
                .named("unknown-revision")
                .next("list its branches", "dvn branch -a"));
        }
        let fetched = self.take(
            &remote,
            &address,
            &info,
            &mut other,
            Refs::Tracking { prune },
        )?;
        other.end();
        Ok(fetched)
    }
}
