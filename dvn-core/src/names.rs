//! Names that move with the commits: branches, and what `HEAD` names.
//!
//! They live in the state record, so one replacement of `HEAD` in the folder of the
//! repository moves any number of them at once, or none.
use crate::{Error, FileState, Repo, Result, bad, format::*, model::*, repo::utc};

/// One part of a name, between slashes.
fn part(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    (1..=100).contains(&name.len())
        && name.bytes().all(plain)
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && !name.ends_with('.')
        && !name.to_ascii_lowercase().ends_with(".lock")
        && !name.contains("..")
}
/// Whether a branch may have this name. It must not look like another revision.
pub(crate) fn branch(name: &str) -> Result<()> {
    let wrong = |why: &str| {
        Err(Error::invalid(format!("{name:?} cannot be a branch: {why}")).named("bad-name"))
    };
    if name.len() > 200 || !name.split('/').all(part) {
        return wrong(
            "use A-Z a-z 0-9 . _ - in parts that / separates, and start each part with a letter or a digit",
        );
    }
    if name.eq_ignore_ascii_case("head") {
        return wrong("HEAD is where the working files are");
    }
    if name.len() >= 8 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
        return wrong("it could be the ID of a commit");
    }
    Ok(())
}
/// Whether a remote may have this name: one part of the name of a branch.
pub(crate) fn remote(name: &str) -> Result<()> {
    match part(name) && !name.eq_ignore_ascii_case("head") {
        true => Ok(()),
        false => Err(Error::invalid(format!(
            "{name:?} cannot be a remote: use 1 to 100 of A-Z a-z 0-9 . _ - and start with a letter or a digit"
        ))
        .named("bad-name")),
    }
}
/// Whether this can be kept as the address of a remote.
pub(crate) fn address(address: &str) -> Result<()> {
    match !address.is_empty() && address.len() <= 4096 && !address.chars().any(char::is_control) {
        true => Ok(()),
        false => Err(Error::invalid(
            "the address of a remote is one line of at most 4096 bytes",
        )),
    }
}
/// Whether a state may hold this name in full.
pub(crate) fn full(name: &str) -> Result<()> {
    if let Some(rest) = name.strip_prefix(HEADS) {
        return branch(rest);
    }
    if let Some((remote, rest)) = name
        .strip_prefix(REMOTES)
        .and_then(|rest| rest.split_once('/'))
        && part(remote)
    {
        return branch(rest);
    }
    Err(bad(format!("{name:?} is no name for a commit")))
}

fn taken_ref(old: &str, name: &str) -> Error {
    Error::conflict(format!("{old} and {name} cannot both be references")).named("name-taken")
}

