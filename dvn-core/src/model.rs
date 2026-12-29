mod changes;
mod objects;
mod state;

use crate::{Result, bad, format::*};
use std::collections::BTreeMap;

pub(crate) use changes::{changed_paths, changes};
pub use objects::{Commit, Manifest, load_tree, save_tree, tree_id};
pub use state::{HEADS, MAIN, REMOTES};

pub type Tree = BTreeMap<String, Id>;
// Size, modification time, volume/device and file index/inode. Hints never determine a commit.
pub type Hint = (u64, u64, u64, u64);
pub type Tracked = BTreeMap<String, Option<Hint>>;

/// Replace just the selected entries. Other staged work or lock entries survive.
pub(crate) fn copy_paths(tree: &mut Tree, files: &[String], saved: &Tree) {
    for p in files {
        match saved.get(p) {
            Some(id) => tree.insert(p.clone(), *id),
            None => tree.remove(p),
        };
    }
}

/// What is set for one repository: who commits, the other repositories that it knows, and
/// whether it has working files at all.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// A repository without working files and without an index, which others push to.
    pub bare: bool,
    /// Who makes the commits, if that is set here. Empty if not.
    pub name: String,
    pub email: String,
    /// The address of each remote, by its name.
    pub remotes: BTreeMap<String, String>,
    /// For a branch, the remote and the branch there that it follows.
    pub upstreams: BTreeMap<String, (String, String)>,
}

impl Settings {
    /// One line that a commit can carry.
    pub fn line(text: &str) -> bool {
        text.chars().count() <= 200 && !text.chars().any(char::is_control)
    }
    fn check(&self) -> Result<()> {
        if !Self::line(&self.name) || !Self::line(&self.email) {
            return Err(bad(
                "the name or the address of who commits is no single line",
            ));
        }
        for (name, address) in &self.remotes {
            crate::names::remote(name).map_err(|e| bad(e.to_string()))?;
            crate::names::address(address).map_err(|e| bad(e.to_string()))?
        }
        for (branch, (remote, theirs)) in &self.upstreams {
            for name in [branch, theirs] {
                crate::names::branch(name).map_err(|e| bad(e.to_string()))?
            }
            if !self.remotes.contains_key(remote) {
                return Err(bad("a branch follows a remote that is not there"));
            }
        }
        Ok(())
    }
    fn encode(&self) -> Result<Vec<u8>> {
        self.check()?;
        let mut v = vec![self.bare as u8];
        string(&mut v, &self.name)?;
        string(&mut v, &self.email)?;
        v.extend((self.remotes.len() as u64).to_le_bytes());
        for (name, address) in &self.remotes {
            string(&mut v, name)?;
            string(&mut v, address)?
        }
        v.extend((self.upstreams.len() as u64).to_le_bytes());
        for (branch, (remote, theirs)) in &self.upstreams {
            string(&mut v, branch)?;
            string(&mut v, remote)?;
            string(&mut v, theirs)?
        }
        Ok(v)
    }
    fn decode(r: &mut Reader) -> Result<Self> {
        let mut all = Self {
            bare: match r.take(1)?[0] {
                0 => false,
                1 => true,
                _ => return Err(bad("unsupported settings of a state")),
            },
            name: r.string()?,
            email: r.string()?,
            ..Self::default()
        };
        for _ in 0..r.u64()? {
            let name = r.string()?;
            if all.remotes.keys().next_back().is_some_and(|k| *k >= name) {
                return Err(bad("the remotes of a state are not in order"));
            }
            all.remotes.insert(name, r.string()?);
        }
        for _ in 0..r.u64()? {
            let branch = r.string()?;
            if all
                .upstreams
                .keys()
                .next_back()
                .is_some_and(|k| *k >= branch)
            {
                return Err(bad("the upstreams of a state are not in order"));
            }
            all.upstreams.insert(branch, (r.string()?, r.string()?));
        }
        all.check()?;
        Ok(all)
    }
}

