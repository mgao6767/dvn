//! Simplify a walk as Git does for a path. A merge that took the
//! selection from one parent follows just that parent. The recorded
//! parents never change, even when the graph draws a shorter route.
use super::{History, Key, Trees};
use crate::{
    Error, Observation, Repo, Result, format::Id, model::Tree, observation::Search, paths::Pathspec,
};
use std::{collections::BTreeSet, rc::Rc};

pub(super) struct Selection<'a> {
    specs: Vec<Pathspec<'a>>,
    unseen: Vec<usize>,
    keys: Vec<Key>,
    search: Option<Search>,
    follow: BTreeSet<Id>,
    trees: Trees,
    // Keep the next tree even when it is too large for the shared cache.
    first: Option<(Id, Rc<Tree>)>,
}

pub(super) enum Step {
    /// The selected files or row came from this parent. A lock without
    /// a commit ID can still name this tree, even if the log hides it.
    Inherited {
        from: Option<Id>,
        tree: Option<Rc<Tree>>,
    },
    Show(Comparison),
}

/// Counts always compare the whole tree with parent one, including
/// for a history limited to one row.
pub(super) struct Comparison {
    pub old: Rc<Tree>,
    pub new: Rc<Tree>,
    pub row: Option<Observation>,
}

impl<'a> Selection<'a> {
    pub fn new(paths: &'a [String], search: Option<Search>, tips: BTreeSet<Id>) -> Result<Self> {
        let specs = paths
            .iter()
            .map(|p| match search {
                Some(_) => Pathspec::file(p),
                None => Pathspec::new(p),
            })
            .collect::<Result<Vec<_>>>()?;
        // The filter stores literal names and their nonempty directories.
        // A pattern or the root needs a comparison of the actual trees.
        let keys = if specs.iter().any(|p| p.pattern() || p.name.is_empty()) {
            Vec::new()
        } else {
            specs.iter().map(|p| Key::new(p.name)).collect()
        };
        Ok(Self {
            unseen: (0..specs.len()).collect(),
            specs,
            keys,
            search,
            follow: tips,
            trees: Trees::default(),
            first: None,
        })
    }
    pub fn known(&self) -> bool {
        self.unseen.is_empty()
    }
    fn note(&mut self, files: &Tree) {
        self.unseen.retain(|&p| !self.specs[p].in_tree(files));
    }
    /// None means this commit is on a side already discarded by a merge.
    pub fn step(
        &mut self,
        repo: &Repo,
        history: &mut History,
        id: Id,
        need_tree: bool,
    ) -> Result<Option<Step>> {
        let filtered = !self.specs.is_empty();
        if filtered && !self.follow.remove(&id) {
            // A discarded side can be the only place a name ever existed.
            if !self.known() {
                let files = self.trees.get(repo, history, Some(id))?;
                self.note(&files);
            }
            return Ok(None);
        }
        let c = &history.commits[&id];
        // A definite miss is equality with parent one, even at a merge.
        if !need_tree
            && self.known()
            && !self.keys.is_empty()
            && history
                .cache
                .as_ref()
                .is_some_and(|cache| cache.unchanged(id, &self.keys))
        {
            self.follow.extend(c.parent);
            return Ok(Some(Step::Inherited {
                from: c.parent,
                tree: None,
            }));
        }
        let new = match self.first.take() {
            Some((parent, tree)) if parent == id => tree,
            _ => self.trees.get(repo, history, Some(id))?,
        };
        let old = self.trees.get(repo, history, c.parent)?;
        if let Some(cache) = &mut history.cache {
            cache.note(id, &old, &new);
        }
        self.first = c.parent.map(|parent| (parent, Rc::clone(&old)));
        self.note(&new);
        self.note(&old);
        let step = self.compare(repo, history, id, old, new)?;
        if filtered {
            match &step {
                Step::Show(_) => self.follow.extend(c.parents()),
                Step::Inherited { from, .. } => self.follow.extend(*from),
            }
        }
        Ok(Some(step))
    }

    /// Compare with parent one first. Only a change there needs a look
    /// at the other parents, in the order recorded by the merge.
    fn compare(
        &mut self,
        repo: &Repo,
        history: &History,
        id: Id,
        old: Rc<Tree>,
        new: Rc<Tree>,
    ) -> Result<Step> {
        if self.specs.is_empty() {
            return Ok(Step::Show(Comparison {
                old,
                new,
                row: None,
            }));
        }
        let c = &history.commits[&id];
        let same = |files: &Tree| self.specs.iter().all(|p| p.same(files, &new));
        let inherited = |from| Step::Inherited {
            from,
            tree: Some(Rc::clone(&new)),
        };
        if same(&old) {
            return Ok(inherited(c.parent));
        }
        let row = match &mut self.search {
            Some(search) => match search.change(repo, id, c.parent, &old, &new)? {
                Some(change) => Some(change),
                None => return Ok(inherited(c.parent)),
            },
            None => None,
        };
        for &side in &c.merged {
            let files = self.trees.get(repo, history, Some(side))?;
            let matches = match (&mut self.search, &row) {
                (Some(search), Some(change)) => {
                    search.inherited(repo, side, &files, &new, change)?
                }
                _ => same(&files),
            };
            if matches {
                return Ok(inherited(Some(side)));
            }
        }
        Ok(Step::Show(Comparison { old, new, row }))
    }

    /// A name outside the range can distinguish an empty log from a
    /// misspelling. Only resume below the common base for those names.
    pub fn check_names(&mut self, repo: &Repo, history: &mut History) -> Result<()> {
        if self.known() {
            return Ok(());
        }
        for &id in history.commits.keys() {
            let files = self.trees.get(repo, history, Some(id))?;
            self.note(&files);
            if self.known() {
                return Ok(());
            }
        }
        history.resume();
        while !self.known()
            && let Some(id) = history.next(repo, false, 0)?
        {
            let files = self.trees.get(repo, history, Some(id))?;
            self.note(&files);
        }
        match self.unseen.first() {
            Some(&i) => {
                let name = self.specs[i].name;
                Err(Error::invalid(format!("no commit has a file {name}"))
                    .named("unknown-path")
                    .about(name))
            }
            None => Ok(()),
        }
    }
}
