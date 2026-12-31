//! Cherry-pick and rebase: commits that are applied one after the other, each as a new
//! commit after `HEAD`.
mod rebase;

#[cfg(test)]
#[test]
fn abort_keeps_a_branch_moved_by_an_older_writer() {
    let dir = tempfile::tempdir().unwrap();
    Repo::init(dir.path()).unwrap();
    let mut repo = Repo::open(dir.path(), true).unwrap();
    let file = dir.path().join("a");
    std::fs::write(&file, "base").unwrap();
    repo.track(&["a".into()], true).unwrap();
    repo.commit("base").unwrap();
    std::fs::write(&file, "main").unwrap();
    repo.commit("main").unwrap();
    let main = repo.resolve("main").unwrap();
    repo.switch_to(crate::Start::New("topic", Some("main~1")), false)
        .unwrap();
    std::fs::write(&file, "topic").unwrap();
    repo.commit("topic").unwrap();
    let topic = repo.resolve("topic").unwrap();
    repo.rebase(Some("main"), None, None).unwrap();
    repo.set(|state| {
        state.refs.insert("refs/heads/topic".into(), main);
    })
    .unwrap();
    assert!(repo.sequence_skip(true).is_err());
    repo.sequence_abort(true).unwrap();
    assert_eq!(repo.state.head, None);
    assert_eq!(repo.state.tip, Some(topic));
    assert_eq!(repo.state.branch("topic"), Some(main));
    assert_eq!(std::fs::read(&file).unwrap(), b"topic");
}

