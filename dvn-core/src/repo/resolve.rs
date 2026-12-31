//! Resolve a revision against the local history and any names supplied by Git.
use super::Repo;
use crate::{Error, Result, format::*, identity::DataIds, model::*, pages::Profile};
use std::{collections::BTreeSet, fs};

/// Resolving a collision can already prove that the selected history is kept.
enum Reachability {
    Kept,
    Unknown,
}

impl Repo {
    /// The commit that a branch names, of here or of a remote, by its short or full name.
    pub(crate) fn named(&self, name: &str) -> Option<Id> {
        let refs = &self.state.refs;
        let full = name.starts_with("refs/").then(|| refs.get(name)).flatten();
        let found = full
            .or_else(|| refs.get(&format!("{HEADS}{name}")))
            .or_else(|| refs.get(&format!("{REMOTES}{name}")));
        found.copied()
    }
    /// The commit that a revision names: `HEAD`, a branch, a tag, a branch of a remote,
    /// `data:` with a data ID, or the start of a commit ID. `~N` after it goes N commits
    /// back, and `^` one.
    pub(crate) fn resolve(&self, rev: &str) -> Result<Id> {
        self.resolve_with(rev, |id| self.commit_obj(id))
    }
    pub(crate) fn resolve_with(
        &self,
        rev: &str,
        mut read: impl FnMut(Id) -> Result<Commit>,
    ) -> Result<Id> {
        let wrong = |why: String| {
            Error::invalid(why)
                .named("unknown-revision")
                .next("list the commits", "dvn log")
        };
        // Git has already taken any ^ and ~ steps in git:REV. Only an
        // exact commit can supply its history, even if the files match.
        if rev.starts_with("git:")
            && let Some(id) = self.git.names.get(rev)
        {
            return id.ok_or_else(|| {
                Error::invalid(format!("the data history of {rev} is not here"))
                    .named("not-held")
                    .next("bring the history", "dvn fetch")
            });
        }
        if rev.starts_with("git:") || self.versions.contains_key(rev) {
            return Err(wrong(format!("{rev} names files and no commit of dvn")));
        }
        if self.state.tip.is_none() && self.state.refs.is_empty() && self.tag_names()?.is_empty() {
            return Err(Error::invalid("there are no commits yet").named("unknown-revision"));
        }
        let crate::revision::Revision { name, steps } = crate::revision::Revision::parse(rev)?;
        let first = |n: u64| match n {
            0 => name.to_string(),
            n => format!("{name}~{n}"),
        };
        let counted = self.special_revision(name)?;
        let start = match (name, name.strip_prefix("data:")) {
            _ if counted.is_some() => counted,
            ("HEAD" | "@", _) => Some(self.history_tip()?.ok_or_else(|| {
                Error::invalid("there are no commits yet").named("unknown-revision")
            })?),
            (_, Some(data)) => Some(self.with_data(data)?),
            // As in Git, a tag comes before a branch of the same name.
            _ => match self.tagged(name)? {
                Some(id) => Some(id),
                None => match self.git.names.get(name) {
                    Some(id) => Some(id.ok_or_else(|| {
                        Error::invalid(format!("the history of Git branch {name} is not here"))
                            .named("not-held")
                            .next("bring the history", "dvn fetch")
                    })?),
                    None => self.named(name),
                },
            },
        };
        // Only a loose ID or ORIG_HEAD can name a commit outside the
        // protected history. Check the final selection after ^ and ~.
        let (mut tip, reachability) = match start {
            Some(id) if name == "ORIG_HEAD" && counted.is_some() => (id, Reachability::Unknown),
            Some(id) => (id, Reachability::Kept),
            None if (8..=64).contains(&name.len())
                && name.bytes().all(|b| b.is_ascii_hexdigit()) =>
            {
                self.by_prefix(name)?
            }
            None => {
                let e = wrong(format!(
                    "{rev} is no revision. Expected HEAD, HEAD~N, a branch, a tag or at least 8 digits of a commit ID"
                ));
                return Err(match self.tags_by_commit()?.is_empty() {
                    true => e,
                    false => e.next("list the tags", "dvn tag"),
                });
            }
        };
        let (mut back, mut straight) = (0u64, true);
        for (times, which) in steps {
            for step in 0..times {
                if step.is_multiple_of(512) {
                    crate::watch::check()?;
                }
                let commit = read(tip)?;
                let parent = match which {
                    1 => commit.parent,
                    n => usize::try_from(n - 2)
                        .ok()
                        .and_then(|at| commit.merged.get(at))
                        .copied(),
                };
                tip = parent.ok_or_else(|| match (which, straight) {
                    (1, true) => wrong(format!(
                        "{rev} does not exist. The first commit is {}",
                        first(back)
                    )),
                    (1, false) => wrong(format!("{rev} does not exist")),
                    _ => wrong(format!("{rev}: a commit has no parent with that number")),
                })?;
                back += 1;
            }
            straight &= which == 1;
        }
        if self.writable && matches!(reachability, Reachability::Unknown) {
            self.check_recovered_history(tip)?;
        }
        Ok(tip)
    }
    fn by_prefix(&self, rev: &str) -> Result<(Id, Reachability)> {
        let wrong = |why: String| {
            Error::invalid(why)
                .named("unknown-revision")
                .next("list the commits", "dvn log")
        };
        let prefix = rev.to_ascii_lowercase();
        // A full name needs one lookup. For an abbreviation, inspect the
        // names first. Only a collision needs a reachability walk.
        if let Ok(id) = parse(&prefix)
            && self.commit_obj(id).is_ok()
        {
            return Ok((id, Reachability::Unknown));
        }
        let mut matches = BTreeSet::new();
        for id in self.git.merges.keys() {
            if hex(id).starts_with(&prefix) {
                matches.insert(*id);
            }
        }
        if prefix.len() < 64 {
            for entry in fs::read_dir(self.db.join("commits"))? {
                let name = entry?.file_name();
                if let Some(name) = name.to_str().filter(|name| name.starts_with(&prefix))
                    && let Ok(id) = parse(name)
                    && self.commit_obj(id).is_ok()
                {
                    matches.insert(id);
                }
            }
        }
        // Prefer a kept commit to one that lost its last name and
        // has not yet been pruned.
        if matches.len() > 1 {
            let kept = self.kept_commits()?;
            let mut live = matches
                .into_iter()
                .filter(|id| kept.contains(id) || self.git.merges.contains_key(id));
            let (Some(id), None) = (live.next(), live.next()) else {
                return Err(wrong(format!("more than one commit starts with {rev}")));
            };
            let reachability = if kept.contains(&id) {
                Reachability::Kept
            } else {
                Reachability::Unknown
            };
            return Ok((id, reachability));
        }
        matches
            .pop_first()
            .map(|id| (id, Reachability::Unknown))
            .ok_or_else(|| wrong(format!("no commit starts with {rev}")))
    }
    /// The newest commit whose files have this data ID, or one that starts with it.
    fn with_data(&self, data: &str) -> Result<Id> {
        let wrong = |why: String| {
            Error::invalid(why)
                .named("unknown-revision")
                .next("list the commits with their data", "dvn log")
        };
        if !(8..=64).contains(&data.len()) || !data.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(wrong(format!(
                "data:{data} is no revision. Expected at least 8 digits of a data ID"
            )));
        }
        let prefix = data.to_ascii_lowercase();
        let mut found: Option<(Id, Id, i64)> = None;
        let mut ids = DataIds::default();
        // A data citation can become the tip of a published branch. Stashes
        // and reflogs keep objects for recovery, not for implicit selection.
        self.walk_history(
            &self.starts(),
            &mut Default::default(),
            |i| {
                let commit = self.commit_obj(i)?;
                // A fixed repository also accepts citations made before the two profiles
                // shared data IDs. Two names for the same tree are never ambiguous.
                let mut matches = hex(&commit.tree).starts_with(&prefix);
                if !matches && self.profile == Profile::Fixed {
                    let tree = load_tree(&self.db.join("manifests"), commit.tree)?;
                    let (public, _) = ids.data(self, commit.tree, tree)?;
                    matches = hex(&public).starts_with(&prefix);
                }
                if matches {
                    match found {
                        Some((_, tree, _)) if tree != commit.tree => {
                            return Err(wrong(format!("more than one data ID starts with {data}")));
                        }
                        // Equal timestamps must also resolve independently of HEAD.
                        Some((best, _, time)) if (time, best) >= (commit.time, i) => {}
                        _ => found = Some((i, commit.tree, commit.time)),
                    }
                }
                Ok(commit)
            },
            |_, _| {},
        )?;
        let found = found.map(|(commit, _, _)| commit);
        found.ok_or_else(|| wrong(format!("no commit has the data {data}")))
    }
}
