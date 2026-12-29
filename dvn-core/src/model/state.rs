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
