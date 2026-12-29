//! Merging: two lines of commits become one.
//!
//! A merge compares, for each path, the ID of the file in the base, in the commit of
//! `HEAD` and in the other commit. No content is read. A file that both sides changed is
//! a conflict: the working file stays as `HEAD` has it, nothing is written into it, and
//! the state keeps the three sides until the person has settled it.
use crate::{
    Committed, Error, FileState, Head, Repo, Restored, Result,
    checkout::Goal,
    format::*,
    model::{Merging, Tree, changed_paths, changes, save_tree},
};
use std::collections::{BTreeMap, BTreeSet};

/// The side of a conflict that the merge base has, as a revision.
pub const BASE: &str = ":base";
/// The side that the commit of `HEAD` has.
pub const OURS: &str = ":ours";
/// The side that the merged commit has.
pub const THEIRS: &str = ":theirs";
pub(crate) const SIDES: [&str; 3] = [BASE, OURS, THEIRS];

/// How both sides changed a file that is unmerged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Unmerged {
    /// Both have the file, with different content.
    BothModified,
    /// Both have the file, with different content, and the base has none.
    BothAdded,
    /// The commit of `HEAD` has no such file, and the other one changed it.
    DeletedByUs,
    /// The other commit has no such file, and the one of `HEAD` changed it.
    DeletedByThem,
}
impl Unmerged {
    pub(crate) fn of(sides: &[Option<Id>; 3]) -> Self {
        match sides {
            [_, None, _] => Self::DeletedByUs,
            [_, _, None] => Self::DeletedByThem,
            [None, _, _] => Self::BothAdded,
            _ => Self::BothModified,
        }
    }
    /// The name in JSON.
    pub fn name(self) -> &'static str {
        match self {
            Self::BothModified => "both-modified",
            Self::BothAdded => "both-added",
            Self::DeletedByUs => "deleted-by-us",
            Self::DeletedByThem => "deleted-by-them",
        }
    }
    /// The same in words, as Git has them.
    pub fn words(self) -> &'static str {
        match self {
            Self::BothModified => "both modified",
            Self::BothAdded => "both added",
            Self::DeletedByUs => "deleted by us",
            Self::DeletedByThem => "deleted by them",
        }
    }
    /// The two letters of `status -s`, as Git has them.
    pub fn letters(self) -> &'static str {
        match self {
            Self::BothModified => "UU",
            Self::BothAdded => "AA",
            Self::DeletedByUs => "DU",
            Self::DeletedByThem => "UD",
        }
    }
}
/// How a merge ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum MergeEnd {
    /// The branch had the other commit already.
    UpToDate,
    /// The branch moved forward to the other commit, without a new commit.
    Forward,
    /// A commit with two parents was made.
    Merged,
    /// Both sides changed some files. The merge is open until they are settled.
    Conflicts,
    /// A merge that was open is undone.
    Aborted,
}
/// What a merge did.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Merged {
    pub end: MergeEnd,
    /// Where `HEAD` is now.
    pub head: Head,
    /// The commit that was merged.
    pub from: String,
    /// The new commit with two parents, if one was made.
    pub commit: Option<String>,
    /// The working files that changed.
    pub files: Vec<(String, FileState)>,
    /// The files that both sides changed.
    pub unmerged: Vec<(String, Unmerged)>,
}
/// How to merge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct MergeOptions {
    /// Refuse unless the branch can move forward without a new commit.
    pub ff_only: bool,
    /// Make a commit with two parents also where the branch could move forward.
    pub no_ff: bool,
}
impl MergeOptions {
    pub fn new(ff_only: bool, no_ff: bool) -> Self {
        Self { ff_only, no_ff }
    }
}
pub(crate) type Conflicts = BTreeMap<String, [Option<Id>; 3]>;

