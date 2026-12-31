//! Walk back from one or two tips. Once every line leads to the
//! same unopened commit, everything below it can wait for the next
//! page of a log, or be omitted altogether in a revision range.
mod bloom;
mod cache;
mod log;
mod reachable;
mod simplify;
#[cfg(test)]
mod tests;
use crate::{
    Repo, Result,
    format::Id,
    model::{Commit, Tree},
};
pub(crate) use bloom::Key;
pub(crate) use cache::Cache;
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, BinaryHeap, HashMap, HashSet, VecDeque},
    rc::Rc,
};

const PAGE: usize = 512;

/// Keep trees by content across pages. Many commits, in particular
/// merges and reverts, can name the very same snapshot.
#[derive(Default)]
pub(crate) struct Trees {
    saved: HashMap<Id, Rc<Tree>>,
    bytes: usize,
}
impl Trees {
    pub fn get(&mut self, repo: &Repo, history: &History, id: Option<Id>) -> Result<Rc<Tree>> {
        let Some(id) = id else {
            return Ok(Rc::default());
        };
        let key = match history.commits.get(&id) {
            Some(c) => c.tree,
            None => history.lookup(repo, id)?.tree,
        };
        self.load(repo, id, key)
    }
    pub fn load(&mut self, repo: &Repo, id: Id, key: Id) -> Result<Rc<Tree>> {
        if let Some(tree) = self.saved.get(&key) {
            return Ok(Rc::clone(tree));
        }
        Ok(self.remember(repo, key, repo.tree_of(id, key)?))
    }
    pub fn remember(&mut self, repo: &Repo, key: Id, files: Tree) -> Rc<Tree> {
        let tree = Rc::new(files);
        let room = repo.limits.ahead() / 4;
        let bytes = 128 + tree.len() * 128 + tree.keys().map(String::len).sum::<usize>();
        if bytes <= room {
            if self.bytes + bytes > room {
                self.saved.clear();
                self.bytes = 0;
            }
            self.saved.insert(key, Rc::clone(&tree));
            self.bytes += bytes;
        }
        tree
    }
}

/// Check a set of candidates against one or more tips. Expiry asks
/// separately for every branch. Share verified parent lists between
/// those walks, never the marks that decide which entries survive.
#[derive(Default)]
pub(crate) struct Ancestry {
    parents: HashMap<Id, Box<[Id]>>,
    room: usize,
}

impl Ancestry {
    pub fn shared(repo: &Repo) -> Self {
        Self {
            room: repo.limits.ahead() / 8,
            ..Self::default()
        }
    }

    /// Visit the newest layer first and stop once every candidate has
    /// been found. A writer needs the original commits, even on a cache hit
    /// in the on-disk graph.
    pub fn unreachable(
        &mut self,
        repo: &Repo,
        tips: &[Id],
        candidates: impl IntoIterator<Item = Id>,
    ) -> Result<HashSet<Id>> {
        let mut missing: HashSet<_> = candidates.into_iter().collect();
        if missing.is_empty() {
            return Ok(missing);
        }
        let mut open = VecDeque::from(tips.to_vec());
        let mut seen = HashSet::new();
        while let Some(id) = open.pop_front() {
            if !seen.insert(id) {
                continue;
            }
            if seen.len().is_multiple_of(PAGE) {
                crate::watch::check()?;
            }
            if let Some(parents) = self.parents.get(&id) {
                open.extend(parents.iter().copied());
            } else {
                let commit = repo.commit_obj(id)?;
                let cost = 128 + commit.merged.len() * size_of::<Id>();
                let parents = commit.parent.into_iter().chain(commit.merged);
                if cost <= self.room {
                    self.room -= cost;
                    let parents: Box<[_]> = parents.collect();
                    open.extend(parents.iter().copied());
                    self.parents.insert(id, parents);
                } else {
                    open.extend(parents);
                }
            }
            if missing.remove(&id) && missing.is_empty() {
                break;
            }
        }
        Ok(missing)
    }
}

