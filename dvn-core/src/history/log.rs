//! The log joins a history walk to the names and details shown for
//! each entry. Only the drawing follows edges past hidden commits.
use super::{
    History,
    simplify::{Comparison, Selection, Step},
};
use crate::{
    Error, Log, Logged, Profile, Repo, Result,
    format::{Id, hex, parse},
    graph::Links,
    identity::DataIds,
    model::{Tree, tree_id},
    observation::Search,
    repo::{count, utc},
};
use std::{collections::BTreeMap, rc::Rc};

impl Repo {
    /// The newest commits, at most `limit` of them. If there are paths, only commits that
    /// changed one of them count.
    pub fn log(&self, limit: Option<u64>, paths: &[String]) -> Result<Log> {
        self.log_beside(limit, paths, &[])
    }
    /// The commits that a revision leads to, or with `A..B` those that B leads to and A
    /// does not. A...B keeps the commits on either side, except those in
    /// common. Without a revision, those of `HEAD`.
    pub fn log_of(
        &self,
        rev: Option<&str>,
        limit: Option<u64>,
        paths: &[String],
        beside: &[(String, crate::Lock)],
    ) -> Result<Log> {
        self.log_matching(rev, limit, paths, beside, None, false)
    }
    /// Commits that changed the row with this key, such as ["loan=2"].
    /// The columns and sheet are chosen as for show.
    pub fn log_key(
        &self,
        rev: Option<&str>,
        limit: Option<u64>,
        path: &str,
        beside: &[(String, crate::Lock)],
        key: &[String],
        opts: crate::ShowOptions,
    ) -> Result<Log> {
        self.log_matching(
            rev,
            limit,
            &[path.to_string()],
            beside,
            Some((key, opts)),
            false,
        )
    }
    /// A log with an optional row filter. In a graph the commits of a
    /// branch stay together and the limit applies in that order.
    pub fn log_matching(
        &self,
        rev: Option<&str>,
        limit: Option<u64>,
        paths: &[String],
        beside: &[(String, crate::Lock)],
        row: Option<(&[String], crate::ShowOptions)>,
        graph: bool,
    ) -> Result<Log> {
        let search = match (row, paths) {
            (None, _) => None,
            (Some((key, opts)), [path]) => Some(Search::new(path, opts, key, self.limits.ahead())?),
            _ => return Err(Error::invalid("with --key give one file after --")),
        };
        self.log_with(
            History::log(self, rev, graph)?,
            limit,
            paths,
            beside,
            search,
            graph,
        )
    }
    /// The page shown by --oneline has no total. Stop at its last
    /// entry once the graph also knows where the visible lines lead.
    #[doc(hidden)]
    pub fn log_page(
        &self,
        rev: Option<&str>,
        limit: u64,
        paths: &[String],
        beside: &[(String, crate::Lock)],
        graph: bool,
    ) -> Result<Log> {
        let mut history = History::log(self, rev, graph)?;
        history.short = limit > 0;
        self.log_with(history, Some(limit), paths, beside, None, graph)
    }
    /// The one commit that a revision names, as the log has it.
    pub fn log_one(&self, rev: &str, beside: &[(String, crate::Lock)]) -> Result<Log> {
        self.log_with(
            History::one(self, self.resolve(rev)?)?,
            Some(1),
            &[],
            beside,
            None,
            false,
        )
    }
    /// The same, and each of these locks is named at the newest commit that has exactly
    /// its files. They come with the name of what has them, such as a branch of Git.
    pub fn log_beside(
        &self,
        limit: Option<u64>,
        paths: &[String],
        beside: &[(String, crate::Lock)],
    ) -> Result<Log> {
        self.log_of(None, limit, paths, beside)
    }
    fn log_with(
        &self,
        mut history: History,
        limit: Option<u64>,
        paths: &[String],
        beside: &[(String, crate::Lock)],
        search: Option<Search>,
        graph: bool,
    ) -> Result<Log> {
        let mut names = Names::new(beside)?;
        let limit = limit.unwrap_or(u64::MAX);
        let mut log = Log {
            commits: Vec::new(),
            all: 0,
            paths: paths.to_vec(),
            graph: None,
        };
        let mut selection = Selection::new(paths, search, std::mem::take(&mut history.tips))?;
        // An empty range says nothing about whether a path exists.
        if history.is_empty() {
            return Ok(log);
        }
        names.local(self)?;
        let mut links = graph.then(Links::default);
        loop {
            let wanted = limit.saturating_sub(log.all);
            if history.short
                && wanted == 0
                && selection.known()
                && links.as_ref().is_none_or(Links::closed)
            {
                break;
            }
            let Some(id) = history.next(self, graph, wanted)? else {
                break;
            };
            // Beyond the last entry an unfiltered log needs only a count
            // and the ends of the lines drawn from visible commits.
            if paths.is_empty() && wanted == 0 {
                if let Some(links) = &mut links {
                    links.keep(id, None);
                }
                log.all += 1;
                continue;
            }
            let Some(step) = selection.step(self, &mut history, id, !names.by_tree.is_empty())?
            else {
                continue;
            };
            let hidden = match step {
                Step::Inherited { from, tree } => {
                    if let Some(links) = &mut links {
                        links.skip(id, from);
                    }
                    tree
                }
                Step::Show(change) => {
                    if let Some(links) = &mut links {
                        links.keep(id, (wanted > 0).then(|| &history.commits[&id]));
                    }
                    log.all += 1;
                    if wanted > 0 {
                        log.commits
                            .push(names.entry(self, &mut history, id, change)?);
                        continue;
                    }
                    Some(change.new)
                }
            };
            // A Git name belongs to the newest matching tree, even
            // when the path filter hides that commit.
            if !names.by_tree.is_empty()
                && let Some(files) = hidden
            {
                let (key, _) = names.identity(self, history.commits[&id].tree, files)?;
                names.by_tree.remove(&key);
            }
        }
        log.graph = links.map(Links::finish);
        selection.check_names(self, &mut history)?;
        if let Some(cache) = history.cache {
            cache.save(self);
        }
        Ok(log)
    }
}