/// A merge or a replay must check the working copies of conflicted
/// files too, even though the result keeps our version of them.
pub(crate) fn merge_paths(head: &Tree, result: &Tree, conflicts: &Conflicts) -> Vec<String> {
    let mut paths: Vec<_> = changed_paths(head, result).cloned().collect();
    if !conflicts.is_empty() {
        paths.extend(conflicts.keys().filter(|p| head.contains_key(*p)).cloned());
        paths.sort_unstable();
        paths.dedup();
    }
    paths
}

/// Merge by file: what each path gets, and the paths that both sides changed with their
/// content in the base, in ours and in theirs. A path is unchanged on a side only if
/// every base has what that side has. The result has a conflicted file as ours has it.
pub(crate) fn three_way(bases: &[Tree], ours: &Tree, theirs: &Tree) -> (Tree, Conflicts) {
    let mut result = ours.clone();
    let mut conflicts = BTreeMap::new();
    for (p, o, t) in changes(ours, theirs) {
        // What all bases have there, if they agree. None is then a base without the file.
        let first = bases.first().map(|base| base.get(p).copied());
        let base = first.filter(|first| bases.iter().all(|base| base.get(p).copied() == *first));
        if base == Some(o) {
            match t {
                Some(id) => result.insert(p.clone(), id),
                None => result.remove(p),
            };
        } else if base != Some(t) {
            // Bases that differ have no one content: the first that has the file stands
            // for them, so that the file counts as one that was there before.
            let before = match base {
                Some(base) => base,
                None => bases.iter().find_map(|base| base.get(p).copied()),
            };
            conflicts.insert(p.clone(), [before, o, t]);
        }
    }
    if let [base] = bases {
        let left = renames(base, ours);
        let right = renames(base, theirs);
        for (old, new) in left.iter().chain(&right) {
            let before = base[*old];
            let other = if left.get(old) == Some(new) {
                theirs
            } else {
                ours
            };
            if other.contains_key(*new) {
                // Both moved it there, or a separate addition occupies the
                // destination. The ordinary comparison already covers both.
                continue;
            }
            if let Some(&edited) = other.get(*old) {
                conflicts.remove(*old);
                result.remove(*old);
                result.insert((*new).clone(), edited);
            } else {
                // Rename/delete or two different destinations. Leave each
                // destination as ours has it and retain its three stages.
                let stages = [
                    Some(before),
                    ours.get(*new).copied(),
                    theirs.get(*new).copied(),
                ];
                conflicts.insert((*new).clone(), stages);
                if !ours.contains_key(*new) {
                    result.remove(*new);
                }
            }
        }
    }
    (result, conflicts)
}

// Only a one-to-one match of deleted and added file IDs is a rename.
// Never infer identity from a similar table or pick an arbitrary duplicate.
fn renames<'a>(base: &'a Tree, side: &'a Tree) -> BTreeMap<&'a String, &'a String> {
    let unique = |a: &'a Tree, b: &Tree| {
        let mut names = BTreeMap::new();
        for (name, id) in a {
            if !b.contains_key(name) {
                names
                    .entry(id)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(name));
            }
        }
        names
    };
    let removed = unique(base, side);
    if removed.is_empty() {
        return BTreeMap::new();
    }
    let added = unique(side, base);
    removed
        .into_iter()
        .filter_map(|(id, old)| Some((old?, (*added.get(id)?)?)))
        .collect()
}

