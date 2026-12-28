use crate::{
    Error, FileState, Lock, Profile, Recovery, Repo, Restored, Result, bad,
    format::*,
    lock::Version,
    model::*,
    pack::Store,
    pages::{Cursor, Loaded, ahead},
    paths, scan,
    sink::Steady,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Write,
    path::{Component, Path, PathBuf},
};
/// Beside the files of a checkout whose repository is outside the working folder: which
/// folder that is, since nothing else ties them together.
pub(crate) const FOLDER: &str = "folder";
fn text(path: &Path) -> Result<&str> {
    path.to_str().ok_or_else(|| {
        Error::invalid("the name of the working folder is not UTF-8").named("unsupported-path")
    })
}
pub(crate) struct Change {
    pub path: String,
    old: Option<Id>,
    pub new: Option<Id>,
    local_stage: bool,
}
/// What a checkout is for.
#[derive(Clone, Copy)]
pub(crate) enum Goal<'a> {
    /// The files of this revision.
    Revision(&'a str),
    /// Those that the lock names.
    Lock,
    /// Take the named files out of the index and the working folder.
    Remove,
    /// A new commit with this tree, which undoes this commit.
    Revert(Id, Id),
    /// `HEAD` on this branch and commit, with the files of the commit.
    Switch(&'a Option<String>, Option<Id>),
    /// The working files alone, from this revision. The index stays as it is.
    Worktree(&'a str),
    /// The files that a merge changes. With a tree, a commit of it with two parents ends
    /// the merge. Without one the merge stays open, and what it changed is staged.
    Merge(&'a crate::model::Merging, Option<Id>),
    /// The files and the index as the commit we go back to has them, and no open merge.
    Abort,
    /// The files that a commit of a cherry-pick or a rebase changes. With a tree, a
    /// commit of it with one parent takes the place of the commit that is applied.
    /// Without one that commit stays open like a merge.
    /// The last is what a rebase was told to do with the commit: `PICK` or to make it
    /// one with the commit before it.
    Pick(&'a crate::model::Merging, Option<Id>, u8),
    /// For a stash, the state that an add of the working files would have published.
    /// Each file must still hold what was read then.
    Stash(&'a State),
    /// A goal, and something more that the state after it says.
    With(&'a Goal<'a>, &'a dyn Fn(&mut crate::model::State)),
}
pub(crate) struct Plan {
    old: Id,
    new: Id,
    dir: String,
    pub changes: Vec<Change>,
}
impl Plan {
    fn stage(&self, repo: &Repo, n: usize) -> PathBuf {
        let c = &self.changes[n];
        if c.local_stage {
            repo.root
                .join(&c.path)
                .parent()
                .unwrap()
                .join(format!(".dvn-{}-{n}", self.dir))
        } else {
            repo.db.join("transactions").join(&self.dir)
        }
    }
    fn bytes(&self) -> Result<Vec<u8>> {
        let mut v = self.old.to_vec();
        v.extend(self.new);
        string(&mut v, &self.dir)?;
        v.extend((self.changes.len() as u64).to_le_bytes());
        let extended = self.changes.iter().any(|c| c.local_stage);
        for c in &self.changes {
            string(&mut v, &c.path)?;
            opt(&mut v, c.old);
            opt(&mut v, c.new);
            if extended {
                v.push(u8::from(c.local_stage))
            }
        }
        frame(if extended { b'W' } else { b'J' }, &v)
    }
    pub fn load(db: &Path) -> Result<Self> {
        let raw = read_small(&db.join("transactions/active"))?;
        let extended = raw.get(5) == Some(&b'W');
        let mut r = Reader(unframe(&raw, if extended { b'W' } else { b'J' }, None)?);
        let old = r.id()?;
        let new = r.id()?;
        if new == old {
            return Err(bad("journal reuses the published state"));
        }
        let dir = r.string()?;
        if !dir.starts_with("txn-") || !dir[4..].bytes().all(|b| b.is_ascii_digit() || b == b'-') {
            return Err(bad("invalid transaction directory"));
        }
        let mut changes = Vec::new();
        for _ in 0..r.u64()? {
            let path = r.string()?;
            if changes
                .last()
                .is_some_and(|prev: &Change| prev.path >= path)
            {
                return Err(bad("unsorted journal paths"));
            }
            paths::key(&path)?;
            changes.push(Change {
                path,
                old: r.opt()?,
                new: r.opt()?,
                local_stage: extended
                    && match r.take(1)?[0] {
                        0 => false,
                        1 => true,
                        _ => return Err(bad("invalid staging location flag")),
                    },
            })
        }
        r.end()?;
        paths::names(changes.iter().map(|c| &c.path))?;
        Ok(Self {
            old,
            new,
            dir,
            changes,
        })
    }
}
fn move_synced(from: &Path, to: &Path) -> Result<()> {
    rename_entry(from, to, false)?;
    sync_dir(from.parent().unwrap())?;
    sync_dir(to.parent().unwrap())
}
// Publish the verified sibling without ever replacing a concurrently created name.
#[cfg(windows)]
fn install_export(tmp: &Path, destination: &Path) -> std::io::Result<()> {
    rename_entry(tmp, destination, false)
}
#[cfg(not(windows))]
fn install_export(tmp: &Path, destination: &Path) -> std::io::Result<()> {
    fs::hard_link(tmp, destination)?;
    fs::remove_file(tmp)
}
fn prepare_parents(root: &Path, path: &str) -> Result<()> {
    paths::outside_git(path)?;
    paths::inspect(root, path)?;
    let mut parent = root.to_path_buf();
    for c in Path::new(path).parent().unwrap().components() {
        let next = parent.join(c);
        if !next.try_exists()? {
            fs::create_dir(&next)?;
            sync_dir(&parent)?
        }
        parent = next;
    }
    paths::inspect(root, path)?;
    Ok(())
}
fn file_size(dir: &Path, profile: Profile, key: Id, loaded: Option<&Loaded>) -> Result<u64> {
    Ok(Cursor::open_loaded(dir, profile, key, loaded)?.size)
}
fn exists(dest: &Path) -> Error {
    // With the separators of this system throughout.
    let dest = dest.components().collect::<std::path::PathBuf>();
    let dest = dest.display().to_string();
    Error::conflict(format!(
        "{dest} exists already, and dvn does not replace it"
    ))
    .named("destination-exists")
    .about(dest)
}
impl Repo {
    pub(crate) fn file_size(&self, key: Id) -> Result<u64> {
        file_size(&self.db.join("manifests"), self.profile, key, None)
    }
    /// Write files of a commit into a folder, each at its path there: those that are
    /// selected, or all of them. Nothing is replaced. If one of the places is taken, or a
    /// content is not here, nothing is written. Returns the number of files and their bytes.
    pub fn export_into(&self, rev: &str, selected: &[String], dest: &Path) -> Result<(u64, u64)> {
        if dest.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(
                Error::invalid("the destination cannot contain ..").named("unsupported-path")
            );
        }
        let full = std::path::absolute(dest)?;
        let there = full.ancestors().find(|dir| dir.exists());
        let there = there.map(|dir| dir.canonicalize()).transpose()?;
        if let Some(there) = &there
            && there.starts_with(self.db.canonicalize()?)
        {
            return Err(
                Error::invalid("the destination cannot be inside .dvn").named("unsupported-path")
            );
        }
        let version = self.version(rev)?;
        let chosen: Vec<&String> = match selected {
            [] => version.tree.keys().collect(),
            _ => selected.iter().collect(),
        };
        let mut bytes = 0;
        for path in &chosen {
            let id = version.tree.get(*path);
            let id = *id.ok_or_else(|| self.no_file(rev, path))?;
            if version.lacks(Some(id)) {
                return Err(self.lacking(Some(id), path, rev));
            }
            bytes += version.bytes(self, path, id)?;
            let to = dest.join(path);
            match fs::symlink_metadata(&to) {
                Ok(_) => return Err(exists(&to)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        if let Some(there) = &there {
            crate::space::check(there, bytes)?
        }
        for path in &chosen {
            let to = dest.join(path);
            if let Some(folder) = to.parent() {
                fs::create_dir_all(folder)?
            }
            self.export(rev, path, &to)?;
        }
        Ok((chosen.len() as u64, bytes))
    }
    /// Write one file of a commit to a new place. Returns its size.
    pub fn export(&self, rev: &str, p: &str, dest: &Path) -> Result<u64> {
        if dest.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(
                Error::invalid("the destination cannot contain ..").named("unsupported-path")
            );
        }
        #[cfg(windows)]
        if dest.components().any(|c|matches!(c, Component::Prefix(prefix) if !matches!(prefix.kind(),std::path::Prefix::Disk(_) | std::path::Prefix::UNC(_, _)))) {
            return Err(Error::invalid("the destination is a device").named("unsupported-path"));
        }
        let key = self.file_in(rev, p)?;
        let full = std::path::absolute(dest)?;
        let portable = |path: &Path| -> Result<()> {
            for c in path.components() {
                match c {
                    Component::Normal(name) => {
                        paths::component(name.to_str().ok_or_else(|| {
                            Error::invalid("the destination is not UTF-8").named("unsupported-path")
                        })?)?
                    }
                    Component::ParentDir => {
                        return Err(Error::invalid("the destination cannot contain ..")
                            .named("unsupported-path"));
                    }
                    _ => {}
                }
            }
            Ok(())
        };
        portable(&full)?;
        let (Some(parent), Some(name)) = (full.parent(), full.file_name()) else {
            return Err(
                Error::invalid("the destination needs a file name").named("unsupported-path")
            );
        };
        // Links to the folder are followed, since a person gave this name: /tmp is one on macOS.
        // From here on only the real folder counts.
        let parent = parent.canonicalize()?;
        portable(&parent)?;
        let full = parent.join(name);
        if parent.starts_with(self.db.canonicalize()?) {
            return Err(
                Error::invalid("the destination cannot be inside .dvn").named("unsupported-path")
            );
        }
        // A link counts as a file that is there, also if it leads nowhere.
        match fs::symlink_metadata(&full) {
            Ok(_) => return Err(exists(dest)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let size = self.file_size(key)?;
        crate::space::check(&parent, size)?;
        let tmp = parent.join(format!(".dvn-export-{}", unique()));
        let mut f = Steady::new(File::create_new(&tmp)?, &tmp);
        let result = (|| {
            self.restore(&self.store()?, key, self.shares().both(), None, &mut f)?;
            f.finish()?.sync_all()?;
            install_export(&tmp, &full).map_err(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    exists(dest)
                } else {
                    Error::unsupported(format!("publishing verified export: {e}"))
                }
            })?;
            sync_dir(&parent)
        })();
        if tmp.try_exists()? {
            fs::remove_file(tmp)?;
        }
        result.map(|()| size)
    }
    pub fn checkout(&mut self, rev: &str, selected: &[String], force: bool) -> Result<Restored> {
        self.worktree()?;
        self.mutation()?;
        let target = self.version(rev)?;
        for p in selected {
            let known = target.tree.contains_key(p) || self.state.tracked.contains_key(p);
            if !known && !self.base_tree()?.contains_key(p) {
                return Err(self.no_file(rev, p));
            }
        }
        let files = self.install(&target, selected, force, Goal::Revision(rev))?;
        Ok(Restored {
            from: target.from,
            commit: None,
            undone: None,
            files,
        })
    }
    /// Make files what a revision has, whatever they hold now. A name stands for a file,
    /// or for every file in a folder, and an empty name for every file. A file that the
    /// revision does not have is removed and no longer tracked.
    pub fn restore_from(&mut self, rev: &str, specs: &[String], force: bool) -> Result<Restored> {
        self.worktree()?;
        self.mutation()?;
        if specs.iter().any(|spec| spec.is_empty()) {
            return self.checkout(rev, &[], force);
        }
        let selected = self.selected(rev, specs)?;
        self.checkout(rev, &selected, force)
    }
    /// Make working files what a revision has, or without one what the index has, whatever
    /// they hold now. The index stays as it is: the files then differ from it, or are as
    /// it has them.
    pub fn restore_worktree(&mut self, rev: Option<&str>, specs: &[String]) -> Result<Restored> {
        self.worktree()?;
        self.mutation()?;
        let from_index = rev.is_none();
        let rev = rev.unwrap_or(crate::index::INDEX);
        let target = self.version(rev)?;
        let selected = match specs.iter().any(|spec| spec.is_empty()) {
            true => {
                let all = target.tree.keys().chain(self.state.tracked.keys());
                all.cloned().collect::<BTreeSet<_>>().into_iter().collect()
            }
            false => self.selected(rev, specs)?,
        };
        // A file that is tracked while nothing of it is stored has no content to go back to.
        let index = self.index()?;
        let mut chosen = Vec::new();
        let open = self.state.merge.as_ref().map(|merge| &merge.conflicts);
        for p in selected {
            // The index has no one content for an unmerged file.
            if from_index && open.is_some_and(|open| open.contains_key(&p)) {
                if !specs.contains(&p) {
                    continue;
                }
                let word = crate::word(&p);
                return Err(Error::conflict(format!("{p} is unmerged"))
                    .named("unmerged")
                    .about(p.clone())
                    .next(
                        "take it as it is here",
                        format!("dvn restore --ours -- {word}"),
                    )
                    .next(
                        "take it as the other side has it",
                        format!("dvn restore --theirs -- {word}"),
                    ));
            }
            match target.tree.contains_key(&p) || index.contains_key(&p) {
                true => chosen.push(p),
                false if specs.contains(&p) => return Err(self.no_file(rev, &p)),
                false => {}
            }
        }
        // All the files of a folder may have been left out. An empty list to
        // install would restore every file in the repository.
        let files = match chosen.is_empty() {
            true => Vec::new(),
            false => self.install(&target, &chosen, true, Goal::Worktree(rev))?,
        };
        Ok(Restored {
            from: target.from,
            commit: None,
            undone: None,
            files,
        })
    }
    /// The files that names stand for: a file, or every file in a folder.
    fn selected(&self, rev: &str, specs: &[String]) -> Result<Vec<String>> {
        let target = self.version(rev)?;
        let base = self.base_tree()?;
        let known = target.tree.keys().chain(base.keys());
        let known: BTreeSet<&String> = known.chain(self.state.tracked.keys()).collect();
        let mut selected = BTreeSet::new();
        for spec in specs {
            let matcher = crate::paths::Pathspec::new(spec)?;
            let mut matches = known.iter().filter(|p| matcher.matches(p)).peekable();
            if matches.peek().is_none() {
                if matcher.pattern() {
                    return Err(self.no_file(rev, spec));
                }
                selected.insert(spec.clone());
            }
            selected.extend(matches.map(|p| p.to_string()));
        }
        Ok(selected.into_iter().collect())
    }
    /// Restore the files that the lock names, and track exactly these. With a selection,
    /// the others stay as they are.
    ///
    /// Content that some commit holds is replaced, and all other content only with `force`.
    /// A file that is not tracked is taken over if it has the right content already.
    pub fn checkout_lock(&mut self, selected: &[String], force: bool) -> Result<Restored> {
        self.worktree()?;
        self.mutation()?;
        let target = self.lock_version()?;
        let files = self.install(&target, selected, force, Goal::Lock)?;
        Ok(Restored {
            from: target.from,
            commit: None,
            undone: None,
            files,
        })
    }
    /// Move `HEAD` to this branch and commit, and put the files of the commit in place.
    pub(crate) fn move_head(
        &mut self,
        head: Option<String>,
        tip: Option<Id>,
        force: bool,
    ) -> Result<Vec<(String, FileState)>> {
        self.switch_head(head, tip, force, None)
    }
    pub(crate) fn switch_head(
        &mut self,
        head: Option<String>,
        tip: Option<Id>,
        force: bool,
        follows: Option<(String, String)>,
    ) -> Result<Vec<(String, FileState)>> {
        let from = tip.map_or_else(|| "no commit".to_string(), |tip| hex(&tip));
        let target = self.committed(from, self.tree(tip)?);
        let set = |state: &mut State| {
            if let (Some(name), Some(up)) = (&head, &follows) {
                state.settings.upstreams.insert(name.clone(), up.clone());
            }
        };
        self.install(
            &target,
            &[],
            force,
            Goal::With(&Goal::Switch(&head, tip), &set),
        )
    }
    /// Undo what a commit changed, in a new commit after `HEAD`. A file that the commit
    /// changed must still be as the commit left it.
    pub fn revert(&mut self, rev: &str) -> Result<Restored> {
        self.worktree()?;
        self.mutation()?;
        self.not_merging()?;
        let id = self.resolve(rev)?;
        let c = self.commit_obj(id)?;
        self.doing(|| format!("revert: Revert {}", hex(&id)));
        if !c.merged.is_empty() {
            return Err(Error::invalid(format!(
                "{rev} is a merge, and a revert undoes a commit with one parent"
            ))
            .named("unsupported")
            .next("go back to a commit before it", "dvn reset --hard REV"));
        }
        if c.parent.is_none() && self.locked()?.is_some() {
            return Err(
                Error::invalid("the first commit has nothing before it to go back to")
                    .named("unknown-revision")
                    .next("list the commits", "dvn log"),
            );
        }
        let from = c
            .parent
            .map_or_else(|| crate::index::EMPTY.to_string(), |id| hex(&id));
        let current = self.history_tip()?;
        let head = self.tree(current)?;
        let latest = Some(id) == current;
        if let Some(lock) = self.locked()? {
            if !latest {
                return Err(Error::invalid(
                    "with dvn.lock, only the latest commit can be reverted",
                )
                .next("undo the latest commit", "dvn revert HEAD"));
            }
            if tree_id(&lock.tree()?)? != c.tree {
                // It may be the work of another branch.
                return Err(Error::conflict(
                    "the last commit is not the one that dvn.lock names, so undoing it would change other data",
                )
                .next("list the commits", "dvn log"));
            }
        }
        let manifests = self.db.join("manifests");
        let (tree, conflicts) = self.replay(&c, &head, true)?;
        if let Some((p, _)) = conflicts.first_key_value() {
            return Err(Error::conflict(format!(
                    "{p} was changed again after the commit {}, so what that commit did to it cannot be undone alone",
                    &hex(&id)[..12]
                ))
                .named("conflict")
                .about(p.clone())
                .next("see the commits that changed it", format!("dvn log -- {}", crate::word(p))));
        }
        if tree == head {
            return Err(Error::invalid(format!(
                "nothing is left to undo: every file that the commit {} changed is as it was before it",
                &hex(&id)[..12]
            ))
            .named("nothing-to-undo")
            .next("list the commits", "dvn log"));
        }
        let tree_id = save_tree(&manifests, &tree)?;
        let target = self.committed(from.clone(), tree);
        // The new commit would name a content that nothing holds.
        if let Some((p, id)) = target.tree.iter().find(|(_, id)| target.lacks(Some(**id))) {
            return Err(self.lacking(Some(*id), p, &target.from));
        }
        let files = self.install(&target, &[], false, Goal::Revert(tree_id, id))?;
        if self.locked()?.is_some() {
            let seen = self.known()?.seen;
            self.follow(&target.tree, self.state.tip, seen, target.tree.clone())?;
        }
        Ok(Restored {
            from,
            commit: self.state.tip.map(|tip| hex(&tip)),
            undone: (!latest).then(|| hex(&id)),
            files,
        })
    }
    /// The error for a file whose content would be lost.
    fn pending(&self, p: &str, missing: bool, goal: Goal<'_>) -> Error {
        let rev = match goal {
            Goal::Revision(rev) | Goal::Worktree(rev) => Some(rev),
            Goal::Lock => Some("--lock"),
            Goal::Revert(..) | Goal::Switch(..) | Goal::Merge(..) | Goal::Abort => None,
            Goal::Pick(..) | Goal::Stash(..) | Goal::Remove | Goal::With(..) => None,
        };
        let word = crate::word(p);
        let force = |rev| format!("dvn checkout --force {rev} -- {word}");
        let e = |what: String| Error::conflict(what).named("pending-changes").about(p);
        if missing {
            let e = e(format!("{p} is tracked, and it is missing"));
            let e = match rev {
                Some(rev) => e.next("put it back", force(rev)),
                None if self.lock().is_some() => {
                    e.next("put it back", format!("dvn checkout --lock -- {word}"))
                }
                None => e.next("put it back", force("HEAD")),
            };
            return e.next("leave it out", format!("dvn rm --cached -- {word}"));
        }
        let e = e(format!("{p} has changes that are not committed")).next(
            "keep them",
            match goal {
                // The other files are those of another lock.
                Goal::Lock => format!("dvn commit -m \"...\" -- {word}"),
                _ if self.lock().is_some() => "dvn commit -m \"...\"".into(),
                // Without a lock, a commit takes what is staged, and -a every file.
                _ => "dvn commit -a -m \"...\"".into(),
            },
        );
        match (rev, goal) {
            (Some(rev), _) => e.next("destroy them", force(rev)),
            (None, Goal::Switch(..) | Goal::Merge(..) | Goal::Pick(..)) => {
                e.next("destroy them", format!("dvn restore -- {word}"))
            }
            (None, _) => e,
        }
    }
    pub(crate) fn install(
        &mut self,
        target: &Version,
        selected: &[String],
        force: bool,
        goal: Goal<'_>,
    ) -> Result<Vec<(String, FileState)>> {
        self.worktree()?;
        let (goal, more) = match goal {
            Goal::With(goal, more) => (*goal, Some(more)),
            goal => (goal, None),
        };
        let locked = self.locked()?.is_some();
        let to_lock = matches!(goal, Goal::Lock);
        let known = self.known()?;
        let head = &known.head;
        let base = match locked {
            true => self.base_tree()?,
            false => head.clone(),
        };
        let before = match goal {
            Goal::Stash(staged) => staged,
            _ => &self.state,
        };
        let mut state = before.clone();
        let mut changes = Vec::new();
        let db_device = crate::space::device(&self.db)?;
        let mut space: BTreeMap<u64, (PathBuf, u64)> = BTreeMap::new();
        // A switch leaves alone what both commits have alike, with its changes.
        let switching = matches!(goal, Goal::Switch(..));
        let names: BTreeSet<&String> = if switching && !force {
            let both = base.keys().chain(target.tree.keys());
            both.filter(|p| base.get(*p) != target.tree.get(*p))
                .collect()
        } else if selected.is_empty() {
            base.keys()
                .chain(target.tree.keys())
                .chain(state.tracked.keys())
                .collect()
        } else {
            selected.iter().collect()
        };
        let names: Vec<String> = names.into_iter().cloned().collect();
        paths::names(names.iter())?;
        // A file that still has its old size and time may hold the only copy
        // of an edit. Check its bytes before saying that it matches the lock.
        let files: Vec<_> = names
            .iter()
            .map(|p| (p.as_str(), base.get(p).copied()))
            .collect();
        let found = self.working_ids(&files);
        // Without a lock the files have the content of the last commit, or it is an error.
        let held = match locked && !matches!(goal, Goal::Remove) {
            true => {
                let at_stake = names.iter().zip(&found).filter_map(|(p, found)| {
                    let (id, _) = found.as_ref().ok()?.as_ref()?;
                    (target.tree.get(p) != Some(id)).then_some(*id)
                });
                self.held(at_stake.collect())?
            }
            false => BTreeSet::new(),
        };
        let mut seen = known.seen.clone();
        if to_lock {
            let mut follows = seen.followed.take().unwrap_or_else(|| head.clone());
            for p in &names {
                match target.tree.get(p) {
                    Some(id) => follows.insert(p.clone(), *id),
                    None => follows.remove(p),
                };
            }
            if selected.is_empty() {
                follows = target.tree.clone()
            }
            seen.followed = Some(follows)
        }
        for (p, actual) in names.iter().cloned().zip(found) {
            let tracked = before.tracked.contains_key(&p);
            let base = base.get(&p).copied();
            let new = target.tree.get(&p).copied();
            if !tracked && base.is_none() && new.is_none() {
                let e = Error::invalid(match to_lock {
                    true => format!("{} has no file {p}", Lock::NAME),
                    false => format!("neither this version nor the last has a file {p}"),
                });
                return Err(e
                    .named("unknown-path")
                    .next("list the files", "dvn status --json")
                    .about(p));
            }
            let actual = actual?;
            let hint = actual.as_ref().and_then(|(_, stamp)| stamp.hint());
            let actual = actual.map(|(id, _)| id);
            // What is put aside is what the index got. A file that changed since then
            // would be lost.
            if matches!(goal, Goal::Stash(..)) && tracked && actual != before.indexed(head, &p) {
                return Err(scan::changed(&p));
            }
            // Matching bytes on disk suffice for the working file alone. They
            // do not supply the stored version that the index or a branch needs.
            let only_worktree = matches!(goal, Goal::Worktree(_));
            if target.lacks(new) && (actual != new || !locked && !only_worktree) {
                return Err(self.lacking(new, &p, &target.from));
            }
            let taken = to_lock && actual == new;
            if !tracked && new.is_some() && actual.is_some() && !taken {
                return Err(Error::conflict(format!(
                    "{p} is not tracked, and it would be replaced"
                ))
                .named("destination-exists")
                .next("track it", format!("dvn add -- {}", crate::word(&p)))
                .about(p));
            }
            let lost = tracked
                && actual != new
                && actual.is_some_and(|actual| locked && !held.contains(&actual));
            // A file that only the lock names came with it, and nobody took it out here.
            let taken_out =
                !tracked && base.is_some() && (!locked || head.get(&p) == base.as_ref());
            // What is staged and in no commit would be gone with the index entry.
            let staged = !locked && !only_worktree && before.staged.contains_key(&p);
            let pending = match goal {
                Goal::Lock => lost,
                _ => {
                    let added = tracked && base.is_none();
                    lost || taken_out || added || staged || tracked && actual != base
                }
            };
            if !force {
                if matches!(goal, Goal::Remove) {
                    self.check_removal(&p, head.get(&p).copied(), actual, false)?;
                } else if pending {
                    return Err(self.pending(&p, tracked && actual.is_none(), goal));
                }
            }
            if only_worktree {
                // The index is not touched. The file differs from it now, or may.
                if tracked && actual != new {
                    state.tracked.insert(p.clone(), None);
                }
            } else if new.is_some() {
                // With a lock, a hint that stays true is kept. Without one, the next commit
                // finds all of them again.
                let hint = before.tracked.get(&p).copied().flatten();
                let keep = locked && head.get(&p) == new.as_ref();
                state.tracked.insert(p.clone(), hint.filter(|_| keep));
            } else {
                state.tracked.remove(&p);
            }
            if !locked && !only_worktree {
                // The index has the file as the target does. Where `HEAD` stays, that is
                // staged, and where it moves to the target, nothing is.
                let moves = matches!(
                    goal,
                    Goal::Switch(..)
                        | Goal::Revert(..)
                        | Goal::Merge(_, Some(_))
                        | Goal::Pick(_, Some(_), _)
                        | Goal::Abort
                        | Goal::Stash(..)
                );
                match new.filter(|new| !moves && head.get(&p) != Some(new)) {
                    Some(new) => state.staged.insert(p.clone(), new),
                    None => state.staged.remove(&p),
                };
                // A file that is taken whole from a commit is settled by that.
                if let Some(merge) = &mut state.merge {
                    merge.conflicts.remove(&p);
                }
            }
            seen.note(&p, hint, new.filter(|_| actual == new));
            if actual != new && (tracked || new.is_some()) {
                paths::outside_git(&p)?;
                let work = self.root.join(&p);
                let mut parent = work.parent().unwrap();
                while !parent.try_exists()? {
                    parent = parent
                        .parent()
                        .ok_or_else(|| Error::conflict("missing repository root"))?
                }
                let device = crate::space::device(parent)?;
                let local_stage = device != db_device;
                if let Some(id) = new {
                    let volume = space
                        .entry(device)
                        .or_insert_with(|| (parent.to_owned(), 0));
                    volume.1 = volume
                        .1
                        .checked_add(self.file_size(id)?)
                        .ok_or_else(|| bad("restore byte count overflow"))?;
                }
                changes.push(Change {
                    path: p,
                    old: actual,
                    new,
                    local_stage,
                });
            }
        }
        paths::names(state.tracked.keys())?;
        for (dir, needed) in space.values() {
            crate::space::check(dir, *needed)?;
        }
        if locked {
            self.lock_stands()?
        }
        if to_lock && changes.is_empty() && state.tracked == self.state.tracked {
            seen.save(&self.db);
            return Ok(Vec::new());
        }
        if let Goal::Revert(tree, undone) = goal {
            if locked {
                self.store_merges()?;
                self.on_git_branch(&mut state);
            }
            let commit = self.new_commit(tree, &format!("Revert {}", hex(&undone)))?;
            state.set_tip(Some(commit))
        }
        if let Goal::Switch(head, tip) = goal {
            state.set_head(head.clone(), tip);
            // Only `reset --hard` comes here while a merge is open, and ends it.
            state.merge = None
        }
        match goal {
            Goal::Merge(merge, Some(tree)) => {
                let commit = self.commit_with(tree, &merge.message, &[merge.theirs])?;
                state.set_tip(Some(commit))
            }
            Goal::Merge(merge, None) | Goal::Pick(merge, None, _) => {
                state.merge = Some(merge.clone())
            }
            Goal::Pick(merge, Some(tree), how) => {
                let commit = self.picked(tree, &merge.message, merge.theirs, how)?;
                state.set_tip(Some(commit))
            }
            Goal::Abort => state.merge = None,
            _ => {}
        }
        if let Some(more) = more {
            more(&mut state)
        }
        let whole = matches!(
            goal,
            Goal::Switch(..) | Goal::Merge(..) | Goal::Abort | Goal::Pick(..) | Goal::Stash(..)
        );
        if whole && changes.is_empty() {
            let key = self.stage_state(&mut state)?;
            self.switch(key, state)?;
            return Ok(Vec::new());
        }
        let store = self.store()?;
        if !force {
            let replaced = changes
                .iter()
                .filter_map(|c| Some((c.path.as_str(), c.old?)));
            self.check_saved(&store, replaced)?;
        }
        let name = format!("txn-{}", unique());
        let dir = self.db.join("transactions").join(&name);
        let key = self.stage_state(&mut state)?;
        let plan = Plan {
            old: self.state_id,
            new: key,
            dir: name,
            changes,
        };
        fs::create_dir(&dir)?;
        if self.apart {
            let root = self.root.canonicalize()?;
            synced_new(&dir.join(FOLDER), text(&root)?.as_bytes())?
        }
        for (n, c) in plan
            .changes
            .iter()
            .enumerate()
            .filter(|(_, c)| c.local_stage)
        {
            prepare_parents(&self.root, &c.path)?;
            let stage = plan.stage(self, n);
            fs::create_dir(&stage)?;
            sync_dir(stage.parent().unwrap())?;
        }
        publish(&self.db.join("transactions/active"), &plan.bytes()?)?;
        stop("plan");
        let staged = self.stage(&store, &plan);
        if let Err(error) = staged {
            self.recover()?;
            return Err(error);
        }
        if locked {
            // Moving a file changes neither its size nor its time.
            for (n, c) in plan.changes.iter().enumerate() {
                let stamp = match c.new {
                    Some(_) => scan::stamp(&plan.stage(self, n), &format!("new-{n}"))?,
                    None => None,
                };
                seen.note(&c.path, stamp.and_then(|stamp| stamp.hint()), c.new)
            }
        }
        // From here on, stopping halfway would help nobody.
        let installed = crate::watch::within(None, || {
            for (n, c) in plan.changes.iter().enumerate() {
                prepare_parents(&self.root, &c.path)?;
                if self.working_id(&c.path, None)? != c.old {
                    return Err(scan::changed(&c.path));
                }
                let work = self.root.join(&c.path);
                let dir = plan.stage(self, n);
                if c.old.is_some() {
                    move_synced(&work, &dir.join(format!("old-{n}")))?;
                    stop(&format!("backup-{n}"))
                }
                if c.new.is_some() {
                    move_synced(&dir.join(format!("new-{n}")), &work)?;
                    stop(&format!("install-{n}"))
                }
            }
            self.switch(key, state)
        });
        // Reopen HEAD during recovery if its rename succeeded but directory sync failed.
        if let Err(e) = installed {
            return Err(e
                .told(|e| format!("{e}. The checkout is not finished"))
                .next("undo or finish it", "dvn recover"));
        }
        self.recover().map_err(|e| {
            e.told(|e| format!("the files are restored, but cleaning up failed: {e}"))
        })?;
        if locked {
            seen.save(&self.db)
        }
        let state = |c: &Change| match (c.old, c.new) {
            (_, None) => FileState::Removed,
            (None, _) => FileState::Added,
            _ => FileState::Modified,
        };
        let files = plan.changes.iter().map(|c| (c.path.clone(), state(c)));
        Ok(files.collect())
    }
    /// Write every new version beside the working files.
    fn stage(&self, store: &Store, plan: &Plan) -> Result<()> {
        let manifests = self.db.join("manifests");
        let shares = self.shares().beside(store.base_cost());
        let whole = self.shares();
        let new: Vec<_> = plan
            .changes
            .iter()
            .enumerate()
            .filter_map(|(n, c)| Some((n, c.new?)))
            .collect();
        for group in new.chunks(crate::pages::AHEAD) {
            let keys: Vec<_> = group.iter().map(|(_, key)| *key).collect();
            let loaded = ahead(&manifests, self.profile, &keys, self.limits.ahead());
            let mut small = Vec::new();
            let mut held = 0;
            for &(n, key) in group {
                let size = file_size(&manifests, self.profile, key, Some(&loaded))?;
                if size >= scan::SMALL {
                    self.stage_small(store, plan, &loaded, &std::mem::take(&mut small))?;
                    held = 0;
                    let path = plan.stage(self, n).join(format!("new-{n}"));
                    let mut f = Steady::new(File::create_new(&path)?, &path);
                    self.restore(store, key, whole.both(), Some(&loaded), &mut f)?;
                    f.finish()?.sync_all()?;
                    sync_dir(&plan.stage(self, n))?;
                    stop(&format!("staged-{n}"));
                    continue;
                }
                held += size as usize;
                if held > shares.room / 3 || small.len() == OPEN {
                    self.stage_small(store, plan, &loaded, &std::mem::take(&mut small))?;
                    held = size as usize;
                }
                small.push((n, key));
            }
            self.stage_small(store, plan, &loaded, &small)?;
        }
        Ok(())
    }
    /// The same for several files that fit in memory together. Decoding uses all workers.
    /// The files are created one by one and then synced together.
    fn stage_small(
        &self,
        store: &Store,
        plan: &Plan,
        loaded: &Loaded,
        files: &[(usize, Id)],
    ) -> Result<()> {
        let workers = self.shares().beside(store.base_cost()).workers;
        let contents = crate::parallel::map(workers, files, |&(_, key)| -> Result<Vec<u8>> {
            let mut bytes = Vec::new();
            self.restore(store, key, (1, 0), Some(loaded), &mut bytes)?;
            Ok(bytes)
        });
        let mut written = Vec::new();
        for (&(n, _), bytes) in files.iter().zip(contents) {
            let mut file = File::create_new(plan.stage(self, n).join(format!("new-{n}")))?;
            file.write_all(&bytes?)?;
            written.push(file);
        }
        crate::parallel::map(WRITERS, &written, |file| file.sync_all())
            .into_iter()
            .collect::<std::io::Result<()>>()?;
        drop(written);
        let stages: BTreeSet<_> = files.iter().map(|&(n, _)| plan.stage(self, n)).collect();
        stages.iter().try_for_each(|stage| sync_dir(stage))?;
        files.iter().for_each(|(n, _)| stop(&format!("staged-{n}")));
        Ok(())
    }
    pub(crate) fn recover(&self) -> Result<Recovery> {
        crate::watch::within(None, || self.recover_now())
    }
    fn recover_now(&self) -> Result<Recovery> {
        let active = self.db.join("transactions/active");
        if !active.try_exists()? {
            return Ok(Recovery::Nothing);
        }
        let plan = Plan::load(&self.db)?;
        let published = self.state_id == plan.new;
        if !published && self.state_id != plan.old {
            return Err(bad("journal does not match HEAD"));
        }
        let dir = self.db.join("transactions").join(&plan.dir);
        let metadata = fs::symlink_metadata(&dir)?;
        if !metadata.is_dir() || paths::link(&metadata) {
            return Err(bad("invalid recovery directory"));
        }
        let folder = dir.join(FOLDER);
        if self.apart && folder.try_exists()? {
            let was = read_small(&folder)?;
            let was = Path::new(std::str::from_utf8(&was).map_err(|_| bad("invalid folder"))?);
            // A folder that is gone was moved here.
            if was.is_dir() && was != self.root.canonicalize()? {
                let was = was.display().to_string();
                return Err(Error::conflict(format!(
                    "a checkout was interrupted in {was}. Open the repository with that folder first"
                ))
                .named("recovery-blocked")
                .about(was));
            }
        }
        let conflict = |p: &str, stage: &Path| {
            Error::conflict(format!(
                "an interrupted checkout cannot be undone, because {p} changed since. Move it to a new name first. What it was before is in {}",
                stage.display()
            ))
            .named("recovery-blocked")
            .about(p)
            .next("then put it back", "dvn recover")
        };
        for (n, c) in plan.changes.iter().enumerate().rev() {
            let stage = plan.stage(self, n);
            if c.local_stage {
                let m = match fs::symlink_metadata(&stage) {
                    Ok(m) => m,
                    // Deleted together with its parent directory. Nothing is left to move.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => return Err(e.into()),
                };
                if !published {
                    paths::inspect(&self.root, &c.path)?;
                }
                if !m.is_dir() || paths::link(&m) {
                    return Err(bad("unsafe external staging directory"));
                }
            }
            let backup = stage.join(format!("old-{n}"));
            let temp = stage.join(format!("new-{n}"));
            let has_backup = backup.try_exists()?;
            if has_backup {
                let file = open_record(&backup)?;
                let mut builder = crate::pages::Builder::new(self.profile, None);
                scan::stream(file, self.profile, |i, b| builder.push(i, b.len() as u32))?;
                if Some(builder.finish()?) != c.old {
                    return Err(conflict(&c.path, &stage));
                }
            }
            if published {
                // The target is in history, so whatever the working path holds now is an
                // ordinary pending change. Only the superseded backup remains to clean up.
                if has_backup {
                    fs::remove_file(&backup)?;
                    sync_dir(&stage)?;
                }
            } else if has_backup {
                let work = self.root.join(&c.path);
                let actual = self.working_id(&c.path, None)?;
                if actual.is_some() {
                    if actual != c.new {
                        return Err(conflict(&c.path, &stage));
                    }
                    fs::remove_file(&work)?;
                    sync_dir(work.parent().unwrap())?;
                }
                prepare_parents(&self.root, &c.path)?;
                move_synced(&backup, &work)?;
            } else if c.old.is_none() && !temp.try_exists()? {
                // Withdraw an installed addition. Any other content belongs to the user.
                let work = self.root.join(&c.path);
                if self.working_id(&c.path, None)? == c.new {
                    fs::remove_file(&work)?;
                    sync_dir(work.parent().unwrap())?;
                }
            }
            // Without a backup the original was never moved, or is already back in place.
            // Keep staged files until the recovery decision itself is durable.
        }
        sync_dir(&dir)?;
        fs::remove_file(&active)?;
        sync_dir(active.parent().unwrap())?;
        for (n, c) in plan.changes.iter().enumerate() {
            let stage = plan.stage(self, n);
            let p = stage.join(format!("new-{n}"));
            if p.try_exists()? {
                fs::remove_file(p)?
            }
            if c.local_stage && stage.try_exists()? {
                fs::remove_dir(&stage)?;
                sync_dir(stage.parent().unwrap())?
            }
        }
        if folder.try_exists()? {
            fs::remove_file(folder)?
        }
        fs::remove_dir(dir)?;
        Ok(match published {
            true => Recovery::Finished,
            false => Recovery::Undone,
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::OpenOptions;
    /// Leave the repository as a checkout does that ends after it moved this file away.
    pub fn interrupt(repo: &Repo, path: &str, new: &str) {
        let plan = Plan {
            old: repo.state_id,
            new: [7; 32],
            dir: format!("txn-{}", unique()),
            changes: vec![Change {
                path: path.into(),
                old: repo.working_id(path, None).unwrap(),
                new: Some([9; 32]),
                local_stage: false,
            }],
        };
        let dir = repo.db.join("transactions").join(&plan.dir);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("new-0"), new).unwrap();
        publish(&repo.db.join("transactions/active"), &plan.bytes().unwrap()).unwrap();
        move_synced(&repo.root.join(path), &dir.join("old-0")).unwrap()
    }
    #[test]
    fn a_checkout_is_undone_only_in_its_own_folder() {
        let dir = std::env::temp_dir().join(format!("dvn-apart-{}", unique()));
        let (work, other, store) = (dir.join("work"), dir.join("other"), dir.join("store"));
        fs::create_dir_all(&work).unwrap();
        fs::create_dir(&other).unwrap();
        Repo::init_apart(&work, &store, Profile::Gear, true).unwrap();
        let open = |work: &Path, writable| {
            let options = OpenOptions {
                store: Some(store.clone()),
                writable,
                ..OpenOptions::default()
            };
            Repo::open_by(work, &options)
        };
        let old = open(&work, false).unwrap().state_id;
        // A checkout that ended before it moved the first file.
        let begin = || {
            let plan = Plan {
                old,
                new: [7; 32],
                dir: format!("txn-{}", unique()),
                changes: Vec::new(),
            };
            let txn = store.join("transactions").join(&plan.dir);
            fs::create_dir(&txn).unwrap();
            let root = work.canonicalize().unwrap();
            fs::write(txn.join(FOLDER), text(&root).unwrap()).unwrap();
            let active = store.join("transactions/active");
            publish(&active, &plan.bytes().unwrap()).unwrap()
        };
        begin();
        assert_eq!(open(&other, true).err().unwrap().name, "recovery-blocked");
        assert!(open(&other, false).unwrap().warning().is_some());
        assert!(matches!(
            open(&work, true).unwrap().recovery(),
            Recovery::Undone
        ));
        begin();
        // The folder itself was moved.
        fs::remove_dir(&other).unwrap();
        fs::rename(&work, &other).unwrap();
        assert!(matches!(
            open(&other, true).unwrap().recovery(),
            Recovery::Undone
        ));
        let left = fs::read_dir(store.join("transactions")).unwrap().count();
        assert_eq!(left, 0);
        fs::remove_dir_all(dir).unwrap()
    }
}
