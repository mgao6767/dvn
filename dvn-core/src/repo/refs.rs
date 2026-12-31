//! Publish the new state and update references under the repository lock.
use super::{Journal, Repo, Transaction};
use crate::{Error, Result, bad, format::*, model::*, pages::Level};
use std::fs;

/// One immutable candidate for HEAD. Keep the state, its disk ID and
/// the generation it was based on together until the writer publishes.
pub(crate) struct StagedState {
    base: Id,
    id: Id,
    state: State,
    journal: Option<Journal>,
}

impl StagedState {
    pub(crate) fn id(&self) -> Id {
        self.id
    }

    pub(crate) fn state(&self) -> &State {
        &self.state
    }

    pub(crate) fn record_journal(
        &mut self,
        repo: &Repo,
        kind: Transaction,
        bytes: &[u8],
    ) -> Result<Journal> {
        let journal = kind.record(repo, bytes)?;
        self.journal = Some(journal);
        Ok(journal)
    }

    pub(crate) fn verify(&self, repo: &Repo) -> Result<()> {
        if repo.state_id != self.base {
            return Err(
                Error::conflict("the staged state is out of date. Reopen the repository")
                    .named("repository-busy"),
            );
        }
        // A second writer may have collected the candidate while leaving
        // both our old state and the original lock file in place.
        let record = repo.db.join("states").join(hex(&self.id));
        unframe(&read_small(&record)?, b'S', Some(self.id))?;
        repo.check_transaction(self.journal)
    }
}

impl Repo {
    /// Most updates can publish immediately. Only checkouts and transfers
    /// need to hold the staged state while they finish other work.
    pub(crate) fn save_state(&mut self, state: State, action: Option<String>) -> Result<()> {
        let staged = self.stage_state(state)?;
        self.publish_state(staged, action)
    }

    pub(crate) fn stage_state(&self, state: State) -> Result<StagedState> {
        self.check_tips(&state)?;
        self.stage_stored(state)
    }
    /// Only add, a commit of working files and an incoming push can supply the
    /// missing bytes of a forgotten version. All other writers use stage_state.
    pub(crate) fn stage_stored(&self, mut state: State) -> Result<StagedState> {
        self.mutation()?;
        self.check_refs(&state)?;
        state.generation = self
            .state
            .generation
            .checked_add(1)
            .ok_or_else(|| bad("generation overflow"))?;
        // A merge is over once `HEAD` is at another commit.
        if state.tip != self.state.tip {
            state.merge = None
        }
        // A cherry-pick whose last commit is made or let go is over with it. A rebase has
        // its branch to move yet.
        let last = |sequence: &crate::model::Sequence| {
            sequence.rebase.is_none() && sequence.todo.is_empty()
        };
        if self.state.merge.is_some()
            && state.merge.is_none()
            && state.sequence.as_ref().is_some_and(last)
        {
            state.sequence = None
        }
        // What a rebase was told about the open commit goes with that commit.
        if state.merge.is_none()
            && let Some(sequence) = &mut state.sequence
        {
            sequence.now = crate::model::PICK
        }
        let tracked = &state.tracked;
        state.staged.retain(|p, _| tracked.contains_key(p));
        if !state.plain() {
            self.raise(Level::Names)?;
            if !state.unnamed() && self.state.unnamed() {
                let order = std::sync::atomic::Ordering::Relaxed;
                self.branched.store(true, order)
            }
        }
        let id = put(&self.db.join("states"), b'S', &state.encode()?)?;
        Ok(StagedState {
            base: self.state_id,
            id,
            state,
            journal: None,
        })
    }

    /// Carry the reflog message with the state being published. A failed
    /// operation cannot leave a message for another one on this handle.
    pub(crate) fn publish_state(
        &mut self,
        staged: StagedState,
        action: Option<String>,
    ) -> Result<()> {
        self.switch_refs(staged, None, action, |_, _| Ok(()))
    }

    pub(crate) fn switch_refs(
        &mut self,
        staged: StagedState,
        rename: Option<(&str, &str)>,
        action: Option<String>,
        check: impl FnOnce(&Repo, &State) -> Result<()>,
    ) -> Result<()> {
        stop("before-head");
        check(self, staged.state())?;
        staged.verify(self)?;
        let StagedState {
            id: key,
            state,
            journal,
            ..
        } = staged;
        let head = self.db.join("HEAD");
        let next = hex(&key);
        let published = publish(&head, next.as_bytes());
        if published.is_err() && !read_small(&head).is_ok_and(|bytes| bytes == next.as_bytes()) {
            return published;
        }
        let previous = std::mem::replace(&mut self.state_id, key);
        let was = (self.state.tip, self.state.head.clone());
        let names = std::mem::replace(&mut self.state, state).refs;
        self.amend = None;
        if let Err(error) = published {
            return Err(Error::unsupported(format!(
                "state {next} was published but sync failed: {error}. Durability is uncertain."
            )));
        }
        stop("after-head");
        // A replacement lock can already have let another writer publish.
        // Never prune that writer's state or maintain its refs from our snapshot.
        self.check_transaction(journal).map_err(|error| {
            error.told(|message| {
                format!("state {next} was published but cleanup stopped: {message}")
            })
        })?;
        self.moved(was, &names, rename, action);
        self.lower();
        self.prune_states(previous);
        // The state is published, so a list of tags that could not be written waits for
        // the next one.
        let _ = self.note_tags();
        self.reconcile()
    }
    // HEAD is durable here. Keep one superseded generation and drop older ones. The
    // publication already succeeded, so leave any failure for gc to collect.
    fn prune_states(&self, previous: Id) {
        let keep = [self.state_id, previous];
        let Ok(entries) = std::fs::read_dir(self.db.join("states")) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if parse(&name).is_ok_and(|id| !keep.contains(&id))
                && entry.file_type().is_ok_and(|t| t.is_file())
            {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    /// Let FORMAT say that the repository may hold what this level has, before the first
    /// record is written that a reader from before it would take for damage. Such a
    /// reader then refuses the repository by its header.
    pub(crate) fn raise(&self, to: Level) -> Result<()> {
        let mut level = self.level.lock().unwrap();
        if *level < to {
            publish(
                &self.db.join("FORMAT"),
                &self.profile.header(self.compact, to),
            )?;
            let order = std::sync::atomic::Ordering::Relaxed;
            if to == Level::Notes {
                self.upgraded.store(true, order)
            }
            *level = to;
        }
        Ok(())
    }
    /// Let FORMAT stop asking for names and an index once the state has neither, so that
    /// a reader from before them opens the repository again. The state is published by
    /// then. If this fails, the header asks for more than is needed, which harms nothing,
    /// and the next state without them tries again.
    fn lower(&self) {
        let mut level = self.level.lock().unwrap();
        if *level == Level::Names && self.state.plain() {
            let header = self.profile.header(self.compact, Level::Notes);
            if publish(&self.db.join("FORMAT"), &header).is_ok() {
                *level = Level::Notes
            }
        }
    }
}
