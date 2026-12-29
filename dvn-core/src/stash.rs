//! The stash: changes that are put aside as commits which no branch leads to.
mod apply;
mod push;

use crate::{
    Error, FileState, Repo, Result, bad,
    format::{Id, hex},
    model::{Commit, State, Tree},
    names::Start,
};

/// Git's stash has one tree for each kind of work. Untracked files
/// have a parent of their own only when there are any.
struct Saved {
    index: Tree,
    work: Tree,
    loose: Tree,
}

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
        Ok(Self::describe_stash(n, id, commit))
    }
    fn describe_stash(n: u64, id: Id, commit: Commit) -> Stash {
        Stash {
            n,
            commit: hex(&id),
            time: crate::repo::utc(commit.time),
            message: commit.message,
        }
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
    /// An empty path list to checkout would mean every file. If only
    /// the index or the stash changes, publish just that state.
    fn publish_stash(&mut self, mut state: State) -> Result<()> {
        let key = self.stage_state(&mut state)?;
        self.switch(key, state)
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
            self.publish_stash(state)?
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