use crate::{
    Error, Head, Repo, Result, Unmerged, bad,
    checkout::{Goal, Selection},
    format::*,
    history::History,
    merge::{Conflicts, merge_paths, three_way},
    model::{
        Commit, EDIT, FIXUP, Merging, PICK, SQUASH, Sequence, State, Tree, load_tree, save_tree,
    },
    reflog::subject,
};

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
    fn resuming(&self, rebase: bool) -> Result<Sequence> {
        let sequence = self.sequence_of(rebase)?;
        // An older writer could have changed the branch while we were stopped.
        if let Some((Some(branch), _)) = &sequence.rebase
            && self.state.branch(branch) != Some(sequence.from)
        {
            return Err(
                Error::conflict(format!("the branch {branch} changed during the rebase"))
                    .named("branch-in-use")
                    .next(
                        "return to the original commit with HEAD detached",
                        "dvn rebase --abort",
                    ),
            );
        }
        Ok(sequence)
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
    fn advance(&mut self, sequence: &Sequence, commits: &mut Vec<Applied>) -> Result<SequenceEnd> {
        let rebase = sequence.rebase.is_some();
        let mut unchanged = None;
        for (i, &from) in sequence.todo.iter().enumerate() {
            let tip = self
                .state
                .tip
                .ok_or_else(|| bad("a sequence without a commit"))?;
            let commit = self.commit_obj(from)?;
            let head = match unchanged.take() {
                Some(head) => head,
                None => self.tree(Some(tip))?,
            };
            let (result, conflicts) = self.replay(&commit, &head, false)?;
            let about = subject(&commit.message);
            let empty = conflicts.is_empty() && result == head;
            if empty && rebase {
                // Nothing is written. On a retry the same changes are passed over again.
                unchanged = Some(head);
                commits.push(Applied {
                    from: hex(&from),
                    commit: None,
                    subject: about,
                });
                continue;
            }
            let how = sequence.how.get(i).copied().unwrap_or(PICK);
            // Only a commit that this rebase made is made one with the next.
            let made = sequence
                .rebase
                .as_ref()
                .is_some_and(|(_, onto)| *onto != tip);
            let meld = match how {
                SQUASH | FIXUP if made => how,
                _ => PICK,
            };
            let selected = merge_paths(&head, &result, &conflicts);
            let open = empty || !conflicts.is_empty();
            let merging = Merging {
                theirs: from,
                message: commit.message,
                conflicts,
            };
            let tree = match open {
                true => None,
                false => Some(save_tree(&self.db.join("manifests"), &result)?),
            };
            let stopped = open.then_some(if how == EDIT { EDIT } else { meld });
            let set = |state: &mut State| {
                state.sequence = sequence.remaining(i + 1, stopped);
            };
            let target = self.committed(hex(&from), result);
            let goal = Goal::Pick(&merging, tree, meld);
            self.install(
                &target,
                Selection::Paths(&selected),
                false,
                Goal::With(&goal, &set),
            )
            .map_err(|e| self.open_still(e))?;
            if open {
                return Ok(SequenceEnd::Stopped);
            }
            commits.push(Applied {
                from: hex(&from),
                commit: self.state.tip.map(|tip| hex(&tip)),
                subject: about,
            });
            if how == EDIT {
                return Ok(SequenceEnd::Paused);
            }
        }
        // All are applied. The branch of a rebase gets them now, and `HEAD` names it again.
        if self.state.sequence.is_some() {
            let mut state = self.state.clone();
            state.sequence = None;
            let action = if let Some((Some(branch), _)) = &sequence.rebase {
                state.set_head(Some(branch.clone()), state.tip);
                Some(format!("rebase (finish): returning to refs/heads/{branch}"))
            } else {
                None
            };
            self.save_state(state, action)?
        }
        Ok(SequenceEnd::Done)
    }
    fn ended(&mut self, sequence: Sequence, mut commits: Vec<Applied>) -> Result<Sequenced> {
        let rebase = sequence.rebase.is_some();
        let end = self.advance(&sequence, &mut commits)?;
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
            match self.revision_range(rev)? {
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
    /// Go on with a cherry-pick or a rebase: the commit that stopped is made from what is
    /// staged, and the commits after it are applied.
    pub fn sequence_continue(&mut self, rebase: bool) -> Result<Sequenced> {
        self.worktree()?;
        self.mutation()?;
        let sequence = self.resuming(rebase)?;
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
                self.save_state(state, None)?;
                None
            } else {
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
        let sequence = self.resuming(rebase)?;
        let (_, command) = words(rebase);
        let Some(merge) = self.state.merge.clone() else {
            return Err(
                Error::invalid("no commit is stopped, so there is none to pass over")
                    .next("go on", format!("{command} --continue")),
            );
        };
        self.undo_open(None, None)?;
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
            // Restore the original files without undoing a concurrent ref update.
            Some((branch, _)) => branch
                .clone()
                .filter(|b| self.state.branch(b) == Some(sequence.from)),
            None => self.state.head.clone(),
        };
        let (what, _) = words(rebase);
        let to = match &head {
            Some(branch) => format!("refs/heads/{branch}"),
            None => hex(&sequence.from),
        };
        let action = format!("{what} (abort): returning to {to}");
        if rebase {
            let target = self.committed(hex(&sequence.from), self.tree(Some(sequence.from))?);
            let goal = Goal::Switch(&head, Some(sequence.from));
            let set = |state: &mut State| state.sequence = None;
            self.install_as(
                &target,
                Selection::All,
                true,
                Goal::With(&goal, &set),
                Some(action),
            )?;
        } else {
            self.undo_open(Some(sequence.from), Some(action))?;
        }
        Ok(self.sequenced(rebase, SequenceEnd::Aborted, Vec::new()))
    }
}

impl Sequence {
    /// Save only the steps after this one. A rebase stays open until the branch
    /// moves. A cherry-pick ends with its last commit unless that commit stopped.
    fn remaining(&self, consumed: usize, stopped: Option<u8>) -> Option<Self> {
        let todo = &self.todo[consumed..];
        if todo.is_empty() && stopped.is_none() && self.rebase.is_none() {
            return None;
        }
        Some(
            Self {
                from: self.from,
                rebase: self.rebase.clone(),
                done: self.done + consumed as u64,
                todo: todo.to_vec(),
                how: self.how.iter().skip(consumed).copied().collect(),
                now: stopped.unwrap_or(PICK),
            }
            .tidy(),
        )
    }
}