fn none() -> Error {
    Error::invalid("there is no merge under way")
        .named("no-merge")
        .next("see where things are", "dvn status")
}
impl Repo {
    /// What is under way: its name, its command, and the name of the error that says so.
    pub(crate) fn under_way(&self) -> Option<(&'static str, &'static str, &'static str)> {
        match (&self.state.sequence, &self.state.merge) {
            (Some(sequence), _) if sequence.rebase.is_some() => {
                Some(("rebase", "dvn rebase", "rebase-in-progress"))
            }
            (Some(_), _) => Some(("cherry-pick", "dvn cherry-pick", "cherry-pick-in-progress")),
            (None, Some(_)) => Some(("merge", "dvn merge", "merge-in-progress")),
            (None, None) => None,
        }
    }
    /// Refuse while a merge, a cherry-pick or a rebase is open.
    pub(crate) fn not_merging(&self) -> Result<()> {
        let Some((what, command, name)) = self.under_way() else {
            return Ok(());
        };
        Err(Error::conflict(format!("a {what} is under way"))
            .named(name)
            .next("see what is left of it", "dvn status")
            .next("end it", format!("{command} --continue"))
            .next("or go back to before it", format!("{command} --abort")))
    }
    /// The commits that an open merge has as its base: for a merge the best common
    /// ancestors of both sides, and for a commit that is applied alone the one before it.
    fn open_bases(&self, ours: Id, theirs: Id) -> Result<Vec<Tree>> {
        if self.state.sequence.is_some() {
            return Ok(vec![self.tree(self.commit_obj(theirs)?.parent)?]);
        }
        self.base_trees(&self.bases(ours, theirs)?, 0)
    }
    // A virtual merge has the union of its parents' ancestors. Reduce their
    // pairwise bases before recursively merging the next base. Never publish
    // a synthetic commit or invent bytes for a conflicted virtual tree.
    fn base_trees(&self, bases: &[Id], depth: usize) -> Result<Vec<Tree>> {
        let trees = bases
            .iter()
            .map(|&id| self.tree(Some(id)))
            .collect::<Result<Vec<_>>>()?;
        if trees.len() < 2 || depth >= 32 {
            return Ok(trees);
        }
        let mut combined = trees[0].clone();
        for (n, &next) in bases.iter().enumerate().skip(1) {
            let mut common = BTreeSet::new();
            for &parent in &bases[..n] {
                common.extend(self.bases(parent, next)?);
            }
            let mut best = Vec::new();
            'candidate: for &id in &common {
                for &other in &common {
                    if id != other && crate::history::History::is_ancestor(self, id, other)? {
                        continue 'candidate;
                    }
                }
                best.push(id);
            }
            let ancestors = if best.is_empty() {
                vec![Tree::new()]
            } else {
                self.base_trees(&best, depth + 1)?
            };
            let (tree, conflicts) = three_way(&ancestors, &combined, &trees[n]);
            if !conflicts.is_empty() || crate::paths::names(tree.keys()).is_err() {
                return Ok(trees);
            }
            combined = tree;
        }
        Ok(vec![combined])
    }
    /// Refuse while a file of the merge is unmerged.
    pub(crate) fn settled(&self) -> Result<()> {
        let open = self.state.merge.as_ref().map(|merge| &merge.conflicts);
        let Some((p, _)) = open.and_then(|open| open.first_key_value()) else {
            return Ok(());
        };
        let others = match open.map_or(0, |open| open.len()) - 1 {
            0 => String::new(),
            1 => " and 1 other file".into(),
            n => format!(" and {n} other files"),
        };
        let word = crate::word(p);
        let what = match others.is_empty() {
            true => "is unmerged: both sides changed it",
            false => "are unmerged: both sides changed them",
        };
        Err(Error::conflict(format!("{p}{others} {what}"))
            .named("unmerged")
            .about(p.clone())
            .next(
                "see what the other side has",
                format!("dvn diff --theirs -- {word}"),
            )
            .next("once the file is right", format!("dvn add -- {word}"))
            .next(
                match self.state.sequence {
                    None => "or go back to before the merge",
                    Some(_) => "or go back to before it",
                },
                format!(
                    "{} --abort",
                    self.under_way().map_or("dvn merge", |way| way.1)
                ),
            ))
    }
    /// The unmerged files, each with how both sides changed it.
    pub fn unmerged(&self) -> Vec<(String, Unmerged)> {
        let open = self.state.merge.iter().flat_map(|merge| &merge.conflicts);
        open.map(|(p, sides)| (p.clone(), Unmerged::of(sides)))
            .collect()
    }
    /// The files of one side of the conflicts.
    pub(crate) fn side(&self, side: usize) -> Result<Tree> {
        let merge = self.state.merge.as_ref().ok_or_else(none)?;
        let files = merge.conflicts.iter();
        Ok(files
            .filter_map(|(p, sides)| Some((p.clone(), sides[side]?)))
            .collect())
    }
    /// The unmerged files matching the given paths, folders or patterns. With no
    /// paths, take all of them. Only those that this side has, or that are tracked.
    pub fn unmerged_paths(&self, rev: &str, specs: &[String]) -> Result<Vec<String>> {
        let side = SIDES.iter().position(|side| *side == rev);
        let side = side.ok_or_else(|| Error::invalid(format!("{rev} is no side of a merge")))?;
        let merge = self.state.merge.as_ref().ok_or_else(none)?;
        let has =
            |p: &String| merge.conflicts[p][side].is_some() || self.state.tracked.contains_key(p);
        let all = merge.conflicts.keys();
        if specs.is_empty() || specs.iter().any(|spec| spec.is_empty()) {
            return Ok(all.filter(|p| has(p)).cloned().collect());
        }
        let mut found = BTreeSet::new();
        for spec in specs {
            let matcher = crate::paths::Pathspec::new(spec)?;
            let inside: Vec<&String> = all.clone().filter(|p| matcher.matches(p)).collect();
            if inside.is_empty() {
                return Err(Error::invalid(format!("{spec} is not unmerged"))
                    .named("unknown-path")
                    .about(spec.clone())
                    .next("list the unmerged files", "dvn status"));
            }
            if let [p] = inside[..]
                && p == spec
                && !has(p)
            {
                return Err(self.no_file(rev, p));
            }
            found.extend(inside.into_iter().filter(|p| has(p)).cloned())
        }
        Ok(found.into_iter().collect())
    }
    /// Where a comparison of the two branches starts, and whether there
    /// was a choice of bases, as there can be after a criss-cross merge.
    pub fn merge_base(&self, left: &str, right: &str) -> Result<(String, bool)> {
        let bases = self.bases(self.resolve(left)?, self.resolve(right)?)?;
        match bases.as_slice() {
            [] => Err(
                Error::conflict(format!("{left} and {right} have no commit in common"))
                    .named("unrelated-histories"),
            ),
            [base] => Ok((hex(base), false)),
            _ => Ok((hex(&self.by_time(bases)?[0]), true)),
        }
    }
    /// The best common ancestors of two commits: those that both come from, and that no
    /// other such commit comes from.
    pub(crate) fn bases(&self, ours: Id, theirs: Id) -> Result<Vec<Id>> {
        crate::history::History::bases(self, ours, theirs)
    }
    /// The message of a merge, as Git writes it.
    fn merge_message(&self, name: &str) -> Result<String> {
        let what = if self.tagged(name)?.is_some() {
            "tag"
        } else if self.state.branch(name).is_some() {
            "branch"
        } else if self.named(name).is_some() {
            "remote-tracking branch"
        } else {
            "commit"
        };
        let into = match self.state.head.as_deref() {
            Some("main" | "master") => String::new(),
            Some(branch) => format!(" into {branch}"),
            None => " into HEAD".into(),
        };
        Ok(format!("Merge {what} '{name}'{into}"))
    }
    fn merged(&self, end: MergeEnd, from: Id, files: Vec<(String, FileState)>) -> Merged {
        Merged {
            end,
            head: self.head(),
            from: hex(&from),
            commit: match end {
                MergeEnd::Merged => self.state.tip.map(|tip| hex(&tip)),
                _ => None,
            },
            files,
            unmerged: self.unmerged(),
        }
    }
    /// Bring the commits of a branch, a tag or a commit into the branch of `HEAD`.
    ///
    /// The branch moves forward if it can. Otherwise each file that only one side changed
    /// is taken from that side, and a commit with two parents is made. Files that both
    /// sides changed stay as they are here, and the merge stays open until each of them
    /// is settled with `add`. A working file with changes that the merge would touch
    /// refuses it before anything is done.
    pub fn merge(
        &mut self,
        name: &str,
        options: MergeOptions,
        message: Option<&str>,
    ) -> Result<Merged> {
        self.worktree()?;
        self.mutation()?;
        self.leads()?;
        self.not_merging()?;
        let theirs = self.resolve(name)?;
        let forward = |repo: &mut Self| -> Result<Merged> {
            let action = format!("merge {name}: Fast-forward");
            let was = repo.state.tip;
            let files = repo.move_head(repo.state.head.clone(), Some(theirs), false, action)?;
            if let Some(id) = was {
                repo.original_head(id);
            }
            Ok(repo.merged(MergeEnd::Forward, theirs, files))
        };
        let Some(ours) = self.state.tip else {
            if options.no_ff {
                return Err(Error::invalid(
                    "the branch has no commit yet, so there is nothing to make a merge commit with",
                ));
            }
            return forward(self);
        };
        let bases = self.bases(ours, theirs)?;
        if bases.contains(&theirs) {
            return Ok(self.merged(MergeEnd::UpToDate, theirs, Vec::new()));
        }
        if bases.contains(&ours) && !options.no_ff {
            return forward(self);
        }
        if options.ff_only {
            return Err(Error::conflict(format!(
                "the branch cannot move forward to {name}: both have commits that the other lacks"
            ))
            .named("not-fast-forward")
            .next("merge them", format!("dvn merge {}", crate::word(name))));
        }
        if bases.is_empty() {
            return Err(Error::conflict(format!(
                "{name} and this branch have no commit in common"
            ))
            .named("unrelated-histories"));
        }
        let head = self.tree(Some(ours))?;
        if self.index()? != head {
            return Err(Error::conflict(
                "files are staged, and a merge starts from the last commit",
            )
            .named("pending-changes")
            .next("commit them first", "dvn commit -m \"...\"")
            .next("or take them out of the index", "dvn restore --staged ."));
        }
        let trees = self.base_trees(&bases, 0)?;
        let (result, conflicts) = three_way(&trees, &head, &self.tree(Some(theirs))?);
        let message = match message {
            Some(message) => message.to_string(),
            None => self.merge_message(name)?,
        };
        let selected = merge_paths(&head, &result, &conflicts);
        let open = !conflicts.is_empty();
        let merging = Merging {
            theirs,
            message,
            conflicts,
        };
        let tree = match open {
            true => None,
            false => Some(save_tree(&self.db.join("manifests"), &result)?),
        };
        let files = match selected.is_empty() {
            false => {
                let target = self.committed(hex(&theirs), result);
                self.install(&target, &selected, false, Goal::Merge(&merging, tree))?
            }
            // No working file is touched.
            true => {
                let mut state = self.state.clone();
                let action = match tree {
                    Some(tree) => {
                        let (commit, action) = self.merge_commit(tree, &merging.message, theirs)?;
                        state.set_tip(Some(commit));
                        Some(action)
                    }
                    None => {
                        state.merge = Some(merging);
                        None
                    }
                };
                let key = self.stage_state(&mut state)?;
                self.switch_logged(key, state, action)?;
                Vec::new()
            }
        };
        self.original_head(ours);
        let end = match open {
            true => MergeEnd::Conflicts,
            false => MergeEnd::Merged,
        };
        Ok(self.merged(end, theirs, files))
    }
    /// End a merge whose files are all settled, with the commit that has two parents.
    pub fn merge_continue(&mut self) -> Result<Committed> {
        self.worktree()?;
        self.mutation()?;
        if self.state.sequence.is_some() {
            self.not_merging()?
        }
        let merge = self.state.merge.as_ref().ok_or_else(none)?;
        let message = merge.message.clone();
        self.commit_staged(&message)
    }
    /// Undo a merge that is open: the files that it changed or left unmerged are again
    /// what the last commit has, in the index and in the working folder, whatever was
    /// done to them since. Other files stay as they are, staged or not.
    pub fn merge_abort(&mut self) -> Result<Merged> {
        self.worktree()?;
        self.mutation()?;
        if self.state.sequence.is_some() {
            self.not_merging()?
        }
        let merge = self.state.merge.clone().ok_or_else(none)?;
        let files = self.undo_open(None, None)?;
        Ok(self.merged(MergeEnd::Aborted, merge.theirs, files))
    }
    /// Undo an open merge or one commit of a sequence. With `from`, undo the whole
    /// cherry-pick, including the commits that went through before this one.
    pub(crate) fn undo_open(
        &mut self,
        from: Option<Id>,
        action: Option<String>,
    ) -> Result<Vec<(String, FileState)>> {
        let ours = self.state.tip.ok_or_else(none)?;
        let head = self.tree(Some(ours))?;
        let mut selected = BTreeSet::new();
        // Find the conflicts again, including those that have since been settled.
        if let Some(merge) = &self.state.merge {
            let trees = self.open_bases(ours, merge.theirs)?;
            let (result, conflicts) = three_way(&trees, &head, &self.tree(Some(merge.theirs))?);
            selected.extend(changed_paths(&head, &result).cloned());
            selected.extend(conflicts.into_keys());
        }
        let tip = from.unwrap_or(ours);
        let back = if tip == ours {
            head
        } else {
            let back = self.tree(Some(tip))?;
            selected.extend(changed_paths(&head, &back).cloned());
            back
        };
        // A file that the merge brought and that was taken out since has nothing to undo.
        selected.retain(|p| back.contains_key(p) || self.state.tracked.contains_key(p));
        let selected: Vec<String> = selected.into_iter().collect();
        let more = |state: &mut crate::model::State| {
            if let Some(from) = from {
                state.set_tip(Some(from));
                state.sequence = None
            }
        };
        match selected.is_empty() {
            false => {
                let target = self.committed(hex(&tip), back);
                self.install_as(
                    &target,
                    &selected,
                    true,
                    Goal::With(&Goal::Abort, &more),
                    action,
                )
            }
            true => {
                let mut state = self.state.clone();
                state.merge = None;
                more(&mut state);
                let key = self.stage_state(&mut state)?;
                self.switch_logged(key, state, action)?;
                Ok(Vec::new())
            }
        }
    }
    /// Make unmerged working files what one side has: `:ours` or `:theirs`. They stay
    /// unmerged until `add` settles them.
    pub fn restore_side(&mut self, side: &str, specs: &[String]) -> Result<Restored> {
        self.worktree()?;
        self.mutation()?;
        let target = self.version(side)?;
        let named = self.unmerged_paths(side, specs)?;
        // A side without the file removed it. That is settled with `rm`, and not by this.
        let gone = |p: &String| {
            let word = crate::word(p);
            Error::invalid(format!(
                "{} has no file {p}: that side removed it",
                target.from
            ))
            .named("unknown-path")
            .about(p.clone())
            .next("remove it here as well", format!("dvn rm -- {word}"))
            .next("or keep it as it is here", format!("dvn add -- {word}"))
        };
        if let Some(p) = named
            .iter()
            .find(|p| specs.contains(p) && !target.tree.contains_key(*p))
        {
            return Err(gone(p));
        }
        let chosen: Vec<String> = named
            .into_iter()
            .filter(|p| target.tree.contains_key(p))
            .collect();
        let Some(_) = chosen.first() else {
            let open = self.unmerged();
            return Err(match open.first() {
                Some((p, _)) => gone(p),
                None => none(),
            });
        };
        let files = self.install(&target, &chosen, true, Goal::Worktree(side))?;
        Ok(Restored {
            from: target.from,
            commit: None,
            undone: None,
            files,
        })
    }
}
