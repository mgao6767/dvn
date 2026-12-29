//! Select and validate the commits to replay before moving HEAD.
use super::{Plan, SequenceEnd, Sequenced};
use crate::{
    Error, Repo, Result,
    checkout::{Goal, Selection},
    format::{Id, hex},
    history::History,
    model::{Commit, EDIT, FIXUP, PICK, SQUASH, Sequence, State, changes, load_tree},
    names::Start,
    reflog::subject,
};
use std::collections::{BTreeSet, HashSet};

type Patch = Vec<(String, Option<Id>, Option<Id>)>;

/// Only the commits offered to the editor are eligible. All names with
/// one prefix are adjacent. A second match makes the word ambiguous.
fn resolve(names: &[(&str, &Id)], word: &str) -> Option<Id> {
    if word.len() < 8 {
        return None;
    }
    let first = names.partition_point(|&(name, _)| name < word);
    let mut matches = names[first..]
        .iter()
        .take_while(|(name, _)| name.starts_with(word));
    let &(_, id) = matches.next()?;
    matches.next().is_none().then_some(*id)
}

impl Repo {
    // Compare complete changes, including both file IDs. Even insignificant
    // differences in a printed table can be significant in the original bytes.
    fn patch(&self, commit: &Commit) -> Result<Patch> {
        let before = self.tree(commit.parent)?;
        let after = load_tree(&self.db.join("manifests"), commit.tree)?;
        Ok(changes(&before, &after)
            .map(|(p, a, b)| (p.clone(), a, b))
            .collect())
    }

    fn rebase_order(&self, upstream: Id, tip: Id) -> Result<(Vec<Id>, bool)> {
        let (left, right) = History::sides(self, upstream, tip)?;
        let (mut todo, mut straight) = (Vec::new(), true);
        if right.is_empty() {
            return Ok((todo, straight));
        }
        // As in rev-list --cherry-pick, index the smaller side.
        let (small, large) = if left.len() < right.len() {
            (&left, &right)
        } else {
            (&right, &left)
        };
        let mut patches = HashSet::new();
        for &id in small {
            let commit = self.commit_obj(id)?;
            if commit.merged.is_empty() {
                patches.insert(self.patch(&commit)?);
            }
        }
        let mut common = HashSet::new();
        if !patches.is_empty() {
            for &id in large {
                let commit = self.commit_obj(id)?;
                if commit.merged.is_empty() {
                    let patch = self.patch(&commit)?;
                    if patches.remove(&patch) {
                        common.insert(patch);
                        if patches.is_empty() {
                            break;
                        }
                    }
                }
            }
        }
        for &id in right.iter().rev() {
            let commit = self.commit_obj(id)?;
            if !commit.merged.is_empty()
                || (!common.is_empty() && common.contains(&self.patch(&commit)?))
            {
                straight = false;
            } else {
                todo.push(id);
            }
        }
        Ok((todo, straight))
    }

    fn edit_rebase(&self, todo: &[Id], plan: Plan<'_>, name: &str) -> Result<(Vec<Id>, Vec<u8>)> {
        let mut listed = Vec::with_capacity(todo.len());
        for id in todo {
            listed.push((hex(id), subject(&self.commit_obj(*id)?.message)))
        }
        let choices = plan(&listed)?;
        // Keep the editor's order separate from the order used for lookup.
        let mut names: Vec<_> = listed.iter().map(|(id, _)| id.as_str()).zip(todo).collect();
        names.sort_unstable_by_key(|&(name, _)| name);
        let wrong = |why: String| Error::invalid(why).named("usage");
        let (mut steps, mut once) = (Vec::new(), BTreeSet::new());
        for (step, word) in choices {
            let Some(id) = resolve(&names, &word) else {
                return Err(wrong(format!(
                    "{word} is none of the commits that are rebased, or more than one of them"
                )));
            };
            if !once.insert(id) {
                return Err(wrong(format!("the commit {word} is listed twice")));
            }
            if step > EDIT {
                return Err(wrong(format!("{step} is no step of a rebase")));
            }
            if steps.is_empty() && matches!(step, SQUASH | FIXUP) {
                return Err(wrong(format!(
                    "the commit {word} comes first, so there is none before it to make it one with"
                )));
            }
            steps.push((id, step))
        }
        if steps.is_empty() {
            return Err(
                Error::invalid("no commit is left in the list, so nothing was done")
                    .named("usage")
                    .next(
                        "to take the branch back to where it starts",
                        format!("dvn reset --hard {name}"),
                    ),
            );
        }
        Ok(steps.into_iter().unzip())
    }