/// A merge that has begun and has no commit yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merging {
    /// The commit that is merged into the one of `HEAD`.
    pub theirs: Id,
    /// The message that the commit of the merge gets if none is given.
    pub message: String,
    /// The files that both sides changed and that are not settled yet, each with its
    /// content in the base, in the commit of `HEAD` and in the other one. None is a side
    /// without the file. With several bases that differ, the base is the first of them
    /// that has the file. The index has such a file as the commit of `HEAD` has it.
    pub conflicts: BTreeMap<String, [Option<Id>; 3]>,
}

/// A cherry-pick or a rebase that has begun and is not ended: commits are applied one
/// after the other, each as a new commit after `HEAD`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sequence {
    /// The commit that `HEAD` stood for when it began.
    pub from: Id,
    /// For a rebase, the branch that `HEAD` named when it began, which gets the new
    /// commits at the end, and the commit that they are put after. None for a cherry-pick.
    pub rebase: Option<(Option<String>, Id)>,
    /// How many commits are applied or passed over so far.
    pub done: u64,
    /// The commits that are still to be applied, in their order. The one that is being
    /// applied, if it stopped at files that both sides changed, is not here: it is the
    /// commit of the open merge.
    pub todo: Vec<Id>,
    /// What is done with each commit of `todo`, if a rebase was told so: [`PICK`],
    /// [`SQUASH`], [`FIXUP`] or [`EDIT`]. Empty if each is picked.
    pub how: Vec<u8>,
    /// What is done with the commit that stopped and is open, as in `how`. [`PICK`] if
    /// none is open.
    pub now: u8,
}

/// A commit of a sequence becomes a commit of its own.
pub const PICK: u8 = 0;

/// It becomes one commit with the one before it, with both messages.
pub const SQUASH: u8 = 1;

/// It becomes one commit with the one before it, with the message of that one.
pub const FIXUP: u8 = 2;

/// It becomes a commit of its own, and the rebase waits after it.
pub const EDIT: u8 = 3;