type Details = (String, BTreeMap<String, String>);

pub(crate) struct Revision {
    pub tree: Id,
    pub time: i64,
    pub parent: Option<Id>,
    pub merged: Vec<Id>,
}
impl Revision {
    pub fn parents(&self) -> impl DoubleEndedIterator<Item = Id> + '_ {
        self.parent.into_iter().chain(self.merged.iter().copied())
    }
}

#[derive(Default)]
pub(crate) struct History {
    pub commits: HashMap<Id, Revision>,
    tips: BTreeSet<Id>,
    short: bool,
    ids: VecDeque<Id>,
    next: Option<Id>,
    // What was excluded at the bottom of a range.
    common: Option<Id>,
    details: HashMap<Id, Details>,
    room: usize,
    cache: Option<Cache>,
}

impl History {
    fn one(repo: &Repo, id: Id) -> Result<Self> {
        let mut history = Self {
            room: repo.limits.ahead() / 4,
            ..Self::default()
        };
        history.read(repo, id)?;
        history.ids.push_back(id);
        history.tips.insert(id);
        Ok(history)
    }
    pub fn log(repo: &Repo, rev: Option<&str>, graph: bool) -> Result<Self> {
        let mut history = Self {
            cache: Some(Cache::default()),
            ..Self::default()
        };
        let mut side = |rev: &str| repo.resolve_with(rev, |id| history.commit(repo, id));
        if let Some(name) = rev
            && let Some(range) = repo.revision_range(name)?
        {
            let a = side(range.from)?;
            let b = side(range.to)?;
            return history.between(repo, a, b, range.symmetric, graph);
        }
        history.next = match rev {
            Some(name) => Some(side(name)?),
            None => repo.history_tip()?,
        };
        history.tips.extend(history.next);
        Ok(history)
    }
    /// A parent just beyond this page or a message no longer in memory.
    fn lookup(&self, repo: &Repo, id: Id) -> Result<Commit> {
        match self.cache.as_ref().and_then(|cache| cache.get(repo, id)) {
            Some(c) => Ok(c),
            None => repo.commit_obj(id),
        }
    }
    fn commit(&mut self, repo: &Repo, id: Id) -> Result<Commit> {
        match &mut self.cache {
            Some(cache) => cache.read(repo, id),
            None => repo.commit_obj(id),
        }
    }
    /// A path missing from a range may exist before its common base.
    fn resume(&mut self) {
        self.next = self.common.take();
        self.short = false;
    }
    fn is_empty(&self) -> bool {
        self.ids.is_empty() && self.next.is_none()
    }
    fn read(&mut self, repo: &Repo, id: Id) -> Result<&Revision> {
        let c = self.commit(repo, id)?;
        if self.room > 0 {
            let cost = c.message.len()
                + 128
                + c.notes
                    .iter()
                    .map(|(k, v)| k.len() + v.len() + 128)
                    .sum::<usize>();
            if cost <= self.room {
                self.room -= cost;
                self.details.insert(id, (c.message, c.notes));
            }
        }
        Ok(self.commits.entry(id).or_insert(Revision {
            tree: c.tree,
            time: c.time,
            parent: c.parent,
            merged: c.merged,
        }))
    }
    /// Advance all open lines together. An open commit is queued only
    /// once, even when one arm of a merge is much longer than the others.
    /// After reaching an independent root we cannot take a cut: the two
    /// histories might still interleave by time.
    fn fill(&mut self, repo: &Repo, starts: &[Id], at_least: usize) -> Result<Option<Id>> {
        // Git walks newer generations first. For a short walk, or a tip
        // above the last graph layer, break ties in discovery order. Levels
        // only order work: the actual edges must still prove every cut.
        let mut open = BinaryHeap::new();
        let mut seen = HashSet::new();
        for &id in starts {
            if seen.insert(id) {
                open.push((u32::MAX, Reverse(seen.len()), id));
            }
        }
        let mut order = None;
        let mut root = false;
        while let Some((level, serial, id)) = open.pop() {
            if !root && open.is_empty() && self.commits.len() >= at_least {
                return Ok(Some(id));
            }
            if self.commits.len().is_multiple_of(PAGE) {
                crate::watch::check()?;
            }
            if self.cache.is_none()
                && order.is_none()
                && self.commits.len() == cache::START
                && !open.is_empty()
            {
                // A writer may consult generation numbers but it must
                // read the original records for a ref update.
                order = Some(Cache::open(repo, false));
            }
            let graph = self.cache.as_ref().or(order.as_ref());
            if !open.is_empty()
                && level == u32::MAX
                && let Some(g) = graph
            {
                let known = g.generation(id);
                if known != level {
                    open.push((known, serial, id));
                    continue;
                }
            }
            self.read(repo, id)?;
            let c = &self.commits[&id];
            root |= c.parent.is_none();
            for parent in c.parents() {
                if seen.insert(parent) {
                    let level = if open.is_empty() {
                        u32::MAX
                    } else {
                        self.cache
                            .as_ref()
                            .or(order.as_ref())
                            .map_or(u32::MAX, |g| g.generation(parent))
                    };
                    open.push((level, Reverse(seen.len()), parent));
                }
            }
        }
        Ok(None)
    }
    /// First parent first, to break ties in the same order as before().
    fn before(&self, tip: Id) -> Vec<Id> {
        let mut seen = HashSet::new();
        let mut ids = Vec::new();
        let mut open = vec![tip];
        while let Some(id) = open.pop() {
            if seen.insert(id) {
                ids.push(id);
                if let Some(c) = self.commits.get(&id) {
                    open.extend(c.parents().rev());
                }
            }
        }
        ids
    }
    fn next(&mut self, repo: &Repo, graph: bool, wanted: u64) -> Result<Option<Id>> {
        if self.ids.is_empty()
            && let Some(tip) = self.next.take()
        {
            self.commits.clear();
            self.details.clear();
            self.room = if wanted == 0 {
                0
            } else {
                repo.limits.ahead() / 4
            };
            let page = if wanted == 0 && !self.short {
                PAGE
            } else {
                wanted.clamp(1, PAGE as u64) as usize
            };
            self.next = self.fill(repo, &[tip], page)?;
            let mut ids = self.before(tip);
            if self.next.is_some() {
                ids.retain(|id| Some(*id) != self.next);
            }
            self.ids = if self.commits.values().all(|c| c.merged.is_empty()) {
                ids.into()
            } else {
                self.ordered(ids, graph).into()
            };
        }
        Ok(self.ids.pop_front())
    }
    fn between(mut self, repo: &Repo, a: Id, b: Id, both: bool, graph: bool) -> Result<Self> {
        self.room = repo.limits.ahead() / 4;
        let (mut left, right) = self.difference(repo, a, b)?;
        self.tips.insert(b);
        let ids = if both {
            self.tips.insert(a);
            left.extend(right);
            left
        } else {
            right
        };
        self.ids = self.ordered(ids, graph).into();
        Ok(self)
    }
    /// The two sides of a symmetric difference, before sorting. As in
    /// git rev-list --left-right --count, a shared ancestor counts for neither.
    fn difference(&mut self, repo: &Repo, a: Id, b: Id) -> Result<(Vec<Id>, Vec<Id>)> {
        self.common = self.fill(repo, &[a, b], 0)?;
        let mut left = self.before(a);
        let mut right = self.before(b);
        let mut only_left: HashSet<_> = left.iter().copied().collect();
        right.retain(|id| !only_left.remove(id));
        left.retain(|id| only_left.contains(id));
        Ok((left, right))
    }
    pub fn ahead_behind(repo: &Repo, a: Id, b: Id) -> Result<(usize, usize)> {
        let mut history = Self {
            cache: Some(Cache::default()),
            ..Self::default()
        };
        let (left, right) = history.difference(repo, a, b)?;
        Ok((left.len(), right.len()))
    }
    pub fn sides(&mut self, repo: &Repo, a: Id, b: Id) -> Result<(Vec<Id>, Vec<Id>)> {
        let (left, right) = self.difference(repo, a, b)?;
        Ok((left, self.ordered(right, false)))
    }
    pub fn range(repo: &Repo, a: Id, b: Id) -> Result<Vec<Id>> {
        Ok(Self::default()
            .between(repo, a, b, false, false)?
            .ids
            .into())
    }
    /// An ancestor is either the common boundary itself or a parent
    /// above it. There is no need to sort or enumerate all merge bases.
    pub fn is_ancestor(repo: &Repo, ancestor: Id, tip: Id) -> Result<bool> {
        if ancestor == tip {
            repo.commit_obj(tip)?;
            return Ok(true);
        }
        let mut history = Self::default();
        let boundary = history.fill(repo, &[tip, ancestor], 0)?;
        if boundary == Some(ancestor) {
            repo.commit_obj(ancestor)?;
            return Ok(true);
        }
        // No ancestor of the candidate can have the candidate as its
        // parent. Such an edge must therefore come from the tip.
        Ok(history
            .commits
            .values()
            .any(|c| c.parents().any(|p| p == ancestor)))
    }
    pub fn bases(repo: &Repo, a: Id, b: Id) -> Result<Vec<Id>> {
        let mut history = Self::default();
        if let Some(id) = history.fill(repo, &[a, b], 0)? {
            // A fast-forward must not accept a missing tip.
            repo.commit_obj(id)?;
        }
        let left: HashSet<_> = history.before(a).into_iter().collect();
        let common: Vec<_> = history
            .before(b)
            .into_iter()
            .filter(|id| left.contains(id))
            .collect();
        // Every parent of a common commit is itself common. Removing
        // the immediate parents therefore removes *all* older bases.
        let mut below = HashSet::new();
        for id in &common {
            if let Some(c) = history.commits.get(id) {
                below.extend(c.parents());
            }
        }
        Ok(common
            .into_iter()
            .filter(|id| !below.contains(id))
            .collect())
    }
    pub fn by_time(repo: &Repo, ids: Vec<Id>) -> Result<Vec<Id>> {
        let mut history = Self::default();
        for &id in &ids {
            history.read(repo, id)?;
        }
        Ok(history.ordered(ids, false))
    }
    /// Each child before its parents. Break ties by time, then walk order.
    fn ordered(&self, ids: Vec<Id>, graph: bool) -> Vec<Id> {
        let place: HashMap<_, _> = ids.iter().enumerate().map(|(n, id)| (*id, n)).collect();
        let parents = |id: &Id| {
            self.commits[id]
                .parents()
                .filter_map(|p| place.get(&p).copied())
        };
        let mut waiting = vec![0usize; ids.len()];
        for id in &ids {
            for parent in parents(id) {
                waiting[parent] += 1;
            }
        }
        let mut ready: BinaryHeap<_> = (0..ids.len())
            .filter(|n| waiting[*n] == 0)
            .map(|n| (self.commits[&ids[n]].time, Reverse(n)))
            .collect();
        let mut ordered = Vec::with_capacity(ids.len());
        // In a graph, finish a side branch before resuming the line it
        // joined. A shared parent still waits for every child.
        let mut branch = Vec::new();
        while let Some(n) = branch
            .pop()
            .or_else(|| ready.pop().map(|(_, Reverse(n))| n))
        {
            ordered.push(ids[n]);
            for parent in parents(&ids[n]) {
                waiting[parent] -= 1;
                if waiting[parent] == 0 {
                    if graph {
                        branch.push(parent)
                    } else {
                        ready.push((self.commits[&ids[parent]].time, Reverse(parent)))
                    }
                }
            }
        }
        ordered
    }
}