    /// Put the commits of the branch of `HEAD` that do not lead to `upstream` after
    /// `onto`, or after `upstream` itself: each is applied there as a new commit, and at
    /// the end the branch names the last of them. Merges are left out, as in Git: what
    /// they brought in is applied commit by commit. Without `upstream` it is the branch
    /// that this one follows. With `branch`, that branch is switched to first.
    pub fn rebase(
        &mut self,
        upstream: Option<&str>,
        onto: Option<&str>,
        branch: Option<&str>,
    ) -> Result<Sequenced> {
        self.rebase_with(upstream, onto, branch, None)
    }
    /// The same, where `plan` says what is done with each commit. It gets the commits
    /// that would be applied, each with its ID and the first line of its message, the
    /// oldest first, and returns those that are applied, in their order, each with
    /// `PICK`, `SQUASH`, `FIXUP` or `EDIT`. A commit that it leaves out is dropped.
    pub fn rebase_with(
        &mut self,
        upstream: Option<&str>,
        onto: Option<&str>,
        branch: Option<&str>,
        plan: Option<Plan<'_>>,
    ) -> Result<Sequenced> {
        self.worktree()?;
        self.mutation()?;
        self.leads()?;
        self.not_merging()?;
        // Resolve all input revisions against the original checkout. An
        // invalid revision or plan must leave even the reflog untouched.
        let tip = match branch {
            Some(name) => self
                .state
                .branch(name)
                .ok_or_else(|| self.no_branch(name))?,
            None => self.state.tip.ok_or_else(|| {
                Error::invalid("there are no commits yet").named("unknown-revision")
            })?,
        };
        let name = match (upstream, branch.or(self.state.head.as_deref())) {
            (Some(upstream), _) => upstream.to_string(),
            (None, Some(branch)) => match self.state.settings.upstreams.get(branch) {
                Some((remote, theirs)) => format!("{remote}/{theirs}"),
                None => {
                    return Err(Error::invalid(format!(
                        "the branch {branch} follows no branch, so say what to rebase onto"
                    ))
                    .named("no-upstream")
                    .next("name it", "dvn rebase NAME")
                    .next(
                        "or say which branch this one follows",
                        "dvn branch -u REMOTE/BRANCH",
                    ));
                }
            },
            (None, None) => {
                return Err(
                    Error::invalid("HEAD is on no branch, so say what to rebase onto")
                        .named("no-upstream")
                        .next("name it", "dvn rebase NAME"),
                );
            }
        };
        let upstream = self.resolve(&name)?;
        let onto = match onto {
            Some(onto) => self.resolve(onto)?,
            None => upstream,
        };
        let status = self.status(true)?;
        if let Some((p, _)) = status.staged.first().or(status.unstaged.first()) {
            return Err(Error::conflict(format!(
                "{p} has changes that are not committed, and a rebase starts from the last commit"
            ))
            .named("pending-changes")
            .about(p.clone())
            .next("commit them first", "dvn commit -a -m \"...\"")
            .next("or put them aside", "dvn stash"));
        }
        let (mut todo, straight) = self.rebase_order(upstream, tip)?;
        let mut how = Vec::new();
        let told = plan.is_some() && !todo.is_empty();
        if let Some(plan) = plan.filter(|_| told) {
            (todo, how) = self.edit_rebase(&todo, plan, &name)?;
        }
        if let Some(branch) = branch {
            self.switch_to(Start::Branch(branch), false)?;
        }
        let Some(first) = todo.first() else {
            // The branch has nothing of its own.
            if tip == onto {
                return Ok(self.sequenced(true, SequenceEnd::UpToDate, Vec::new()));
            }
            let action = format!("rebase (finish): moving to {}", hex(&onto));
            self.move_head(self.state.head.clone(), Some(onto), false, action)?;
            self.original_head(tip);
            return Ok(self.sequenced(true, SequenceEnd::Forward, Vec::new()));
        };
        if !told && straight && self.commit_obj(*first)?.parent == Some(onto) {
            return Ok(self.sequenced(true, SequenceEnd::UpToDate, Vec::new()));
        }
        let sequence = Sequence {
            from: tip,
            rebase: Some((self.state.head.clone(), onto)),
            done: 0,
            todo,
            how,
            now: PICK,
        }
        .tidy();
        // `HEAD` leaves the branch, which keeps its commits until all are applied.
        let set = |state: &mut State| state.sequence = Some(sequence.clone());
        let action = format!("rebase (start): checkout {}", hex(&onto));
        let target = self.committed(hex(&onto), self.tree(Some(onto))?);
        let goal = Goal::Switch(&None, Some(onto));
        self.install_as(
            &target,
            Selection::All,
            false,
            Goal::With(&goal, &set),
            Some(action),
        )?;
        self.original_head(tip);
        self.ended(sequence, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prefix_must_name_exactly_one_offered_commit() {
        let ids = [[0; 32], [1; 32], [2; 32]];
        let names = [
            ("123456780000", &ids[0]),
            ("12345678ffff", &ids[1]),
            ("abcdefff1111", &ids[2]),
        ];
        assert_eq!(resolve(&names, "12345678"), None);
        assert_eq!(resolve(&names, "123456780"), Some(ids[0]));
        assert_eq!(resolve(&names, "12345678ffff"), Some(ids[1]));
        assert_eq!(resolve(&names, "abcdefff"), Some(ids[2]));
        for word in ["abcdef", "123456790", "abcdefff11110", "ffffffff"] {
            assert_eq!(resolve(&names, word), None);
        }
    }
}
