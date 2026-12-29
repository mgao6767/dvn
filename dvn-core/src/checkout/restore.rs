use super::{Goal, Selection};
use crate::{Error, FileState, Repo, Restored, Result, format::*, lock::Version, model::*};
use std::collections::BTreeSet;

/// The public checkout operations take no path arguments to mean all files.
fn requested(paths: &[String]) -> Selection<'_> {
    match paths {
        [] => Selection::All,
        _ => Selection::Paths(paths),
    }
}

impl Repo {
    pub fn checkout(&mut self, rev: &str, selected: &[String], force: bool) -> Result<Restored> {
        self.worktree()?;
        self.mutation()?;
        let target = self.version(rev)?;
        self.restore_revision(rev, target, requested(selected), force)
    }
    fn restore_revision(
        &mut self,
        rev: &str,
        target: Version,
        selected: Selection<'_>,
        force: bool,
    ) -> Result<Restored> {
        let files = self.install(&target, selected, force, Goal::Revision(rev))?;
        Ok(Restored {
            from: target.from,
            commit: None,
            undone: None,
            files,
        })
    }
    /// Make files what a revision has, whatever they hold now. A name stands for a file,
    /// or for every file in a folder, and an empty name for every file. A file that the
    /// revision does not have is removed and no longer tracked.
    pub fn restore_from(&mut self, rev: &str, specs: &[String], force: bool) -> Result<Restored> {
        if specs.is_empty() || specs.iter().any(|spec| spec.is_empty()) {
            return self.checkout(rev, &[], force);
        }
        self.worktree()?;
        self.mutation()?;
        let target = self.version(rev)?;
        let selected = self.selected(rev, &target.tree, specs)?;
        self.restore_revision(rev, target, Selection::Paths(&selected), force)
    }
    /// Make working files what a revision has, or without one what the index has, whatever
    /// they hold now. The index stays as it is: the files then differ from it, or are as
    /// it has them.
    pub fn restore_worktree(&mut self, rev: Option<&str>, specs: &[String]) -> Result<Restored> {
        self.worktree()?;
        self.mutation()?;
        let from_index = rev.is_none();
        let rev = rev.unwrap_or(crate::index::INDEX);
        let target = self.version(rev)?;
        let selected = match specs.iter().any(|spec| spec.is_empty()) {
            true => {
                let all = target.tree.keys().chain(self.state.tracked.keys());
                all.cloned().collect::<BTreeSet<_>>().into_iter().collect()
            }
            false => self.selected(rev, &target.tree, specs)?,
        };
        // A named version can override even :index. Otherwise the
        // default source already holds the whole index.
        let index = if rev == crate::index::INDEX && !target.named {
            &target.tree
        } else {
            &self.index()?
        };
        let mut chosen = Vec::new();
        let open = self.state.merge.as_ref().map(|merge| &merge.conflicts);
        for p in selected {
            // The index has no one content for an unmerged file.
            if from_index && open.is_some_and(|open| open.contains_key(&p)) {
                if !specs.contains(&p) {
                    continue;
                }
                let word = crate::word(&p);
                return Err(Error::conflict(format!("{p} is unmerged"))
                    .named("unmerged")
                    .about(p.clone())
                    .next(
                        "take it as it is here",
                        format!("dvn restore --ours -- {word}"),
                    )
                    .next(
                        "take it as the other side has it",
                        format!("dvn restore --theirs -- {word}"),
                    ));
            }
            // A tracked path may have no stored content to go back to.
            match target.tree.contains_key(&p) || index.contains_key(&p) {
                true => chosen.push(p),
                false if specs.contains(&p) => return Err(self.no_file(rev, &p)),
                false => {}
            }
        }
        // All files of a folder may have been left out. No state needs publishing.
        let files = match chosen.is_empty() {
            true => Vec::new(),
            false => self.install(
                &target,
                Selection::Paths(&chosen),
                true,
                Goal::Worktree(rev),
            )?,
        };
        Ok(Restored {
            from: target.from,
            commit: None,
            undone: None,
            files,
        })
    }
    /// The files that names stand for: a file, or every file in a folder.
    fn selected(&self, rev: &str, target: &Tree, specs: &[String]) -> Result<Vec<String>> {
        let base = self.base_tree()?;
        let mut selected = BTreeSet::new();
        let mut found = Vec::new();
        for spec in specs {
            let matcher = crate::paths::Pathspec::new(spec)?;
            // Check each argument before combining its matches with earlier ones.
            matcher.select(target, &mut found);
            matcher.select(&base, &mut found);
            matcher.select(&self.state.tracked, &mut found);
            if found.is_empty() {
                if matcher.pattern() {
                    return Err(self.no_file(rev, spec));
                }
                selected.insert(spec);
            }
            selected.extend(found.drain(..));
        }
        Ok(selected.into_iter().cloned().collect())
    }
    /// Restore the files that the lock names, and track exactly these. With a selection,
    /// the others stay as they are.
    ///
    /// Content that some commit holds is replaced, and all other content only with `force`.
    /// A file that is not tracked is taken over if it has the right content already.
    pub fn checkout_lock(&mut self, selected: &[String], force: bool) -> Result<Restored> {
        self.worktree()?;
        self.mutation()?;
        let target = self.lock_version()?;
        let files = self.install(&target, requested(selected), force, Goal::Lock)?;
        Ok(Restored {
            from: target.from,
            commit: None,
            undone: None,
            files,
        })
    }
    /// Move `HEAD` to this branch and commit, and put the files of the commit in place.
    pub(crate) fn move_head(
        &mut self,
        head: Option<String>,
        tip: Option<Id>,
        force: bool,
        action: String,
    ) -> Result<Vec<(String, FileState)>> {
        self.switch_head(head, tip, force, None, Some(action))
    }
    pub(crate) fn switch_head(
        &mut self,
        head: Option<String>,
        tip: Option<Id>,
        force: bool,
        follows: Option<(String, String)>,
        action: Option<String>,
    ) -> Result<Vec<(String, FileState)>> {
        let from = tip.map_or_else(|| "no commit".to_string(), |tip| hex(&tip));
        let target = self.committed(from, self.tree(tip)?);
        let set = |state: &mut State| {
            if let (Some(name), Some(up)) = (&head, &follows) {
                state.settings.upstreams.insert(name.clone(), up.clone());
            }
        };
        self.install_as(
            &target,
            Selection::All,
            force,
            Goal::With(&Goal::Switch(&head, tip), &set),
            action,
        )
    }
    /// Undo what a commit changed, in a new commit after `HEAD`. A file that the commit
    /// changed must still be as the commit left it.
    pub fn revert(&mut self, rev: &str) -> Result<Restored> {
        self.worktree()?;
        self.mutation()?;
        self.not_merging()?;
        let id = self.resolve(rev)?;
        let c = self.commit_obj(id)?;
        if !c.merged.is_empty() {
            return Err(Error::invalid(format!(
                "{rev} is a merge, and a revert undoes a commit with one parent"
            ))
            .named("unsupported")
            .next("go back to a commit before it", "dvn reset --hard REV"));
        }
        if c.parent.is_none() && self.locked()?.is_some() {
            return Err(
                Error::invalid("the first commit has nothing before it to go back to")
                    .named("unknown-revision")
                    .next("list the commits", "dvn log"),
            );
        }
        let from = c
            .parent
            .map_or_else(|| crate::index::EMPTY.to_string(), |id| hex(&id));
        let current = self.history_tip()?;
        let head = self.tree(current)?;
        let latest = Some(id) == current;
        if let Some(lock) = self.locked()? {
            if !latest {
                return Err(Error::invalid(
                    "with dvn.lock, only the latest commit can be reverted",
                )
                .next("undo the latest commit", "dvn revert HEAD"));
            }
            if tree_id(&lock.tree()?)? != c.tree {
                // It may be the work of another branch.
                return Err(Error::conflict(
                    "the last commit is not the one that dvn.lock names, so undoing it would change other data",
                )
                .next("list the commits", "dvn log"));
            }
        }
        let manifests = self.db.join("manifests");
        let (tree, conflicts) = self.replay(&c, &head, true)?;
        if let Some((p, _)) = conflicts.first_key_value() {
            return Err(Error::conflict(format!(
                    "{p} was changed again after the commit {}, so what that commit did to it cannot be undone alone",
                    &hex(&id)[..12]
                ))
                .named("conflict")
                .about(p.clone())
                .next("see the commits that changed it", format!("dvn log -- {}", crate::word(p))));
        }
        if tree == head {
            return Err(Error::invalid(format!(
                "nothing is left to undo: every file that the commit {} changed is as it was before it",
                &hex(&id)[..12]
            ))
            .named("nothing-to-undo")
            .next("list the commits", "dvn log"));
        }
        let tree_id = save_tree(&manifests, &tree)?;
        let target = self.committed(from.clone(), tree);
        // The new commit would name a content that nothing holds.
        if let Some((p, id)) = target.tree.iter().find(|(_, id)| target.lacks(Some(**id))) {
            return Err(self.lacking(Some(*id), p, &target.from));
        }
        let files = self.install(&target, Selection::All, false, Goal::Revert(tree_id, id))?;
        if self.locked()?.is_some() {
            let seen = self.known()?.seen;
            self.follow(&target.tree, self.state.tip, seen, target.tree.clone())?;
        }
        Ok(Restored {
            from,
            commit: self.state.tip.map(|tip| hex(&tip)),
            undone: (!latest).then(|| hex(&id)),
            files,
        })
    }
}
