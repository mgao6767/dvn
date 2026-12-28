//! Cherry-pick and rebase: commits that are applied one after the other, each as a new
//! commit after `HEAD`.
use crate::{
    Error, Head, Repo, Result, Unmerged, bad,
    checkout::Goal,
    format::*,
    history::History,
    merge::{Conflicts, three_way},
    model::{
        Commit, EDIT, FIXUP, Merging, PICK, SQUASH, Sequence, State, Tree, load_tree, save_tree,
    },
    names::Start,
    reflog::subject,
};
use std::collections::{BTreeSet, HashSet};

type Patch = Vec<(String, Option<Id>, Option<Id>)>;

impl Repo {
    /// Apply one commit in either direction. A root has the empty tree as its parent.
    pub(crate) fn replay(
        &self,
        commit: &Commit,
        head: &Tree,
        reverse: bool,
    ) -> Result<(Tree, Conflicts)> {
        let before = self.tree(commit.parent)?;
        let after = load_tree(&self.db.join("manifests"), commit.tree)?;
        let (base, side) = if reverse {
            (after, before)
        } else {
            (before, after)
        };
        Ok(three_way(&[base], head, &side))
    }

    // Compare complete changes, including both file IDs. Even insignificant
    // differences in a printed table can be significant in the original bytes.
    fn patch(&self, commit: &Commit) -> Result<Patch> {
        let before = self.tree(commit.parent)?;
        let after = load_tree(&self.db.join("manifests"), commit.tree)?;
        let paths: BTreeSet<_> = before.keys().chain(after.keys()).collect();
        Ok(paths
            .into_iter()
            .filter_map(|p| {
                let (a, b) = (before.get(p), after.get(p));
                (a != b).then(|| (p.clone(), a.copied(), b.copied()))
            })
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
}

/// How a cherry-pick or a rebase stands after a command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SequenceEnd {
    /// A rebase waits after a commit that it was told to stop at.
    Paused,
    /// Every commit is applied.
    Done,
    /// A commit changed files that were changed here as well. It is open until they are
    /// settled.
    Stopped,
    /// The branch was where it was asked to be.
    UpToDate,
    /// The branch had no commit of its own, and went to the other commit.
    Forward,
    /// All is as it was before the first commit was applied.
    Aborted,
}
/// A commit that was applied, or passed over because what it does is here already.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Applied {
    pub from: String,
    /// The new commit. None if the commit was passed over.
    pub commit: Option<String>,
    pub subject: String,
}
/// What a cherry-pick or a rebase did.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Sequenced {
    pub rebase: bool,
    pub end: SequenceEnd,
    pub head: Head,
    pub commits: Vec<Applied>,
    /// The commit that stopped.
    pub stopped: Option<String>,
    /// How many commits are still to be applied after it.
    pub left: u64,
    pub unmerged: Vec<(String, Unmerged)>,
}
/// A cherry-pick or a rebase that is under way, for `status`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Sequencing {
    pub rebase: bool,
    pub done: u64,
    pub left: u64,
    /// For a rebase, the branch that is rebased, if `HEAD` named one, and the commit
    /// that its commits are put after.
    pub branch: Option<String>,
    pub onto: Option<String>,
    /// The commit that stopped and is open.
    pub stopped: Option<String>,
}
/// What says how a rebase goes: see [`Repo::rebase_with`].
pub type Plan<'a> = &'a mut dyn FnMut(&[(String, String)]) -> Result<Vec<(u8, String)>>;
fn words(rebase: bool) -> (&'static str, &'static str) {
    match rebase {
        true => ("rebase", "dvn rebase"),
        false => ("cherry-pick", "dvn cherry-pick"),
    }
}
impl Repo {
    /// The cherry-pick or the rebase that is under way.
    pub fn sequencing(&self) -> Option<Sequencing> {
        let sequence = self.state.sequence.as_ref()?;
        let stopped = self.state.merge.as_ref().map(|merge| hex(&merge.theirs));
        let rebase = sequence.rebase.as_ref();
        Some(Sequencing {
            rebase: rebase.is_some(),
            // The commit that stopped is not done yet.
            done: sequence.done - u64::from(stopped.is_some()).min(sequence.done),
            left: sequence.todo.len() as u64,
            branch: rebase.and_then(|(branch, _)| branch.clone()),
            onto: rebase.map(|(_, onto)| hex(onto)),
            stopped,
        })
    }
    /// The open sequence, if it is of this kind.
    fn sequence_of(&self, rebase: bool) -> Result<Sequence> {
        match &self.state.sequence {
            Some(sequence) if sequence.rebase.is_some() == rebase => Ok(sequence.clone()),
            Some(_) => Err(self
                .not_merging()
                .err()
                .unwrap_or_else(|| bad("no sequence"))),
            None if self.state.merge.is_some() => {
                Err(self.not_merging().err().unwrap_or_else(|| bad("no merge")))
            }
            None => Err(Error::invalid(match rebase {
                true => "there is no rebase under way",
                false => "there is no cherry-pick under way",
            })
            .named(match rebase {
                true => "no-rebase",
                false => "no-cherry-pick",
            })
            .next("see where things are", "dvn status")),
        }
    }
    /// An error that leaves a sequence open says how to go on.
    fn open_still(&self, e: Error) -> Error {
        match &self.state.sequence {
            Some(sequence) => {
                let (_, command) = words(sequence.rebase.is_some());
                e.next("then go on", format!("{command} --continue"))
                    .next("or go back to before it", format!("{command} --abort"))
            }
            None => e,
        }
    }
    fn sequenced(&self, rebase: bool, end: SequenceEnd, commits: Vec<Applied>) -> Sequenced {
        let open = self.state.sequence.as_ref();
        Sequenced {
            rebase,
            end,
            head: self.head(),
            commits,
            stopped: match end {
                SequenceEnd::Stopped => self.state.merge.as_ref().map(|m| hex(&m.theirs)),
                _ => None,
            },
            left: open.map_or(0, |sequence| sequence.todo.len() as u64),
            unmerged: self.unmerged(),
        }
    }
    /// Apply the commits that are left, each as a commit after `HEAD`, until one stops
    /// at files that both sides changed or none is left. Each commit is one new state, in
    /// which the commit is made and is no longer among those to come.
    fn advance(
        &mut self,
        mut sequence: Sequence,
        commits: &mut Vec<Applied>,
    ) -> Result<SequenceEnd> {
        let rebase = sequence.rebase.is_some();
        while let Some(&from) = sequence.todo.first() {
            let tip = self
                .state
                .tip
                .ok_or_else(|| bad("a sequence without a commit"))?;
            let commit = self.commit_obj(from)?;
            let head = self.tree(Some(tip))?;
            let (result, conflicts) = self.replay(&commit, &head, false)?;
            let about = subject(&commit.message);
            let how = sequence.how.first().copied().unwrap_or(PICK);
            // Only a commit that this rebase made is made one with the next.
            let made = sequence
                .rebase
                .as_ref()
                .is_some_and(|(_, onto)| *onto != tip);
            let meld = match how {
                SQUASH | FIXUP if made => how,
                _ => PICK,
            };
            let next = Sequence {
                done: sequence.done + 1,
                todo: sequence.todo[1..].to_vec(),
                how: sequence.how.iter().skip(1).copied().collect(),
                now: PICK,
                ..sequence.clone()
            }
            .tidy();
            let empty = conflicts.is_empty() && result == head;
            if empty && rebase {
                // What the commit does is here already. Nothing is written: a state that
                // still names the commit passes over it again.
                commits.push(Applied {
                    from: hex(&from),
                    commit: None,
                    subject: about,
                });
                sequence = next;
                continue;
            }
            let all: BTreeSet<&String> = head.keys().chain(result.keys()).collect();
            let mut selected: BTreeSet<String> = all
                .into_iter()
                .filter(|p| head.get(*p) != result.get(*p))
                .cloned()
                .collect();
            selected.extend(conflicts.keys().filter(|p| head.contains_key(*p)).cloned());
            let selected: Vec<String> = selected.into_iter().collect();
            let open = empty || !conflicts.is_empty();
            let merging = Merging {
                theirs: from,
                message: commit.message.clone(),
                conflicts,
            };
            let tree = match open {
                true => None,
                false => Some(save_tree(&self.db.join("manifests"), &result)?),
            };
            // A cherry-pick that has applied its last commit is over with that commit.
            let after = match open || rebase || !next.todo.is_empty() {
                true if open => Some(Sequence {
                    now: if how == EDIT { EDIT } else { meld },
                    ..next.clone()
                }),
                true => Some(next.clone()),
                false => None,
            };
            if rebase {
                self.doing(|| format!("rebase (pick): {about}"))
            }
            let set = |state: &mut State| state.sequence = after.clone();
            let done = match selected.is_empty() {
                false => {
                    let target = self.committed(hex(&from), result);
                    let goal = Goal::Pick(&merging, tree, meld);
                    let done = self.install(&target, &selected, false, Goal::With(&goal, &set));
                    done.map(|_| ())
                }
                // No working file is touched.
                true => (|| {
                    let mut state = self.state.clone();
                    match tree {
                        Some(tree) => {
                            let commit = self.picked(tree, &merging.message, from, meld)?;
                            state.set_tip(Some(commit))
                        }
                        None => state.merge = Some(merging.clone()),
                    }
                    set(&mut state);
                    let key = self.stage_state(&mut state)?;
                    self.switch(key, state)
                })(),
            };
            if let Err(e) = done {
                if let Ok(mut doing) = self.doing.lock() {
                    *doing = None
                }
                return Err(self.open_still(e));
            }
            if open {
                return Ok(SequenceEnd::Stopped);
            }
            commits.push(Applied {
                from: hex(&from),
                commit: self.state.tip.map(|tip| hex(&tip)),
                subject: about,
            });
            sequence = next;
            if how == EDIT {
                return Ok(SequenceEnd::Paused);
            }
        }
        // All are applied. The branch of a rebase gets them now, and `HEAD` names it again.
        if self.state.sequence.is_some() {
            let mut state = self.state.clone();
            state.sequence = None;
            if let Some((Some(branch), _)) = &sequence.rebase {
                state.set_head(Some(branch.clone()), state.tip);
                self.doing(|| format!("rebase (finish): returning to refs/heads/{branch}"))
            }
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?
        }
        Ok(SequenceEnd::Done)
    }
    fn ended(&mut self, sequence: Sequence, mut commits: Vec<Applied>) -> Result<Sequenced> {
        let rebase = sequence.rebase.is_some();
        let end = self.advance(sequence, &mut commits)?;
        Ok(self.sequenced(rebase, end, commits))
    }
    /// The commits that revisions name, each with one parent: a revision, or `A..B` for
    /// those that lead to B and not to A, the oldest first.
    fn picks(&self, revs: &[String]) -> Result<Vec<Id>> {
        let mut all = Vec::new();
        let one = |id: Id| -> Result<Id> {
            match self.commit_obj(id)?.merged.is_empty() {
                true => Ok(id),
                false => Err(Error::invalid(format!(
                    "{} is a merge, and a cherry-pick takes commits with one parent",
                    &hex(&id)[..12]
                ))
                .named("unsupported")),
            }
        };
        for rev in revs {
            match crate::RevisionRange::parse(rev) {
                Some(crate::RevisionRange {
                    from,
                    to,
                    symmetric: false,
                }) => {
                    let mut range = History::range(self, self.resolve(from)?, self.resolve(to)?)?;
                    range.reverse();
                    if range.is_empty() {
                        return Err(Error::invalid(format!("{rev} names no commit"))
                            .named("unknown-revision"));
                    }
                    for id in range {
                        all.push(one(id)?)
                    }
                }
                Some(_) => {
                    return Err(Error::invalid(format!(
                        "{rev} is no range for a cherry-pick: expected A..B"
                    ))
                    .named("unknown-revision"));
                }
                None => all.push(one(self.resolve(rev)?)?),
            }
        }
        Ok(all)
    }
    /// Apply what commits changed, each as a new commit after `HEAD` with the message and
    /// the author of its commit. A commit whose changes are here already is passed over.
    /// One that changed a file that was changed here as well stops, and stays open until
    /// the file is settled with `add`.
    pub fn cherry_pick(&mut self, revs: &[String]) -> Result<Sequenced> {
        self.worktree()?;
        self.mutation()?;
        self.leads()?;
        self.not_merging()?;
        let tip = self
            .state
            .tip
            .ok_or_else(|| Error::invalid("there are no commits yet").named("unknown-revision"))?;
        let todo = self.picks(revs)?;
        if self.index()? != self.tree(Some(tip))? {
            return Err(Error::conflict(
                "files are staged, and a cherry-pick starts from the last commit",
            )
            .named("pending-changes")
            .next("commit them first", "dvn commit -m \"...\"")
            .next("or take them out of the index", "dvn restore --staged ."));
        }
        let sequence = Sequence {
            from: tip,
            rebase: None,
            done: 0,
            todo,
            how: Vec::new(),
            now: PICK,
        };
        self.ended(sequence, Vec::new())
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
            let mut listed = Vec::new();
            for id in &todo {
                listed.push((hex(id), subject(&self.commit_obj(*id)?.message)))
            }
            let wrong = |why: String| Error::invalid(why).named("usage");
            let (mut steps, mut once) = (Vec::new(), BTreeSet::new());
            for (step, word) in plan(&listed)? {
                let found: Vec<&Id> = todo
                    .iter()
                    .filter(|id| word.len() >= 8 && hex(id).starts_with(&word[..]))
                    .collect();
                let [id] = found[..] else {
                    return Err(wrong(format!(
                        "{word} is none of the commits that are rebased, or more than one of them"
                    )));
                };
                if !once.insert(*id) {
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
                steps.push((step, *id))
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
            todo = steps.iter().map(|(_, id)| *id).collect();
            how = steps.iter().map(|(step, _)| *step).collect();
        }
        if let Some(branch) = branch {
            self.switch_to(Start::Branch(branch), false)?;
        }
        let Some(first) = todo.first() else {
            // The branch has nothing of its own.
            if tip == onto {
                return Ok(self.sequenced(true, SequenceEnd::UpToDate, Vec::new()));
            }
            self.doing(|| format!("rebase (finish): moving to {}", hex(&onto)));
            self.move_head(self.state.head.clone(), Some(onto), false)?;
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
        let begun = sequence.clone();
        let set = move |state: &mut State| state.sequence = Some(begun.clone());
        self.doing(|| format!("rebase (start): checkout {}", hex(&onto)));
        let target = self.committed(hex(&onto), self.tree(Some(onto))?);
        let goal = Goal::Switch(&None, Some(onto));
        self.install(&target, &[], false, Goal::With(&goal, &set))?;
        self.original_head(tip);
        self.ended(sequence, Vec::new())
    }
    /// Go on with a cherry-pick or a rebase: the commit that stopped is made from what is
    /// staged, and the commits after it are applied.
    pub fn sequence_continue(&mut self, rebase: bool) -> Result<Sequenced> {
        self.worktree()?;
        self.mutation()?;
        let sequence = self.sequence_of(rebase)?;
        let mut commits = Vec::new();
        if let Some(merge) = self.state.merge.clone() {
            self.settled()?;
            let about = subject(&merge.message);
            let head = self.tree(self.state.tip)?;
            let commit = if self.state.index(&head) == head {
                if !rebase {
                    return Ok(self.sequenced(false, SequenceEnd::Stopped, commits));
                }
                // What was settled is what is here already: no commit is left of it.
                let mut state = self.state.clone();
                state.merge = None;
                let key = self.stage_state(&mut state)?;
                self.switch(key, state)?;
                None
            } else {
                if rebase {
                    self.doing(|| format!("rebase (pick): {about}"))
                }
                Some(self.commit_staged(&merge.message)?.id)
            };
            commits.push(Applied {
                from: hex(&merge.theirs),
                commit,
                subject: about,
            });
            // It was to wait after this commit.
            if sequence.now == EDIT {
                return Ok(self.sequenced(rebase, SequenceEnd::Paused, commits));
            }
        }
        self.ended(sequence, commits)
    }
    /// Pass over the commit that stopped: the files that it changed or left unmerged are
    /// again what the last commit has, and the commits after it are applied.
    pub fn sequence_skip(&mut self, rebase: bool) -> Result<Sequenced> {
        self.worktree()?;
        self.mutation()?;
        let sequence = self.sequence_of(rebase)?;
        let (_, command) = words(rebase);
        let Some(merge) = self.state.merge.clone() else {
            return Err(
                Error::invalid("no commit is stopped, so there is none to pass over")
                    .next("go on", format!("{command} --continue")),
            );
        };
        self.undo_open(None)?;
        let commits = vec![Applied {
            from: hex(&merge.theirs),
            commit: None,
            subject: subject(&merge.message),
        }];
        self.ended(sequence, commits)
    }
    /// Go back to before a cherry-pick or a rebase. A cherry-pick may have started
    /// with changes to other files. A rebase starts with a clean working folder.
    pub fn sequence_abort(&mut self, rebase: bool) -> Result<Sequenced> {
        self.worktree()?;
        self.mutation()?;
        let sequence = self.sequence_of(rebase)?;
        let head = match &sequence.rebase {
            Some((branch, _)) => branch.clone(),
            None => self.state.head.clone(),
        };
        let (what, _) = words(rebase);
        let to = match &head {
            Some(branch) => format!("refs/heads/{branch}"),
            None => hex(&sequence.from),
        };
        self.doing(|| format!("{what} (abort): returning to {to}"));
        if rebase {
            let target = self.committed(hex(&sequence.from), self.tree(Some(sequence.from))?);
            let goal = Goal::Switch(&head, Some(sequence.from));
            let set = |state: &mut State| state.sequence = None;
            self.install(&target, &[], true, Goal::With(&goal, &set))?;
        } else {
            self.undo_open(Some(sequence.from))?;
        }
        Ok(self.sequenced(rebase, SequenceEnd::Aborted, Vec::new()))
    }
}
