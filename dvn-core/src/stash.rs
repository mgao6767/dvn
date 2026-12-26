//! The stash: changes that are put aside as commits which no branch leads to.
use crate::{
    AddOptions, CommitProgress, Error, FileState, Repo, Result, bad,
    checkout::Goal,
    format::*,
    merge::three_way,
    model::{Commit, State, Tree, load_tree, save_tree},
    names::Start,
    pages::Level,
    reflog::subject,
};
use std::{collections::BTreeSet, path::Path};

/// One entry of the stash: `stash@{n}`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stash {
    pub n: u64,
    pub commit: String,
    pub time: String,
    pub message: String,
}
/// What a command of the stash did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum StashEnd {
    Saved,
    /// No file differed from the last commit.
    Nothing,
    Applied,
    /// Applied, and no longer in the stash.
    Popped,
    Dropped,
}
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Stashed {
    pub end: StashEnd,
    /// The entry that was saved, applied or dropped. None where all were dropped.
    pub stash: Option<Stash>,
    /// The working files that changed.
    pub files: Vec<(String, FileState)>,
    /// How many entries were dropped.
    pub dropped: u64,
}
impl Stashed {
    /// The answer where nothing was put aside.
    pub fn nothing() -> Self {
        Self {
            end: StashEnd::Nothing,
            stash: None,
            files: Vec::new(),
            dropped: 0,
        }
    }
}
impl Repo {
    /// Unlike add, a stash does not make the working version a tip. The next
    /// collection would remove it again if it was forgotten here.
    pub(crate) fn can_stash(&self, path: &str, file: Id) -> Result<()> {
        if self.forgotten.contains(&file) {
            return Err(Error::invalid(format!(
                "{path} holds content removed by dvn forget. A stash cannot keep it"
            ))
            .named("forgotten")
            .about(path)
            .next(
                "if you intend to keep this content again, stage it first",
                format!("dvn add -- {}", crate::word(path)),
            ));
        }
        Ok(())
    }
    /// The commit of `stash@{n}`.
    pub(crate) fn stashed(&self, n: u64) -> Result<Id> {
        let all = &self.state.stash;
        let found = usize::try_from(n).ok().and_then(|n| all.get(n));
        found.copied().ok_or_else(|| {
            Error::invalid(match all.len() {
                0 => "nothing is stashed".to_string(),
                1 => format!("stash@{{{n}}} does not exist: 1 entry is stashed"),
                len => format!("stash@{{{n}}} does not exist: {len} entries are stashed"),
            })
            .named("unknown-revision")
            .next("list what is stashed", "dvn stash list")
        })
    }
    fn stash_entry(&self, n: u64) -> Result<Stash> {
        let id = self.stashed(n)?;
        let commit = self.commit_obj(id)?;
        Ok(Stash {
            n,
            commit: hex(&id),
            time: crate::repo::utc(commit.time),
            message: commit.message,
        })
    }
    /// What is stashed, the newest first.
    pub fn stash_list(&self) -> Result<Vec<Stash>> {
        let all = 0..self.state.stash.len() as u64;
        all.map(|n| self.stash_entry(n)).collect()
    }
    /// The commit that `stash@{n}` was made on, and its own: what differs between the
    /// two is what was put aside.
    pub fn stash_revs(&self, n: u64) -> Result<(String, String)> {
        let id = self.stashed(n)?;
        let parent = self.commit_obj(id)?.parent;
        let parent = parent.ok_or_else(|| bad("a stash without the commit it was made on"))?;
        Ok((hex(&parent), hex(&id)))
    }
    /// Put aside what differs from the last commit, in the index and in the working
    /// files, and make both what the commit has. With `untracked`, also the files that
    /// are not tracked and not ignored.
    ///
    /// As in Git, what is put aside is a commit of the working files, whose parents are
    /// the last commit, a commit of the index and, if there are any, a commit of the
    /// untracked files. No name leads to them but the stash.
    ///
    /// With `only`, names of files and folders as they are typed in `cwd`, nothing but
    /// these is put aside, and all else stays as it is, staged or not.
    pub fn stash_push(
        &mut self,
        message: Option<&str>,
        untracked: bool,
        cwd: &Path,
        only: &[String],
        progress: impl FnMut(CommitProgress<'_>) -> std::ops::ControlFlow<()>,
    ) -> Result<Stashed> {
        self.worktree()?;
        self.mutation()?;
        self.leads()?;
        self.not_merging()?;
        let tip = self.state.tip.ok_or_else(|| {
            Error::invalid("there is no commit yet, and a stash is what differs from one")
                .named("unknown-revision")
        })?;
        let head = self.tree(Some(tip))?;
        let index = self.state.index(&head);
        let tracked: BTreeSet<String> = self.state.tracked.keys().cloned().collect();
        let mut specs = Vec::new();
        for input in only {
            // A folder is named like a file below it, so that the top is the empty name.
            let inside = self.path(cwd, &format!("{input}/x"))?;
            specs.push(inside[..inside.len() - 1].trim_end_matches('/').to_string())
        }
        let chosen = |p: &str| {
            let below = |spec: &String| {
                let rest = p.strip_prefix(&spec[..]);
                spec.is_empty() || rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            };
            specs.is_empty() || specs.iter().any(below)
        };
        // The working file may differ from what was staged. Leave the latter in
        // the index on disk until the stash holds both.
        let options = AddOptions::new(only.is_empty() && untracked, !untracked, false);
        let (_, staged) = self.prepare_add(cwd, only, options, true, progress)?;
        stop("stash-staged");
        let full = staged.index(&head);
        // What is not chosen is in the entry as the last commit has it.
        let side = |tree: &Tree| -> Tree {
            let all = head.keys().chain(tree.keys());
            let take = |p: &String| match chosen(p) {
                true => tree.get(p),
                false => head.get(p),
            };
            all.filter_map(|p| Some((p.clone(), *take(p)?))).collect()
        };
        let index = side(&index);
        let (mut work, mut loose) = (Tree::new(), Tree::new());
        for (p, id) in side(&full) {
            self.can_stash(&p, id)?;
            match tracked.contains(&p) || head.contains_key(&p) {
                true => work.insert(p, id),
                false => loose.insert(p, id),
            };
        }
        let differ = |p: &&String| chosen(p) && full.get(*p) != head.get(*p);
        let selected: BTreeSet<String> = match only.is_empty() {
            true => BTreeSet::new(),
            false => head
                .keys()
                .chain(full.keys())
                .filter(differ)
                .cloned()
                .collect(),
        };
        let selected: Vec<String> = selected.into_iter().collect();
        if index == head && work == head && loose.is_empty() {
            return Ok(Stashed {
                end: StashEnd::Nothing,
                stash: None,
                files: Vec::new(),
                dropped: 0,
            });
        }
        // Both versions must be readable, even when only the index differs.
        // The stash can reuse old chunks alongside packs that the add just wrote.
        let saved = index
            .iter()
            .chain(&work)
            .chain(&loose)
            .filter_map(|(p, id)| (head.get(p) != Some(id)).then_some((p.as_str(), *id)));
        self.check_saved(&self.store_for(&staged)?, saved)?;
        let on = match &self.state.head {
            Some(branch) => branch.clone(),
            None => "(no branch)".into(),
        };
        let last = self.commit_obj(tip)?;
        let at = format!("{} {}", &hex(&tip)[..12], subject(&last.message));
        let notes = self.notes_now();
        if !notes.is_empty() {
            self.raise(Level::Notes)?
        }
        self.raise(Level::Merges)?;
        let time = crate::repo::now()?;
        let record = |parent: Option<Id>, merged: Vec<Id>, tree: &Tree, message: String| {
            Commit {
                parent,
                merged,
                tree: save_tree(&self.db.join("manifests"), tree)?,
                time,
                message,
                notes: notes.clone(),
            }
            .save(&self.db.join("commits"))
        };
        let mut merged = vec![record(
            Some(tip),
            Vec::new(),
            &index,
            format!("index on {on}: {at}"),
        )?];
        if !loose.is_empty() {
            let message = format!("untracked files on {on}: {at}");
            merged.push(record(None, Vec::new(), &loose, message)?)
        }
        let message = match message {
            Some(message) => format!("On {on}: {}", subject(message)),
            None => format!("WIP on {on}: {at}"),
        };
        let stash = record(Some(tip), merged, &work, message)?;
        let keep = |state: &mut State| state.stash.insert(0, stash);
        // Only the index differed for the named files. The prepared index has them back.
        // An empty list to install would put every other file back as well.
        let files = if !only.is_empty() && selected.is_empty() {
            let mut state = staged;
            keep(&mut state);
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?;
            Vec::new()
        } else {
            let target = self.committed(hex(&tip), head);
            self.install(
                &target,
                &selected,
                true,
                Goal::With(&Goal::Stash(&staged), &keep),
            )?
        };
        Ok(Stashed {
            end: StashEnd::Saved,
            stash: Some(self.stash_entry(0)?),
            files,
            dropped: 0,
        })
    }
    /// Bring what `stash@{n}` holds into the working files: each file that was changed
    /// when it was stashed, and that no commit changed since, is again what it was then.
    /// The changes are not staged, but a file that the stash added is. With `index`, what
    /// was staged then is staged again. With `pop`, the entry leaves the stash, unless
    /// that would lose a version kept only in its index.
    ///
    /// A file that changed in the stash and in the commits since refuses it all: nothing
    /// in a data file can show two versions at once.
    pub fn stash_apply(&mut self, n: u64, index: bool, pop: bool) -> Result<Stashed> {
        self.worktree()?;
        self.mutation()?;
        self.leads()?;
        self.not_merging()?;
        let entry = self.stash_entry(n)?;
        let id = self.stashed(n)?;
        let commit = self.commit_obj(id)?;
        let broken = || bad("a stash is not as dvn writes it");
        let base = self.tree(Some(commit.parent.ok_or_else(broken)?))?;
        let work = load_tree(&self.db.join("manifests"), commit.tree)?;
        let staged = self.tree(Some(*commit.merged.first().ok_or_else(broken)?))?;
        let loose = match commit.merged.get(1) {
            Some(loose) => self.tree(Some(*loose))?,
            None => Tree::new(),
        };
        let head = self.tree(self.state.tip)?;
        let name = format!("stash@{{{n}}}");
        if (index || pop) && !self.forgotten.is_empty() {
            for (path, &id) in &staged {
                if base.get(path) != Some(&id) && self.forgotten.contains(&id) {
                    return Err(self.lacking(Some(id), path, &format!("{name}^2")));
                }
            }
        }
        let (result, conflicts) = three_way(std::slice::from_ref(&base), &head, &work);
        if let Some(p) = conflicts.keys().next() {
            let word = crate::word(p);
            return Err(Error::conflict(format!(
                "{p} changed in {name} and in the commits since it was made, so nothing of the stash is applied"
            ))
            .named("conflict")
            .about(p.clone())
            .next(
                "take the file as it was stashed",
                format!("dvn checkout {name} -- {word}"),
            )
            .next(
                "or go on where the stash was made",
                format!("dvn stash branch NAME {name}"),
            ));
        }
        let all: BTreeSet<&String> = head.keys().chain(result.keys()).collect();
        let mut selected: BTreeSet<String> = all
            .into_iter()
            .filter(|p| head.get(*p) != result.get(*p))
            .cloned()
            .collect();
        let mut target = result.clone();
        for (p, id) in &loose {
            if head.contains_key(p) || self.state.tracked.contains_key(p) {
                return Err(Error::conflict(format!(
                    "{p} was not tracked when it was stashed, and it is tracked now"
                ))
                .named("destination-exists")
                .about(p.clone())
                .next(
                    "see the file as it was stashed",
                    format!("dvn show {name}^3:{}", crate::word(p)),
                ));
            }
            target.insert(p.clone(), *id);
            selected.insert(p.clone());
        }
        // The stash starts from the last commit, in the index as well.
        let apart = |p: &String| {
            self.state.staged.contains_key(p)
                || head.contains_key(p) != self.state.tracked.contains_key(p)
        };
        let mut index_after = match index {
            true => {
                let (after, conflicts) = three_way(std::slice::from_ref(&base), &head, &staged);
                if conflicts.is_empty() {
                    Some(after)
                } else {
                    return Err(Error::conflict(format!(
                        "what was staged in {name} does not fit the commits since"
                    ))
                    .named("conflict")
                    .next(
                        "apply it without the index",
                        format!("dvn stash apply {name}"),
                    ));
                }
            }
            false => None,
        };
        let touched: BTreeSet<&String> = match &index_after {
            Some(after) => {
                let all = head.keys().chain(after.keys());
                all.filter(|p| head.get(*p) != after.get(*p)).collect()
            }
            None => BTreeSet::new(),
        };
        if let Some(p) = selected.iter().chain(touched).find(|p| apart(p)) {
            return Err(
                Error::conflict(format!("{p} is staged, and the stash would change it"))
                    .named("pending-changes")
                    .about(p.clone())
                    .next("commit what is staged first", "dvn commit -m \"...\"")
                    .next(
                        "or take it out of the index",
                        format!("dvn restore --staged -- {}", crate::word(p)),
                    ),
            );
        }
        // An edit after add can leave the stash with two versions of a file.
        // Even when the working file went back to the base, the staged one matters.
        if pop && !index {
            for (p, id) in &staged {
                if base.get(p) == Some(id) || work.get(p) == Some(id) || head.get(p) == Some(id) {
                    continue;
                }
                return Err(Error::conflict(format!(
                    "dropping {name} would lose the staged version of {p}"
                ))
                .named("pending-changes")
                .about(p.clone())
                .next(
                    "bring back both versions",
                    format!("dvn stash pop --index {n}"),
                )
                .next(
                    "bring back the working files and keep the stash",
                    format!("dvn stash apply {n}"),
                ));
            }
        }
        let added: Vec<(String, Id)> = result
            .iter()
            .filter(|(p, _)| !head.contains_key(*p))
            .map(|(p, id)| (p.clone(), *id))
            .collect();
        if let Some(after) = &mut index_after {
            // What is staged here and what the stash changes are now known to be
            // disjoint. Keep the removals as well as the additions and changes.
            after.retain(|p, _| !head.contains_key(p) || self.state.tracked.contains_key(p));
            after.extend(self.state.staged.clone());
            crate::paths::names(after.keys().chain(added.iter().map(|(p, _)| p)))?;
        }
        let at = n as usize;
        let set = |state: &mut State| {
            match &index_after {
                Some(after) => {
                    let was = state.index(&head);
                    state.set_index(&was, &head, after);
                    // A file that was tracked without being staged is that again.
                    for (p, _) in &added {
                        state.tracked.entry(p.clone()).or_insert(None);
                    }
                }
                // As in Git, a file that the stash added is staged, or nothing would
                // say that it belongs here.
                None => {
                    for (p, id) in &added {
                        state.tracked.entry(p.clone()).or_insert(None);
                        state.staged.insert(p.clone(), *id);
                    }
                }
            }
            if pop {
                state.stash.remove(at);
            }
        };
        let selected: Vec<String> = selected.into_iter().collect();
        let files = match selected.is_empty() {
            false => {
                let target = self.committed(name.clone(), target);
                let goal = Goal::Worktree(&name);
                self.install(&target, &selected, false, Goal::With(&goal, &set))?
            }
            true => {
                let mut state = self.state.clone();
                set(&mut state);
                let key = self.stage_state(&mut state)?;
                self.switch(key, state)?;
                Vec::new()
            }
        };
        Ok(Stashed {
            end: match pop {
                true => StashEnd::Popped,
                false => StashEnd::Applied,
            },
            stash: Some(entry),
            files,
            dropped: u64::from(pop),
        })
    }
    /// Let `stash@{n}` go, or with None every entry. What only they held is unused then.
    pub fn stash_drop(&mut self, n: Option<u64>) -> Result<Stashed> {
        self.mutation()?;
        let entry = n.map(|n| self.stash_entry(n)).transpose()?;
        let mut state = self.state.clone();
        let dropped = match n {
            Some(n) => {
                state.stash.remove(n as usize);
                1
            }
            None => std::mem::take(&mut state.stash).len() as u64,
        };
        if dropped != 0 {
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?
        }
        Ok(Stashed {
            end: StashEnd::Dropped,
            stash: entry,
            files: Vec::new(),
            dropped,
        })
    }
    /// Start a branch at the commit that `stash@{n}` was made on, go there, and bring
    /// the stash back with its index. There it always fits.
    pub fn stash_branch(&mut self, name: &str, n: u64) -> Result<Stashed> {
        let (base, _) = self.stash_revs(n)?;
        // Check the working files and both extra parents before moving HEAD.
        if !self.forgotten.is_empty() {
            let stash = self.stashed(n)?;
            self.whole_at(stash)?;
            for id in self.commit_obj(stash)?.merged {
                self.whole_at(id)?;
            }
        }
        self.switch_to(Start::New(name, Some(&base)), false)?;
        self.stash_apply(n, true, true)
    }
}
