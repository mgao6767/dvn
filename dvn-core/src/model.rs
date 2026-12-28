use crate::{Result, bad, format::*, paths};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
pub type Tree = BTreeMap<String, Id>;
// Size, modification time, volume/device and file index/inode. Hints never determine a commit.
pub type Hint = (u64, u64, u64, u64);
pub type Tracked = BTreeMap<String, Option<Hint>>;
/// The branch that a repository starts with.
pub const MAIN: &str = "main";
/// Before the name of a branch, and before that of a branch of a remote.
pub const HEADS: &str = "refs/heads/";
pub const REMOTES: &str = "refs/remotes/";
/// The part of a state that says which names there are.
const NAMES: u8 = 1;
/// The part of a state with what is staged.
const INDEX: u8 = 2;
/// The part of a state with a merge that is not ended.
const MERGE: u8 = 3;
/// The part of a state with what is set for the repository.
const SETTINGS: u8 = 4;
/// The part of a state with a cherry-pick or a rebase that is not ended.
const SEQUENCE: u8 = 5;
/// The part of a state with what is stashed.
const STASH: u8 = 6;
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
#[derive(Clone)]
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
    pub fn encode(&self) -> Result<Vec<u8>> {
        if !self.holds() {
            return Err(bad("the branch of HEAD and its commit disagree"));
        }
        if self.staged.keys().any(|p| !self.tracked.contains_key(p)) {
            return Err(bad("a file is staged that is not tracked"));
        }
        let mut v = self.generation.to_le_bytes().to_vec();
        opt(&mut v, self.tip);
        v.extend((self.tracked.len() as u64).to_le_bytes());
        for (p, h) in &self.tracked {
            string(&mut v, p)?;
            v.push(h.is_some() as u8);
            if let Some((n, t, device, inode)) = h {
                v.extend(n.to_le_bytes());
                v.extend(t.to_le_bytes());
                v.extend(device.to_le_bytes());
                v.extend(inode.to_le_bytes());
            }
        }
        v.extend((self.packs.len() as u64).to_le_bytes());
        for pack in &self.packs {
            v.extend(pack)
        }
        if self.staged.keys().any(|p| !self.tracked.contains_key(p)) {
            return Err(bad("a file is staged that is not tracked"));
        }
        if !self.unnamed() {
            let mut names = Vec::new();
            match &self.head {
                Some(branch) => {
                    names.push(1);
                    string(&mut names, branch)?
                }
                None => names.push(0),
            }
            names.extend((self.refs.len() as u64).to_le_bytes());
            for (name, commit) in &self.refs {
                string(&mut names, name)?;
                names.extend(commit)
            }
            v.push(NAMES);
            v.extend((names.len() as u64).to_le_bytes());
            v.extend(names)
        }
        if !self.staged.is_empty() {
            let index = tree_bytes(&self.staged)?;
            v.push(INDEX);
            v.extend((index.len() as u64).to_le_bytes());
            v.extend(index)
        }
        if let Some(merge) = &self.merge {
            self.check_merge(merge)?;
            let mut part = merge.theirs.to_vec();
            string(&mut part, &merge.message)?;
            part.extend((merge.conflicts.len() as u64).to_le_bytes());
            for (p, sides) in &merge.conflicts {
                if sides[1] == sides[2] {
                    return Err(bad("a conflict needs two sides that differ"));
                }
                string(&mut part, p)?;
                for side in sides {
                    opt(&mut part, *side)
                }
            }
            v.push(MERGE);
            v.extend((part.len() as u64).to_le_bytes());
            v.extend(part)
        }
        if self.settings != Settings::default() {
            if self.settings.bare && !(self.tracked.is_empty() && self.merge.is_none()) {
                return Err(bad("a bare repository has no index"));
            }
            let part = self.settings.encode()?;
            v.push(SETTINGS);
            v.extend((part.len() as u64).to_le_bytes());
            v.extend(part)
        }
        if self.settings.bare && (self.sequence.is_some() || !self.stash.is_empty()) {
            return Err(bad("a bare repository has no working files"));
        }
        if let Some(sequence) = &self.sequence {
            self.sequenced(sequence)?;
            let mut part = Vec::new();
            let told = !sequence.how.is_empty() || sequence.now != PICK;
            match &sequence.rebase {
                None => part.push(1),
                Some((branch, onto)) => {
                    part.push(if told { 3 } else { 2 });
                    match branch {
                        Some(branch) => {
                            part.push(1);
                            string(&mut part, branch)?
                        }
                        None => part.push(0),
                    }
                    part.extend(onto)
                }
            }
            part.extend(sequence.from);
            part.extend(sequence.done.to_le_bytes());
            if told {
                part.push(sequence.now)
            }
            part.extend((sequence.todo.len() as u64).to_le_bytes());
            for (n, commit) in sequence.todo.iter().enumerate() {
                if told {
                    part.push(sequence.how.get(n).copied().unwrap_or(PICK))
                }
                part.extend(commit)
            }
            v.push(SEQUENCE);
            v.extend((part.len() as u64).to_le_bytes());
            v.extend(part)
        }
        if !self.stash.is_empty() {
            let once: BTreeSet<&Id> = self.stash.iter().collect();
            if once.len() != self.stash.len() {
                return Err(bad("a commit is stashed twice"));
            }
            let mut part = (self.stash.len() as u64).to_le_bytes().to_vec();
            for commit in &self.stash {
                part.extend(commit)
            }
            v.push(STASH);
            v.extend((part.len() as u64).to_le_bytes());
            v.extend(part)
        }
        Ok(v)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader(bytes);
        let gen_no = r.u64()?;
        let tip = r.opt()?;
        let mut tracked = Tracked::new();
        for _ in 0..r.u64()? {
            let p = r.string()?;
            let hint = match r.take(1)?[0] {
                0 => None,
                1 => Some((r.u64()?, r.u64()?, r.u64()?, r.u64()?)),
                _ => return Err(bad("bad hint flag")),
            };
            if tracked.last_key_value().is_some_and(|(k, _)| k >= &p) {
                return Err(bad("unsorted tracked paths"));
            }
            tracked.insert(p, hint);
        }
        paths::names(tracked.keys()).map_err(|e| bad(e.to_string()))?;
        let mut packs = Vec::new();
        let mut seen = BTreeSet::new();
        for _ in 0..r.u64()? {
            let i = r.id()?;
            if !seen.insert(i) {
                return Err(bad("duplicate pack"));
            }
            packs.push(i)
        }
        let mut state = Self {
            generation: gen_no,
            tip,
            tracked,
            packs,
            ..Self::default()
        };
        state.set_tip(tip);
        // The parts that came later, each once and in the order of their numbers.
        let mut last = 0;
        while !r.0.is_empty() {
            let part = r.take(1)?[0];
            let len =
                usize::try_from(r.u64()?).map_err(|_| bad("a part of a state is too long"))?;
            let mut r = Reader(r.take(len)?);
            if part <= last {
                return Err(bad("the parts of a state are not in order"));
            }
            last = part;
            match part {
                NAMES => {
                    state.head = match r.take(1)?[0] {
                        0 => None,
                        1 => Some(r.string()?),
                        _ => return Err(bad("bad HEAD in a state")),
                    };
                    state.refs.clear();
                    for _ in 0..r.u64()? {
                        let name = r.string()?;
                        if state.refs.keys().next_back().is_some_and(|k| *k >= name) {
                            return Err(bad("the names of a state are not in order"));
                        }
                        crate::names::full(&name).map_err(|e| bad(e.to_string()))?;
                        state.refs.insert(name, r.id()?);
                    }
                    if let Some(branch) = &state.head {
                        crate::names::branch(branch).map_err(|e| bad(e.to_string()))?
                    }
                    // Each state has one way to be written.
                    if state.unnamed() || !state.holds() {
                        return Err(bad("the names of a state are not as they are written"));
                    }
                }
                INDEX => {
                    for _ in 0..r.u64()? {
                        let p = r.string()?;
                        if state.staged.keys().next_back().is_some_and(|k| *k >= p) {
                            return Err(bad("the staged files of a state are not in order"));
                        }
                        if !state.tracked.contains_key(&p) {
                            return Err(bad("a file is staged that is not tracked"));
                        }
                        state.staged.insert(p, r.id()?);
                    }
                    if state.staged.is_empty() {
                        return Err(bad("the index of a state is not as it is written"));
                    }
                }
                MERGE => {
                    let mut merge = Merging {
                        theirs: r.id()?,
                        message: r.string()?,
                        conflicts: BTreeMap::new(),
                    };
                    for _ in 0..r.u64()? {
                        let p = r.string()?;
                        if merge.conflicts.keys().next_back().is_some_and(|k| *k >= p) {
                            return Err(bad("the conflicts of a state are not in order"));
                        }
                        let sides = [r.opt()?, r.opt()?, r.opt()?];
                        if sides[1] == sides[2] {
                            return Err(bad("a conflict needs two sides that differ"));
                        }
                        merge.conflicts.insert(p, sides);
                    }
                    paths::names(merge.conflicts.keys()).map_err(|e| bad(e.to_string()))?;
                    state.merge = Some(merge)
                }
                SETTINGS => {
                    state.settings = Settings::decode(&mut r)?;
                    if state.settings == Settings::default() {
                        return Err(bad("the settings of a state are not as they are written"));
                    }
                    if state.settings.bare && !(state.tracked.is_empty() && state.merge.is_none()) {
                        return Err(bad("a bare repository has no index"));
                    }
                }
                SEQUENCE => {
                    let kind = r.take(1)?[0];
                    let told = kind == 3;
                    let rebase = match kind {
                        1 => None,
                        2 | 3 => {
                            let branch = match r.take(1)?[0] {
                                0 => None,
                                1 => Some(r.string()?),
                                _ => return Err(bad("bad branch in a sequence")),
                            };
                            Some((branch, r.id()?))
                        }
                        _ => return Err(bad("unsupported kind of sequence")),
                    };
                    let (from, done) = (r.id()?, r.u64()?);
                    let now = if told { r.take(1)?[0] } else { PICK };
                    let (mut todo, mut how) = (Vec::new(), Vec::new());
                    for _ in 0..r.u64()? {
                        if told {
                            how.push(r.take(1)?[0])
                        }
                        todo.push(r.id()?)
                    }
                    let sequence = Sequence {
                        from,
                        rebase,
                        done,
                        todo,
                        how,
                        now,
                    };
                    // One way to write each: a part that tells nothing is of kind 2.
                    if told && sequence.clone().tidy().how.is_empty() && now == PICK {
                        return Err(bad("the steps of a sequence are not as they are written"));
                    }
                    let sequence = sequence.tidy();
                    state.sequenced(&sequence)?;
                    if state.settings.bare {
                        return Err(bad("a bare repository has no working files"));
                    }
                    state.sequence = Some(sequence)
                }
                STASH => {
                    let mut once = BTreeSet::new();
                    for _ in 0..r.u64()? {
                        let commit = r.id()?;
                        if !once.insert(commit) {
                            return Err(bad("a commit is stashed twice"));
                        }
                        state.stash.push(commit)
                    }
                    if state.stash.is_empty() || state.settings.bare {
                        return Err(bad("the stash of a state is not as it is written"));
                    }
                }
                _ => return Err(bad("unsupported part of a state")),
            }
            r.end()?
        }
        if let Some(merge) = &state.merge {
            state.check_merge(merge)?;
        }
        Ok(state)
    }
}
fn tree_bytes(tree: &Tree) -> Result<Vec<u8>> {
    let mut v = (tree.len() as u64).to_le_bytes().to_vec();
    for (p, i) in tree {
        string(&mut v, p)?;
        v.extend(i)
    }
    Ok(v)
}
pub fn save_tree(dir: &Path, tree: &Tree) -> Result<Id> {
    put(dir, b'T', &tree_bytes(tree)?)
}
/// The ID that these files have together, without writing them.
pub fn tree_id(tree: &Tree) -> Result<Id> {
    Ok(id(b'T', &tree_bytes(tree)?))
}
pub fn load_tree(dir: &Path, i: Id) -> Result<Tree> {
    let raw = get(dir, b'T', i)?;
    let mut r = Reader(&raw);
    let mut t = Tree::new();
    for _ in 0..r.u64()? {
        let p = r.string()?;
        if t.last_key_value().is_some_and(|(k, _)| k >= &p) {
            return Err(bad("invalid tree order"));
        }
        t.insert(p, r.id()?);
    }
    r.end()?;
    paths::names(t.keys()).map_err(|e| bad(e.to_string()))?;
    Ok(t)
}
#[derive(Clone)]
pub struct Commit {
    /// The commit that `HEAD` was at. None for the first commit of a line.
    pub parent: Option<Id>,
    /// The commits that a merge brought in, after `parent`. Empty for any other commit,
    /// which is then written as it was before there were merges.
    pub merged: Vec<Id>,
    pub tree: Id,
    pub time: i64,
    pub message: String,
    /// What else is known of it, by name: `author` and `email`. A commit without any is
    /// written as it was before there were notes, and has the ID that it had then.
    pub notes: BTreeMap<String, String>,
}
impl Commit {
    /// The commits that it follows: none for the first one, and two for a merge.
    pub fn parents(&self) -> impl Iterator<Item = Id> + use<> {
        self.parent.into_iter().chain(self.merged.clone())
    }
    pub fn save(&self, dir: &Path) -> Result<Id> {
        let (kind, data) = self.record()?;
        put(dir, kind, &data)
    }
    pub fn id(&self) -> Result<Id> {
        let (kind, data) = self.record()?;
        Ok(id(kind, &data))
    }
    pub(crate) fn record(&self) -> Result<(u8, Vec<u8>)> {
        let mut v = Vec::new();
        let kind = match (self.parent, self.merged.is_empty()) {
            (_, true) => {
                opt(&mut v, self.parent);
                b'C'
            }
            (Some(first), false) => {
                let all: BTreeSet<Id> = self.parents().collect();
                if all.len() != 1 + self.merged.len() {
                    return Err(bad("a commit has a parent twice"));
                }
                v.extend((all.len() as u64).to_le_bytes());
                v.extend(first);
                for parent in &self.merged {
                    v.extend(parent)
                }
                b'M'
            }
            (None, false) => return Err(bad("a merge has no first parent")),
        };
        v.extend(self.tree);
        v.extend(self.time.to_le_bytes());
        string(&mut v, &self.message)?;
        if !self.notes.is_empty() {
            v.extend((self.notes.len() as u64).to_le_bytes());
            for (name, text) in &self.notes {
                string(&mut v, name)?;
                string(&mut v, text)?;
            }
        }
        Ok((kind, v))
    }
    pub fn load(dir: &Path, id: Id) -> Result<Self> {
        // The kind is also covered by the ID. Read and validate the
        // record once even when the commit is a merge.
        let record = read_small(&dir.join(hex(&id)))?;
        Self::from_record(&record, id)
    }
    pub fn from_record(record: &[u8], id: Id) -> Result<Self> {
        let merge = record.get(5) == Some(&b'M');
        let raw = unframe(record, if merge { b'M' } else { b'C' }, Some(id))?;
        Self::parse(raw, merge)
    }
    /// A commit from what its record holds: a C record, or with `merge` an M record.
    pub fn parse(raw: &[u8], merge: bool) -> Result<Self> {
        let mut r = Reader(raw);
        let (parent, merged) = match merge {
            false => (r.opt()?, Vec::new()),
            true => {
                let count = r.u64()?;
                if !(2..=64).contains(&count) {
                    return Err(bad("a merge has fewer than two parents, or too many"));
                }
                let first = r.id()?;
                let mut merged = Vec::new();
                for _ in 1..count {
                    let parent = r.id()?;
                    if parent == first || merged.contains(&parent) {
                        return Err(bad("a commit has a parent twice"));
                    }
                    merged.push(parent)
                }
                (Some(first), merged)
            }
        };
        let mut c = Self {
            parent,
            merged,
            tree: r.id()?,
            time: i64::from_le_bytes(r.take(8)?.try_into().unwrap()),
            message: r.string()?,
            notes: BTreeMap::new(),
        };
        // Each commit has one way to be written: no empty list, and the names in order.
        if !r.0.is_empty() {
            let count = r.u64()?;
            if count == 0 {
                return Err(bad("a commit has an empty list of notes"));
            }
            for _ in 0..count {
                let name = r.string()?;
                if c.notes.keys().next_back().is_some_and(|last| *last >= name) {
                    return Err(bad("the notes of a commit are not in order"));
                }
                c.notes.insert(name, r.string()?);
            }
        }
        r.end()?;
        Ok(c)
    }
}
#[derive(Default, Clone)]
pub struct Manifest {
    pub size: u64,
    pub chunks: Vec<(Id, u32)>,
}
