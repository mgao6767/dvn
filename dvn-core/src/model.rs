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
        let main = format!("{HEADS}{MAIN}");
        self.head.as_deref() == Some(MAIN) && self.refs.keys().all(|name| *name == main)
    }
    fn holds(&self) -> bool {
        match &self.head {
            Some(branch) => self.branch(branch) == self.tip,
            None => true,
        }
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        if !self.holds() {
            return Err(bad("the branch of HEAD and its commit disagree"));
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
        if !self.plain() {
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
                    if state.plain() || !state.holds() {
                        return Err(bad("the names of a state are not as they are written"));
                    }
                }
                _ => return Err(bad("unsupported part of a state")),
            }
            r.end()?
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
pub struct Commit {
    pub parent: Option<Id>,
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
        self.parent.into_iter()
    }
    pub fn save(&self, dir: &Path) -> Result<Id> {
        let mut v = Vec::new();
        opt(&mut v, self.parent);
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
        put(dir, b'C', &v)
    }
    pub fn load(dir: &Path, id: Id) -> Result<Self> {
        let raw = get(dir, b'C', id)?;
        let mut r = Reader(&raw);
        let mut c = Self {
            parent: r.opt()?,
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