type Labels = BTreeMap<Id, Vec<String>>;

#[derive(Default)]
struct Names {
    // Older Git locks identify a tree. Newer ones name a particular commit.
    by_tree: Labels,
    pinned: Labels,
    tags: Labels,
    branches: Labels,
    head: Option<Id>,
    data: DataIds,
}
impl Names {
    fn new(beside: &[(String, crate::Lock)]) -> Result<Self> {
        let mut names = Self::default();
        for (name, lock) in beside {
            if let Some(id) = &lock.commit {
                names
                    .pinned
                    .entry(parse(id)?)
                    .or_default()
                    .push(name.clone());
            } else if let Ok(tree) = lock.tree().and_then(|tree| tree_id(&tree)) {
                names.by_tree.entry(tree).or_default().push(name.clone());
            }
        }
        Ok(names)
    }
    fn local(&mut self, repo: &Repo) -> Result<()> {
        self.tags = repo.tags_by_commit()?;
        // In a linked repository Git supplies the branch names.
        if matches!(repo.locked(), Ok(None)) {
            self.branches = repo.branches_by_commit();
            self.head = repo.state.tip;
        }
        Ok(())
    }
    fn identity(&mut self, repo: &Repo, tree: Id, files: Rc<Tree>) -> Result<(Id, Profile)> {
        if repo.profile == Profile::Gear {
            return Ok((tree, repo.profile));
        }
        self.data.data(repo, tree, Rc::unwrap_or_clone(files))
    }
    fn entry(
        &mut self,
        repo: &Repo,
        history: &mut History,
        id: Id,
        change: Comparison,
    ) -> Result<Logged> {
        let c = &history.commits[&id];
        let (added, modified, removed) = count(&change.old, &change.new);
        let (key, data_profile) = self.identity(repo, c.tree, change.new)?;
        let mut git = self.by_tree.remove(&key).unwrap_or_default();
        git.extend(self.pinned.remove(&id).unwrap_or_default());
        git.sort();
        let (message, notes) = match history.details.remove(&id) {
            Some(details) => details,
            None => {
                let commit = history.lookup(repo, id)?;
                (commit.message, commit.notes)
            }
        };
        Ok(Logged {
            observation: change.row,
            id: hex(&id),
            parent: c.parent.map(|p| hex(&p)),
            merged: c.merged.iter().map(hex).collect(),
            time: utc(c.time),
            added,
            modified,
            removed,
            message,
            tags: self.tags.remove(&id).unwrap_or_default(),
            branches: self.branches.remove(&id).unwrap_or_default(),
            head: self.head == Some(id),
            git,
            notes,
            data: hex(&key),
            data_profile,
        })
    }
}
