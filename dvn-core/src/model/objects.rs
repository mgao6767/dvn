use super::Tree;
use crate::{Result, bad, format::*, paths};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(super) fn tree_bytes(tree: &Tree) -> Result<Vec<u8>> {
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