impl Sequence {
    /// The same with `how` as it is written: empty if each commit is picked.
    pub fn tidy(mut self) -> Self {
        if self.how.iter().all(|how| *how == PICK) {
            self.how.clear()
        }
        self
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct State {
    pub generation: u64,
    /// The commit that `HEAD` stands for.
    pub tip: Option<Id>,
    pub tracked: Tracked,
    pub packs: Vec<Id>,
    /// The branch that `HEAD` names. None if it names a commit and no branch.
    pub head: Option<String>,
    /// Every name with its commit, by its full name such as `refs/heads/main`. The branch
    /// of `HEAD` is here with `tip`, and is not here before its first commit.
    pub refs: BTreeMap<String, Id>,
    /// The index, where it differs from the commit of `HEAD`: the content that is staged
    /// for a tracked file. A tracked file that is not here has the content of the commit,
    /// or none yet if the commit does not have the file. A file of the commit that is not
    /// tracked is staged as removed.
    pub staged: Tree,
    /// The merge that is under way.
    pub merge: Option<Merging>,
    pub settings: Settings,
    /// The cherry-pick or the rebase that is under way. An open merge is then a commit
    /// of it that stopped, and ends in a commit with one parent.
    pub sequence: Option<Sequence>,
    /// The commits that hold what was stashed, the newest first.
    pub stash: Vec<Id>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            generation: 0,
            tip: None,
            tracked: Tracked::new(),
            packs: Vec::new(),
            head: Some(MAIN.into()),
            refs: BTreeMap::new(),
            staged: Tree::new(),
            merge: None,
            settings: Settings::default(),
            sequence: None,
            stash: Vec::new(),
        }
    }
}
impl State {
    /// Let `HEAD` stand for this commit, and with it the branch that `HEAD` names.
    pub fn set_tip(&mut self, tip: Option<Id>) {
        self.tip = tip;
        if let Some(branch) = &self.head {
            let name = format!("{HEADS}{branch}");
            match tip {
                Some(tip) => self.refs.insert(name, tip),
                None => self.refs.remove(&name),
            };
        }
    }
    /// Let `HEAD` name this branch, or with None this commit and no branch.
    pub fn set_head(&mut self, head: Option<String>, tip: Option<Id>) {
        self.head = head;
        self.set_tip(tip)
    }
    /// The commit of a branch.
    pub fn branch(&self, name: &str) -> Option<Id> {
        self.refs.get(&format!("{HEADS}{name}")).copied()
    }
    /// Names reserved by local branches, including an unborn branch
    /// that has no entry in the reference map yet.
    pub(crate) fn branch_names(&self) -> impl Iterator<Item = &str> {
        let heads = self.refs.keys().filter_map(|k| k.strip_prefix(HEADS));
        heads.chain(self.head.as_deref().filter(|_| self.tip.is_none()))
    }
    /// Whether this is a state as it was before there were names: `HEAD` names `main`, and
    /// nothing else has a name. Such a state is written as it was then.
    pub fn plain(&self) -> bool {
        self.unnamed()
            && self.staged.is_empty()
            && self.merge.is_none()
            && self.settings == Settings::default()
            && self.sequence.is_none()
            && self.stash.is_empty()
    }
    /// Whether `HEAD` names `main`, and nothing else has a name.
    pub fn unnamed(&self) -> bool {
        let main = format!("{HEADS}{MAIN}");
        self.head.as_deref() == Some(MAIN) && self.refs.keys().all(|name| *name == main)
    }
    /// What the index holds for a tracked file: what is staged, or else what the commit of
    /// `HEAD` has, whose files these are.
    pub fn indexed(&self, head: &Tree, p: &str) -> Option<Id> {
        self.tracked.get(p)?;
        self.staged.get(p).or_else(|| head.get(p)).copied()
    }
    /// The files of the index, which the next commit takes.
    pub fn index(&self, head: &Tree) -> Tree {
        let ids = self
            .tracked
            .keys()
            .filter_map(|p| Some((p.clone(), self.indexed(head, p)?)));
        ids.collect()
    }
    /// Let the index be these files. `was` is the index before, and `head` are the files
    /// of the commit that `HEAD` stands for from now on. The hints of files whose content
    /// in the index changes are dropped.
    pub fn set_index(&mut self, was: &Tree, head: &Tree, index: &Tree) {
        let old = was;
        self.tracked.retain(|p, hint| {
            if old.get(p) != index.get(p) {
                *hint = None
            }
            // A file that is tracked and has no content yet stays so.
            index.contains_key(p) || !old.contains_key(p) && !head.contains_key(p)
        });
        for p in index.keys() {
            self.tracked.entry(p.clone()).or_insert(None);
        }
        self.staged = index.clone();
        self.staged.retain(|p, id| head.get(p) != Some(id));
    }
    fn check_merge(&self, merge: &Merging) -> Result<()> {
        // A redundant cherry-pick (including HEAD itself) waits for --skip.
        let empty_pick = self.sequence.as_ref().is_some_and(|s| s.rebase.is_none())
            && merge.conflicts.is_empty();
        if self.tip.is_none() || (self.tip == Some(merge.theirs) && !empty_pick) {
            return Err(bad("a merge needs two commits"));
        }
        Ok(())
    }
    fn holds(&self) -> bool {
        match &self.head {
            Some(branch) => self.branch(branch) == self.tip,
            None => true,
        }
    }
    /// A sequence goes on from a commit, and a rebase with `HEAD` on no branch.
    fn sequenced(&self, sequence: &Sequence) -> Result<()> {
        if self.tip.is_none() {
            return Err(bad("a sequence needs a commit"));
        }
        if sequence
            .done
            .checked_add(sequence.todo.len() as u64)
            .is_none()
        {
            return Err(bad("too many steps in a sequence"));
        }
        if let Some((branch, _)) = &sequence.rebase {
            if self.head.is_some() {
                return Err(bad("a rebase goes on with HEAD on no branch"));
            }
            if let Some(branch) = branch {
                crate::names::branch(branch).map_err(|e| bad(e.to_string()))?
            }
        }
        let told = !sequence.how.is_empty() || sequence.now != PICK;
        let whole = sequence.how.is_empty()
            || sequence.how.len() == sequence.todo.len()
                && sequence.how.iter().any(|how| *how != PICK);
        let known = sequence.how.iter().all(|how| *how <= EDIT)
            && sequence.now <= EDIT
            && (sequence.now == PICK || self.merge.is_some());
        if !whole || !known || told && sequence.rebase.is_none() {
            return Err(bad("the steps of a sequence are not as they are written"));
        }
        Ok(())
    }
}