/// A branch and the commit that it names.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Branch {
    pub name: String,
    /// The ID of the commit in full, with its time in UTC and its message. Empty for the
    /// branch of `HEAD` before its first commit.
    pub commit: String,
    pub time: String,
    pub message: String,
    /// Whether `HEAD` names it.
    pub current: bool,
}
/// What `HEAD` names.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Head {
    /// None if it names a commit and no branch.
    pub branch: Option<String>,
    /// None before the first commit.
    pub commit: Option<String>,
}
/// Where `HEAD` is after it was moved.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Switched {
    pub head: Head,
    /// Whether the branch is new.
    pub created: bool,
    /// The working files that were changed.
    pub files: Vec<(String, FileState)>,
    /// The commit where `HEAD` was, if no branch and no tag leads to it any more. `gc`
    /// removes it.
    pub left: Option<String>,
}
/// Where to move `HEAD`.
#[derive(Clone, Copy, Debug)]
pub enum Start<'a> {
    /// A branch that exists.
    Branch(&'a str),
    /// A new branch at a revision, or where `HEAD` is.
    New(&'a str, Option<&'a str>),
    /// A commit, and no branch.
    Detached(&'a str),
}

impl Repo {
    /// What `HEAD` names.
    pub fn head(&self) -> Head {
        Head {
            branch: self.state.head.clone(),
            commit: self.state.tip.map(|tip| hex(&tip)),
        }
    }
    /// The branch that HEAD names, even before the first commit.
    pub fn symbolic_head(&self) -> Result<&str> {
        self.leads()?;
        self.state.head.as_deref().ok_or_else(|| {
            Error::conflict("HEAD is on no branch")
                .named("detached-head")
                .next("start a branch here", "dvn switch -c NAME")
        })
    }
    fn branch_of(&self, name: &str, id: Option<Id>) -> Result<Branch> {
        let commit = id.map(|id| self.commit_obj(id)).transpose()?;
        Ok(Branch {
            name: name.to_string(),
            commit: id.map(|id| hex(&id)).unwrap_or_default(),
            time: commit.as_ref().map(|c| utc(c.time)).unwrap_or_default(),
            message: commit.map(|c| c.message).unwrap_or_default(),
            current: self.state.head.as_deref() == Some(name),
        })
    }
    /// The branches by name. Those of remotes are named `REMOTE/BRANCH` and come with
    /// `remote`.
    pub fn branches(&self, remote: bool) -> Result<Vec<Branch>> {
        let mut all = Vec::new();
        for (name, id) in &self.state.refs {
            let short = match (name.strip_prefix(HEADS), name.strip_prefix(REMOTES)) {
                (Some(short), _) => short,
                (_, Some(short)) if remote => short,
                _ => continue,
            };
            let mut branch = self.branch_of(short, Some(*id))?;
            branch.current &= name.starts_with(HEADS);
            all.push(branch)
        }
        Ok(all)
    }
    /// The names of the branches, of here and of remotes, by the commit that each names.
    pub(crate) fn branches_by_commit(&self) -> std::collections::BTreeMap<Id, Vec<String>> {
        let mut all: std::collections::BTreeMap<Id, Vec<String>> = Default::default();
        for (name, id) in &self.state.refs {
            let short = name.strip_prefix(HEADS).or(name.strip_prefix(REMOTES));
            all.entry(*id).or_default().extend(short.map(String::from))
        }
        all
    }
    /// With a lock, the branches of Git lead and the data follows them.
    pub(crate) fn leads(&self) -> Result<()> {
        match self.locked()? {
            None => Ok(()),
            Some(_) => Err(Error::invalid(
                "this repository follows Git, whose branches say which data is in place",
            )
            .named("follows-git")
            .next("change the branch", "git switch NAME")),
        }
    }
    /// Publish a state that differs from this one in its names.
    pub(crate) fn set(&mut self, change: impl FnOnce(&mut State)) -> Result<bool> {
        self.update_refs(None, change)
    }
    fn update_refs(
        &mut self,
        rename: Option<(&str, &str)>,
        change: impl FnOnce(&mut State),
    ) -> Result<bool> {
        let mut state = self.state.clone();
        change(&mut state);
        if state.encode()? == self.state.encode()? {
            return Ok(false);
        }
        let staged = self.stage_state(state)?;
        self.switch_refs(staged, rename, None, |_, _| Ok(()))?;
        Ok(true)
    }
    // Check the final set of names. A rename can free a prefix in the same
    // transaction. Older repositories can still remove either half of a collision.
    pub(crate) fn check_refs(&self, state: &State) -> Result<()> {
        let old = &self.state.refs;
        if state.refs.keys().all(|name| old.contains_key(name)) {
            return Ok(());
        }
        self.check_ref_names(state.refs.keys())
    }
    pub(crate) fn check_ref_names<'a>(&self, refs: impl Iterator<Item = &'a String>) -> Result<()> {
        let old = &self.state.refs;
        let mut names = std::collections::HashMap::new();
        for name in refs {
            if let Some(other) = names.insert(name.to_ascii_lowercase(), name)
                && (!old.contains_key(name) || !old.contains_key(other))
            {
                return Err(taken_ref(other, name));
            }
        }
        for (lower, name) in &names {
            for (end, _) in lower.match_indices('/') {
                if let Some(prefix) = names.get(&lower[..end])
                    && (!old.contains_key(*name) || !old.contains_key(*prefix))
                {
                    return Err(taken_ref(prefix, name));
                }
            }
        }
        Ok(())
    }
    /// The error for a tag whose name a branch has already.
    pub(crate) fn free_of_branches(&self, name: &str) -> Result<()> {
        match self
            .state
            .branch_names()
            .find(|old| old.eq_ignore_ascii_case(name))
        {
            Some(old) => Err(Error::conflict(format!("there is a branch {old} already"))
                .named("branch-exists")
                .next("list the branches", "dvn branch")),
            None => Ok(()),
        }
    }
    /// HEAD is detached during replay, but the original branch is still in use.
    pub(crate) fn not_rebasing(&self, name: &str) -> Result<()> {
        if let Some((Some(branch), _)) =
            self.state.sequence.as_ref().and_then(|s| s.rebase.as_ref())
            && branch == name
        {
            return Err(
                Error::conflict(format!("the branch {name} is being rebased"))
                    .named("branch-in-use"),
            );
        }
        Ok(())
    }
    /// Existing branches remain readable even if their name looks like a full ref.
    fn new_branch_name(&self, name: &str) -> Result<()> {
        branch(name)?;
        self.not_rebasing(name)?;
        if name.starts_with("refs/") {
            return Err(
                Error::invalid(format!("{name:?} looks like a full reference")).named("bad-name"),
            );
        }
        // `origin/main` is where the branch main of the remote origin was last seen.
        if let Some((remote, _)) = name.split_once('/')
            && self.state.settings.remotes.contains_key(remote)
        {
            return Err(Error::invalid(format!(
                "{name:?} cannot be a branch: names that start with {remote}/ are the branches of the remote {remote}"
            ))
            .named("bad-name"));
        }
        Ok(())
    }
    /// The error for a name that a branch or a tag has already.
    pub(crate) fn free(&self, name: &str) -> Result<()> {
        self.new_branch_name(name)?;
        let taken = |what: &str, old: &str| {
            Error::conflict(format!("there is a {what} {old} already"))
                .named("branch-exists")
                .next("list the branches", "dvn branch")
        };
        if let Some(old) = self
            .state
            .branch_names()
            .find(|old| old.eq_ignore_ascii_case(name))
        {
            return Err(taken("branch", old));
        }
        if let Some(old) = self
            .tag_names()?
            .iter()
            .find(|old| old.eq_ignore_ascii_case(name))
        {
            return Err(taken("tag", old));
        }
        Ok(())
    }
    pub(crate) fn no_branch(&self, name: &str) -> Error {
        Error::invalid(format!("there is no branch {name}"))
            .named("unknown-revision")
            .next("list the branches", "dvn branch")
    }
    /// Keep the familiar spelling in messages unless an older repository
    /// could resolve it as a local branch or a full ref.
    pub(crate) fn tracking_revision(&self, short: &str) -> String {
        if self.state.branch(short).is_some() || short.starts_with("refs/") {
            format!("{REMOTES}{short}")
        } else {
            short.to_string()
        }
    }
    fn tracking(&self, rev: &str) -> Option<(String, String)> {
        let rev = match rev.strip_prefix(REMOTES) {
            Some(short) => short,
            None if self.state.branch(rev).is_some() || rev.starts_with("refs/") => return None,
            None => rev,
        };
        let (remote, branch) = rev.split_once('/')?;
        self.state.refs.get(&format!("{REMOTES}{rev}"))?;
        Some((remote.into(), branch.into()))
    }
    fn unique_remote(&self, name: &str) -> Option<String> {
        let mut all = self.state.settings.remotes.keys().filter(|remote| {
            self.state
                .refs
                .contains_key(&format!("{REMOTES}{remote}/{name}"))
        });
        let remote = all.next()?;
        // The guess already identified a tracking ref. A local branch may
        // have its short spelling in a clone or an older repository.
        all.next()
            .is_none()
            .then(|| format!("{REMOTES}{remote}/{name}"))
    }
    /// Whether checkout can switch to this branch, including a unique remote match.
    pub fn switchable(&self, name: &str) -> bool {
        self.state.branch(name).is_some()
            || self.state.head.as_deref() == Some(name)
            || (self.unique_remote(name).is_some() && self.resolve(name).is_err())
    }
    /// A new branch at a revision. HEAD stays where it is.
    pub fn branch(&mut self, name: &str, rev: Option<&str>) -> Result<Branch> {
        self.mutation()?;
        self.leads()?;
        self.free(name)?;
        let id = self.resolve(rev.unwrap_or("HEAD"))?;
        self.whole_at(id)?;
        let follows = rev.and_then(|rev| self.tracking(rev));
        self.set(|state| {
            state.refs.insert(format!("{HEADS}{name}"), id);
            if let Some(up) = follows {
                state.settings.upstreams.insert(name.into(), up);
            }
        })?;
        self.branch_of(name, Some(id))
    }
    /// Remove a branch, and say what it named. Its commits stay if another name leads to
    /// them. Without force, its upstream (or HEAD) must lead to them.
    pub fn branch_delete(&mut self, name: &str, force: bool) -> Result<Branch> {
        self.mutation()?;
        self.leads()?;
        self.not_rebasing(name)?;
        if self.state.head.as_deref() == Some(name) {
            return Err(
                Error::conflict(format!("the working files are on the branch {name}"))
                    .named("branch-in-use")
                    .next("go to another one first", "dvn switch NAME"),
            );
        }
        let id = self
            .state
            .branch(name)
            .ok_or_else(|| self.no_branch(name))?;
        let (reference, tip) = self.upstream_of(name).map_or_else(
            || ("HEAD".to_string(), self.state.tip),
            |(name, id)| (name, Some(id)),
        );
        if !force
            && !tip
                .map(|tip| crate::history::History::is_ancestor(self, id, tip))
                .transpose()?
                .unwrap_or(false)
        {
            return Err(Error::conflict(format!(
                "the branch {name} has commits that {reference} does not lead to"
            ))
            .named("not-merged")
            .next("remove it all the same", format!("dvn branch -D {name}")));
        }
        let gone = self.branch_of(name, Some(id))?;
        self.set(|state| {
            state.refs.remove(&format!("{HEADS}{name}"));
            state.settings.upstreams.remove(name);
        })?;
        Ok(gone)
    }
    /// Give a branch another name: the one that is named, or that of `HEAD`.
    pub fn branch_rename(&mut self, old: Option<&str>, new: &str) -> Result<Branch> {
        self.mutation()?;
        self.leads()?;
        let old = match (old, &self.state.head) {
            (Some(old), _) => old.to_string(),
            (None, Some(head)) => head.clone(),
            (None, None) => {
                return Err(Error::invalid("HEAD names a commit and no branch")
                    .next("name the branch", "dvn branch -m OLD NEW"));
            }
        };
        self.not_rebasing(&old)?;
        let current = self.state.head.as_deref() == Some(&old);
        let id = self.state.branch(&old);
        if id.is_none() && !current {
            return Err(self.no_branch(&old));
        }
        if !old.eq_ignore_ascii_case(new) {
            self.free(new)?
        } else {
            self.new_branch_name(new)?
        }
        self.update_refs(Some((&old, new)), |state| {
            state.refs.remove(&format!("{HEADS}{old}"));
            if let Some(id) = id {
                state.refs.insert(format!("{HEADS}{new}"), id);
            }
            if current {
                state.head = Some(new.to_string())
            }
            if let Some(follows) = state.settings.upstreams.remove(&old) {
                state.settings.upstreams.insert(new.to_string(), follows);
            }
        })?;
        self.branch_of(new, id)
    }
    /// Move `HEAD`, and put the files of its new commit in place.
    ///
    /// A file that is the same in both commits stays as it is, with changes that are not
    /// committed. One that differs must be as the old commit has it, or the switch is
    /// refused. With `force`, every tracked file is made what the new commit has.
    pub fn switch_to(&mut self, start: Start<'_>, force: bool) -> Result<Switched> {
        self.worktree()?;
        self.mutation()?;
        self.leads()?;
        self.not_merging()?;
        // Only guess a remote for a missing branch, never for --detach or a tag.
        let guessed;
        let start = if let Start::Branch(name) = start
            && self.state.branch(name).is_none()
            && self.state.head.as_deref() != Some(name)
            && let Some(remote) = self.unique_remote(name)
            && self.resolve(name).is_err()
        {
            guessed = remote;
            Start::New(name, Some(&guessed))
        } else {
            start
        };
        let mut follows = None;
        let (head, tip, created) = match start {
            Start::Branch(name) => match self.state.branch(name) {
                Some(id) => (Some(name.to_string()), Some(id), false),
                None if self.state.head.as_deref() == Some(name) => {
                    (self.state.head.clone(), None, false)
                }
                None => {
                    let e = self.no_branch(name);
                    return Err(match self.resolve(name) {
                        Ok(_) => e.next(
                            "go to that commit without a branch",
                            format!("dvn switch --detach {name}"),
                        ),
                        Err(_) => e.next("make it", format!("dvn switch -c {name}")),
                    });
                }
            },
            Start::New(name, rev) => {
                self.free(name)?;
                follows = rev.and_then(|rev| self.tracking(rev));
                let tip = match rev {
                    Some(rev) => Some(self.resolve(rev)?),
                    None => self.state.tip,
                };
                (Some(name.to_string()), tip, true)
            }
            Start::Detached(rev) => (None, Some(self.resolve(rev)?), false),
        };
        let left = if self.state.head.is_none() {
            self.left_behind(head.as_deref(), tip)?
        } else {
            None
        };
        let files = self.switch_head(head, tip, force, follows, None)?;
        Ok(Switched {
            head: self.head(),
            created,
            files,
            left,
        })
    }
    /// These commits as a log has them: each before its parents, and of those that can
    /// come next the newest first. With equal times they stay in the order given.
    pub(crate) fn by_time(&self, ids: Vec<Id>) -> Result<Vec<Id>> {
        crate::history::History::by_time(self, ids)
    }
    /// The commits that names start from: `HEAD`, every branch, and every tag that can be
    /// read and whose commit is here.
    pub(crate) fn starts(&self) -> Vec<Id> {
        self.named_tips(self.state.tip, None)
    }
    fn named_tips(&self, tip: Option<Id>, replacing: Option<&str>) -> Vec<Id> {
        let mut starts = self.state.branch_tips(tip, replacing);
        let tags = self.tag_commits().into_iter();
        starts.extend(tags.filter(|id| self.commit_obj(*id).is_ok()));
        starts
    }
    /// Check the proposed names before publication. An unreadable history
    /// must not make an already completed reset look safe to retry.
    pub(crate) fn left_behind(
        &self,
        head: Option<&str>,
        tip: Option<Id>,
    ) -> Result<Option<String>> {
        let Some(was) = self.state.tip else {
            return Ok(None);
        };
        if tip == Some(was) {
            return Ok(None);
        }
        let tips = self.named_tips(tip, head);
        let missing = crate::history::Ancestry::default().unreachable(self, &tips, [was])?;
        Ok(missing.contains(&was).then(|| hex(&was)))
    }
}

impl State {
    pub(crate) fn branch_tips(&self, tip: Option<Id>, replacing: Option<&str>) -> Vec<Id> {
        let mut starts: Vec<Id> = tip.into_iter().collect();
        let replaced = replacing.map(|branch| format!("{HEADS}{branch}"));
        starts.extend(
            self.refs
                .iter()
                .filter_map(|(name, id)| (Some(name) != replaced.as_ref()).then_some(*id)),
        );
        starts
    }
}
