//! What working files held when they were last read, if that is not what the last commit
//! holds. The hints beside the tracked files cannot say it, because they mean the content
//! of the last commit. This only spares reading: without it, or if it is damaged, nothing
//! is known.
//!
//! It also says which lock the working files were last brought in line with. Where the lock
//! names something else since, Git changed it, and a commit must not take that back.
use crate::{
    Result, bad,
    format::*,
    model::{Hint, Tree},
};
use std::{collections::BTreeMap, path::Path};

const NAME: &str = "seen";
const KIND: u8 = b'E';

#[derive(Clone, Default, PartialEq)]
pub(crate) struct Seen {
    files: BTreeMap<String, (Hint, Id)>,
    pub followed: Option<Tree>,
}
impl Seen {
    pub fn load(db: &Path) -> Self {
        let path = db.join(NAME);
        match path.is_file() {
            true => Self::decode(&path).unwrap_or_default(),
            false => Self::default(),
        }
    }
    fn decode(path: &Path) -> Result<Self> {
        let raw = read_small(path)?;
        let mut r = Reader(unframe(&raw, KIND, None)?);
        let mut all = BTreeMap::new();
        for _ in 0..r.u64()? {
            let path = r.string()?;
            let hint = (r.u64()?, r.u64()?, r.u64()?, r.u64()?);
            if all.insert(path, (hint, r.id()?)).is_some() {
                return Err(bad("a path is there twice"));
            }
        }
        let mut followed = None;
        if r.take(1)?[0] == 1 {
            let mut tree = Tree::new();
            for _ in 0..r.u64()? {
                tree.insert(r.string()?, r.id()?);
            }
            followed = Some(tree)
        }
        r.end()?;
        Ok(Self {
            files: all,
            followed,
        })
    }
    /// Nothing depends on it, so it may fail.
    pub fn save(&self, db: &Path) {
        if *self == Self::load(db) {
            return;
        }
        let write = || {
            let mut v = (self.files.len() as u64).to_le_bytes().to_vec();
            for (path, ((size, time, device, inode), id)) in &self.files {
                string(&mut v, path)?;
                for n in [size, time, device, inode] {
                    v.extend(n.to_le_bytes())
                }
                v.extend(id)
            }
            v.push(u8::from(self.followed.is_some()));
            if let Some(tree) = &self.followed {
                v.extend((tree.len() as u64).to_le_bytes());
                for (path, id) in tree {
                    string(&mut v, path)?;
                    v.extend(id)
                }
            }
            publish(&db.join(NAME), &frame(KIND, &v)?)
        };
        let _ = write();
    }
    /// The content of a file, if its size and time are as they were.
    pub fn id(&self, path: &str, now: Hint) -> Option<Id> {
        let (hint, id) = self.files.get(path)?;
        (*hint == now).then_some(*id)
    }
    /// Note what a file holds. Without its size and time this forgets it.
    pub fn note(&mut self, path: &str, hint: Option<Hint>, id: Option<Id>) {
        match (hint, id) {
            (Some(hint), Some(id)) => self.files.insert(path.to_string(), (hint, id)),
            _ => self.files.remove(path),
        };
    }
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.files.retain(|path, _| keep(path))
    }
}
