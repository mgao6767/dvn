//! Merge the working and staged versions separately. All checks, including
//! whether pop would lose a version, precede the first working file change.
use super::{Saved, Stash, StashEnd, Stashed};
use crate::{
    Error, Repo, Result, bad,
    checkout::{Goal, Selection},
    format::{Id, hex},
    merge::three_way,
    model::{Commit, State, Tree, changed_paths, changes, load_tree},
    names::Start,
};

impl Saved {
    fn read(repo: &Repo, commit: &Commit) -> Result<Self> {
        let broken = || bad("a stash is not as dvn writes it");
        let work = load_tree(&repo.db.join("manifests"), commit.tree)?;
        let staged = repo.tree(Some(*commit.merged.first().ok_or_else(broken)?))?;
        let loose = match commit.merged.get(1) {
            Some(loose) => repo.tree(Some(*loose))?,
            None => Tree::new(),
        };
        Ok(Self {
            index: staged,
            work,
            loose,
        })
    }

    fn check_forgotten_index(&self, repo: &Repo, base: &Tree, name: &str) -> Result<()> {
        if !repo.forgotten.is_empty() {
            for (path, &id) in &self.index {
                if base.get(path) != Some(&id) && repo.forgotten.contains(&id) {
                    return Err(repo.lacking(Some(id), path, &format!("{name}^2")));
                }
            }
        }
        Ok(())
    }

