use super::{Merging, PICK, Sequence, Settings, State, Tracked, objects::tree_bytes};
use crate::{Result, bad, format::*, paths};
use std::collections::{BTreeMap, BTreeSet};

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

impl State {
    /// Check relationships between parts once the whole state is available.
    /// In particular a stopped cherry-pick can make an otherwise empty merge valid.
    fn check_parts(&self) -> Result<()> {
        if !self.holds() {
            return Err(bad("the branch of HEAD and its commit disagree"));
        }
        if self.settings.bare {
            if !self.tracked.is_empty() || self.merge.is_some() {
                return Err(bad("a bare repository has no index"));
            }
            if self.sequence.is_some() || !self.stash.is_empty() {
                return Err(bad("a bare repository has no working files"));
            }
        }
        if let Some(merge) = &self.merge {
            self.check_merge(merge)?;
        }
        if let Some(sequence) = &self.sequence {
            self.sequenced(sequence)?;
        }
        Ok(())
    }

    fn require_tracked(&self, path: &str) -> Result<()> {
        if !self.tracked.contains_key(path) {
            return Err(bad("a file is staged that is not tracked"));
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.check_parts()?;
        for path in self.staged.keys() {
            self.require_tracked(path)?;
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
        write_ids(&mut v, &self.packs, DUPLICATE_PACK)?;

        // A plain state ends here. Omit every optional part that adds nothing.
        if !self.unnamed() {
            part(&mut v, NAMES, self.encode_names()?);
        }
        if !self.staged.is_empty() {
            part(&mut v, INDEX, tree_bytes(&self.staged)?);
        }
        if let Some(merge) = &self.merge {
            part(&mut v, MERGE, merge.encode()?);
        }
        if self.settings != Settings::default() {
            part(&mut v, SETTINGS, self.settings.encode()?);
        }
        if let Some(sequence) = &self.sequence {
            part(&mut v, SEQUENCE, sequence.encode()?);
        }
        if !self.stash.is_empty() {
            let mut stash = Vec::new();
            write_ids(&mut stash, &self.stash, DUPLICATE_STASH)?;
            part(&mut v, STASH, stash);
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
        let mut state = Self {
            generation: gen_no,
            tracked,
            packs: read_ids(&mut r, DUPLICATE_PACK)?,
            ..Self::default()
        };
        // Before names were recorded, HEAD and the tip both belonged to main.
        state.set_tip(tip);
        let mut last = 0;
        while !r.0.is_empty() {
            let kind = r.take(1)?[0];
            if kind <= last {
                return Err(bad("the parts of a state are not in order"));
            }
            last = kind;
            let len =
                usize::try_from(r.u64()?).map_err(|_| bad("a part of a state is too long"))?;
            let mut payload = Reader(r.take(len)?);
            state.read_part(kind, &mut payload)?;
            payload.end()?;
        }
        state.check_parts()?;
        Ok(state)
    }

    fn read_part(&mut self, kind: u8, r: &mut Reader) -> Result<()> {
        match kind {
            NAMES => self.read_names(r)?,
            INDEX => self.read_index(r)?,
            MERGE => self.merge = Some(Merging::decode(r)?),
            SETTINGS => {
                self.settings = Settings::decode(r)?;
                if self.settings == Settings::default() {
                    return Err(bad("the settings of a state are not as they are written"));
                }
            }
            SEQUENCE => self.sequence = Some(Sequence::decode(r)?),
            STASH => {
                self.stash = read_ids(r, DUPLICATE_STASH)?;
                if self.stash.is_empty() {
                    return Err(bad("the stash of a state is not as it is written"));
                }
            }
            _ => return Err(bad("unsupported part of a state")),
        }
        Ok(())
    }

    fn encode_names(&self) -> Result<Vec<u8>> {
        let mut names = Vec::new();
        write_branch(&mut names, self.head.as_deref())?;
        names.extend((self.refs.len() as u64).to_le_bytes());
        for (name, commit) in &self.refs {
            string(&mut names, name)?;
            names.extend(commit)
        }
        Ok(names)
    }

    fn read_names(&mut self, r: &mut Reader) -> Result<()> {
        self.head = read_branch(r, "bad HEAD in a state")?;
        self.refs.clear();
        for _ in 0..r.u64()? {
            let name = r.string()?;
            if self.refs.keys().next_back().is_some_and(|k| *k >= name) {
                return Err(bad("the names of a state are not in order"));
            }
            crate::names::full(&name).map_err(|e| bad(e.to_string()))?;
            self.refs.insert(name, r.id()?);
        }
        if let Some(branch) = &self.head {
            crate::names::branch(branch).map_err(|e| bad(e.to_string()))?
        }
        // Each state has one way to be written.
        if self.unnamed() {
            return Err(bad("the names of a state are not as they are written"));
        }
        Ok(())
    }

    fn read_index(&mut self, r: &mut Reader) -> Result<()> {
        for _ in 0..r.u64()? {
            let p = r.string()?;
            if self.staged.keys().next_back().is_some_and(|k| *k >= p) {
                return Err(bad("the staged files of a state are not in order"));
            }
            self.require_tracked(&p)?;
            self.staged.insert(p, r.id()?);
        }
        if self.staged.is_empty() {
            return Err(bad("the index of a state is not as it is written"));
        }
        Ok(())
    }
}

fn part(v: &mut Vec<u8>, kind: u8, bytes: Vec<u8>) {
    v.push(kind);
    v.extend((bytes.len() as u64).to_le_bytes());
    v.extend(bytes)
}

const DUPLICATE_PACK: &str = "duplicate pack";
const DUPLICATE_STASH: &str = "a commit is stashed twice";

/// Pack order and stash order matter. Check uniqueness without sorting either list.
fn unique(ids: &[Id], duplicate: &str) -> Result<()> {
    let mut seen = BTreeSet::new();
    if ids.len() > 1 && ids.iter().any(|id| !seen.insert(id)) {
        return Err(bad(duplicate));
    }
    Ok(())
}

fn write_ids(v: &mut Vec<u8>, ids: &[Id], duplicate: &str) -> Result<()> {
    unique(ids, duplicate)?;
    v.extend((ids.len() as u64).to_le_bytes());
    v.extend_from_slice(ids.as_flattened());
    Ok(())
}

fn read_ids(r: &mut Reader, duplicate: &str) -> Result<Vec<Id>> {
    let size = r
        .u64()?
        .checked_mul(size_of::<Id>() as u64)
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| bad("truncated record"))?;
    let ids = r.take(size)?.as_chunks::<32>().0;
    unique(ids, duplicate)?;
    Ok(ids.to_vec())
}

fn write_branch(v: &mut Vec<u8>, branch: Option<&str>) -> Result<()> {
    v.push(branch.is_some() as u8);
    if let Some(name) = branch {
        string(v, name)?;
    }
    Ok(())
}

fn read_branch(r: &mut Reader, invalid: &str) -> Result<Option<String>> {
    match r.take(1)?[0] {
        0 => Ok(None),
        1 => Ok(Some(r.string()?)),
        _ => Err(bad(invalid)),
    }
}

fn check_sides(sides: &[Option<Id>; 3]) -> Result<()> {
    if sides[1] == sides[2] {
        return Err(bad("a conflict needs two sides that differ"));
    }
    Ok(())
}

impl Merging {
    fn encode(&self) -> Result<Vec<u8>> {
        let mut part = self.theirs.to_vec();
        string(&mut part, &self.message)?;
        part.extend((self.conflicts.len() as u64).to_le_bytes());
        for (p, sides) in &self.conflicts {
            check_sides(sides)?;
            string(&mut part, p)?;
            for side in sides {
                opt(&mut part, *side)
            }
        }
        Ok(part)
    }

    fn decode(r: &mut Reader) -> Result<Self> {
        let mut merge = Self {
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
            check_sides(&sides)?;
            merge.conflicts.insert(p, sides);
        }
        paths::names(merge.conflicts.keys()).map_err(|e| bad(e.to_string()))?;
        Ok(merge)
    }
}

impl Sequence {
    fn encode(&self) -> Result<Vec<u8>> {
        let mut part = Vec::new();
        let told = !self.how.is_empty() || self.now != PICK;
        match &self.rebase {
            None => part.push(1),
            Some((branch, onto)) => {
                part.push(if told { 3 } else { 2 });
                write_branch(&mut part, branch.as_deref())?;
                part.extend(onto)
            }
        }
        part.extend(self.from);
        part.extend(self.done.to_le_bytes());
        if told {
            part.push(self.now)
        }
        part.extend((self.todo.len() as u64).to_le_bytes());
        for (n, commit) in self.todo.iter().enumerate() {
            if told {
                part.push(self.how.get(n).copied().unwrap_or(PICK))
            }
            part.extend(commit)
        }
        Ok(part)
    }

    fn decode(r: &mut Reader) -> Result<Self> {
        let kind = r.take(1)?[0];
        let told = kind == 3;
        let rebase = match kind {
            1 => None,
            2 | 3 => {
                let branch = read_branch(r, "bad branch in a sequence")?;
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
        let sequence = Self {
            from,
            rebase,
            done,
            todo,
            how,
            now,
        }
        .tidy();
        // One way to write each: a part that tells nothing is of kind 2.
        if told && sequence.how.is_empty() && now == PICK {
            return Err(bad("the steps of a sequence are not as they are written"));
        }
        Ok(sequence)
    }
}