    fn check_pop(&self, base: &Tree, head: &Tree, n: u64, name: &str) -> Result<()> {
        // An edit after add can leave the stash with two versions of a file.
        // Even when the working file went back to the base, the staged one matters.
        for (p, id) in &self.index {
            if base.get(p) == Some(id) || self.work.get(p) == Some(id) || head.get(p) == Some(id) {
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

        Ok(())
    }

    fn merge_work(&self, base: &Tree, head: &Tree, name: &str) -> Result<Tree> {
        let (result, conflicts) = three_way(std::slice::from_ref(base), head, &self.work);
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
        Ok(result)
    }

    fn merge_index(&self, base: &Tree, head: &Tree, name: &str) -> Result<Tree> {
        let (after, conflicts) = three_way(std::slice::from_ref(base), head, &self.index);
        if !conflicts.is_empty() {
            return Err(Error::conflict(format!(
                "what was staged in {name} does not fit the commits since"
            ))
            .named("conflict")
            .next(
                "apply it without the index",
                format!("dvn stash apply {name}"),
            ));
        }
        Ok(after)
    }
}

struct Plan {
    target: Tree,
    selected: Vec<String>,
    added: Vec<(String, Id)>,
    index: Option<Tree>,
}

impl Plan {
    fn new(state: &State, head: &Tree, mut target: Tree, loose: &Tree, name: &str) -> Result<Self> {
        let mut selected: Vec<String> = changed_paths(head, &target).cloned().collect();
        let added = selected
            .iter()
            .filter(|p| !head.contains_key(*p))
            .map(|p| (p.clone(), target[p]))
            .collect();
        for (p, id) in loose {
            if head.contains_key(p) || state.tracked.contains_key(p) {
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
            selected.push(p.clone());
        }
        if !loose.is_empty() {
            selected.sort_unstable();
            selected.dedup();
        }
        Ok(Self {
            target,
            selected,
            added,
            index: None,
        })
    }

    /// Checkout reads every changed working file before publication. An index
    /// version that differs from the working target has no such read.
    fn verify_index(&self, repo: &Repo, head: &Tree, index: &Tree) -> Result<()> {
        let mut staged = changes(head, index)
            .filter_map(|(p, _, new)| Some((p.as_str(), new?)))
            .filter(|(p, id)| self.target.get(*p) != Some(id))
            .peekable();
        if staged.peek().is_some() {
            repo.check_saved(&repo.store()?, staged)?;
        }
        Ok(())
    }

    fn protect(&mut self, state: &State, head: &Tree) -> Result<()> {
        // The stash starts from the last commit, in the index as well.
        let apart = |p: &String| {
            state.staged.contains_key(p) || head.contains_key(p) != state.tracked.contains_key(p)
        };
        let touched = self
            .index
            .iter()
            .flat_map(|after| changed_paths(head, after));
        if let Some(p) = self.selected.iter().chain(touched).find(|p| apart(p)) {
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
        if let Some(after) = &mut self.index {
            // What is staged here and what the stash changes are now known to be
            // disjoint. Keep the removals as well as the additions and changes.
            after.retain(|p, _| !head.contains_key(p) || state.tracked.contains_key(p));
            after.extend(state.staged.clone());
            crate::paths::names(after.keys().chain(self.added.iter().map(|(p, _)| p)))?;
        }
        Ok(())
    }

    fn update(state: &mut State, head: &Tree, index: Option<&Tree>, added: &[(String, Id)]) {
        if let Some(after) = index {
            let was = state.index(head);
            state.set_index(&was, head, after);
        }
        for (p, id) in added {
            state.tracked.entry(p.clone()).or_insert(None);
            // Without --index, a new file must be staged so that it belongs here.
            if index.is_none() {
                state.staged.insert(p.clone(), *id);
            }
        }
    }
}

enum Destination<'a> {
    Here { index: bool, pop: bool },
    Branch(&'a str),
}

impl Repo {
    /// Start a branch at the commit the stash was made on and restore both versions.
    pub fn stash_branch(&mut self, name: &str, n: u64) -> Result<Stashed> {
        self.restore_stash(n, Destination::Branch(name))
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
        self.restore_stash(n, Destination::Here { index, pop })
    }

    fn restore_stash(&mut self, n: u64, destination: Destination<'_>) -> Result<Stashed> {
        self.worktree()?;
        self.mutation()?;
        self.leads()?;
        self.not_merging()?;
        let id = self.stashed(n)?;
        let commit = self.commit_obj(id)?;
        let parent = Saved::base(&commit)?;
        let base = self.tree(Some(parent))?;
        let saved = Saved::read(self, &commit)?;
        let name = format!("stash@{{{n}}}");
        let (head, plan, pop) = match destination {
            Destination::Here { index, pop } => {
                if index || pop {
                    saved.check_forgotten_index(self, &base, &name)?;
                }
                let head = self.tree(self.state.tip)?;
                let work = saved.merge_work(&base, &head, &name)?;
                let mut plan = Plan::new(&self.state, &head, work, &saved.loose, &name)?;
                if index {
                    let after = saved.merge_index(&base, &head, &name)?;
                    plan.verify_index(self, &head, &after)?;
                    plan.index = Some(after);
                }
                plan.protect(&self.state, &head)?;
                if pop && !index {
                    saved.check_pop(&base, &head, n, &name)?;
                }
                (head, plan, pop)
            }
            Destination::Branch(branch) => {
                if !self.forgotten.is_empty() {
                    self.whole_at(id)?;
                    for &other in &commit.merged {
                        self.whole_at(other)?;
                    }
                }
                saved.verify(self, &self.state, &base)?;
                self.switch_to(Start::New(branch, Some(&hex(&parent))), false)?;
                // At the original base the saved trees need no three-way merge.
                let mut plan = Plan::new(&self.state, &base, saved.work, &saved.loose, &name)?;
                plan.index = Some(saved.index);
                plan.protect(&self.state, &base)?;
                (base, plan, true)
            }
        };
        let entry = Self::describe_stash(n, id, commit);
        self.install_stash(&name, entry, &head, plan, pop)
    }

    fn install_stash(
        &mut self,
        name: &str,
        entry: Stash,
        head: &Tree,
        plan: Plan,
        pop: bool,
    ) -> Result<Stashed> {
        let set = |state: &mut State| {
            Plan::update(state, head, plan.index.as_ref(), &plan.added);
            if pop {
                state.stash.remove(entry.n as usize);
            }
        };
        let target = self.committed(name.to_owned(), plan.target);
        let goal = Goal::Worktree(name);
        let files = self.install(
            &target,
            Selection::Paths(&plan.selected),
            false,
            Goal::With(&goal, &set),
        )?;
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
}
