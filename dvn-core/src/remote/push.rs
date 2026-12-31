//! Decide what to send from the advertised references. Update the
//! local tracking name only after the remote is known to have the tip.
use super::{
    Accepted, Info, PushAsk,
    answer::{NameChange, PushOptions, Pushed},
};
use crate::{
    Error, Repo, Result,
    format::{Id, hex, stop},
    history::History,
    model::REMOTES,
    names, tags,
};

struct Destination {
    remote: String,
    address: String,
    branch: String,
    tip: Option<Id>,
}

impl Destination {
    fn resolve(
        repo: &Repo,
        remote: Option<&str>,
        branch: Option<&str>,
        options: PushOptions,
    ) -> Result<Self> {
        let locked = repo
            .locked()?
            .map(|_| repo.push_lock(branch, options))
            .transpose()?;
        let ((remote, address), branch) = match (&locked, branch) {
            (Some((name, _)), _) => (repo.remote(remote)?, name.clone()),
            (None, Some(branch)) => (repo.remote(remote)?, branch.to_string()),
            (None, None) => {
                let (there, branch, theirs) = repo.followed(remote, "push")?;
                if theirs != branch {
                    return Err(Error::invalid(format!(
                        "the branch {branch} follows {there}/{theirs}, which has another name"
                    ))
                    .named("no-upstream")
                    .next("say where it goes", format!("dvn push {there} {branch}")));
                }
                (repo.remote(Some(&there))?, branch)
            }
        };
        names::branch(&branch)?;
        if !options.delete
            && locked.is_none()
            && repo.state.head.as_deref() == Some(&branch[..])
            && repo.state.tip.is_none()
        {
            return Err(Error::invalid(format!(
                "the branch {branch} has no commit yet, so there is nothing to push"
            ))
            .named("unknown-revision")
            .next(
                "make the first one",
                "dvn add PATH, then dvn commit -m MESSAGE",
            ));
        }
        let tip = match (locked, options.delete) {
            (Some((_, tip)), _) => Some(tip),
            (None, true) => None,
            (None, false) => Some(
                repo.state
                    .branch(&branch)
                    .ok_or_else(|| repo.no_branch(&branch))?,
            ),
        };
        Ok(Self {
            remote,
            address,
            branch,
            tip,
        })
    }

    fn change(&self, repo: &Repo, info: &Info, old: Option<Id>, force: bool) -> Result<NameChange> {
        let Self {
            remote,
            address,
            branch,
            tip,
        } = self;
        let on_it = info.head.as_deref() == Some(branch.as_str());
        let Some(local) = *tip else {
            if old.is_none() {
                return Err(Error::invalid(format!("{remote} has no branch {branch}"))
                    .named("unknown-revision"));
            }
            if on_it {
                return Err(Error::conflict(format!(
                    "{branch} is the branch that the repository at {address} is on"
                ))
                .named("branch-in-use"));
            }
            return Ok(NameChange::Deleted);
        };
        if on_it && !info.bare {
            return Err(Error::conflict(format!(
                "the repository at {address} has its working files on {branch}, and a push would move the branch away from under them"
            ))
            .named("branch-in-use")
            .next("push to a repository without working files, made with", "dvn init --bare PATH")
            .next("or take the commits from there, in that repository", "dvn pull"));
        }
        let Some(old) = old else {
            return Ok(NameChange::New);
        };
        if old == local {
            return Ok(NameChange::Same);
        }
        if repo.commit_obj(old).is_ok() && History::is_ancestor(repo, old, local)? {
            return Ok(NameChange::Forward);
        }
        if force {
            return Ok(NameChange::Forced);
        }
        let r = crate::word(remote);
        if repo.lock().is_some() {
            return Err(Error::conflict(format!(
                "{remote} has commits on {branch} that the push would drop"
            ))
            .named("not-fast-forward")
            .next("bring the data history", format!("dvn fetch {r}"))
            .next("merge the branches in Git", "git pull --no-rebase"));
        }
        let mut error = Error::conflict(format!(
            "{remote} has commits on {branch} that are not here, and the push would drop them"
        ))
        .named("not-fast-forward")
        .next("bring them first", format!("dvn fetch {r}"));
        if repo.state.head.as_ref() != Some(branch) {
            error = error.next(
                "switch to the branch being pushed",
                format!("dvn switch {branch}"),
            );
        }
        let fetched = repo.tracking_revision(&format!("{remote}/{branch}"));
        Err(error.next("merge the fetched branch", format!("dvn merge {fetched}")))
    }

    fn tags(&self, repo: &Repo, info: &Info, force: bool) -> Result<Vec<(String, Id)>> {
        let (remote, branch) = (&self.remote, &self.branch);
        let mut send = Vec::new();
        let advertised = tags::by_name(&info.tags)?;
        for (name, id) in repo.tag_refs()? {
            let there = advertised.get(&name.to_ascii_lowercase());
            match there {
                Some((_, old)) if *old == id => continue,
                Some((old, _)) if !force => {
                    return Err(Error::conflict(format!(
                        "{remote} has a tag {old} already, at another commit"
                    ))
                    .named("tag-exists")
                    .next(
                        "destroy it there and send this one",
                        format!(
                            "dvn push --tags --force {} {}",
                            crate::word(remote),
                            crate::word(branch)
                        ),
                    ));
                }
                _ => send.push((name, id)),
            }
        }
        let heads = info.heads.iter().map(|(name, _)| name.as_str());
        tags::check_names(
            heads.chain(info.head.as_deref()).chain([branch.as_str()]),
            send.iter().map(|(name, _)| name.as_str()),
        )?;
        Ok(send)
    }

    fn note(&self, repo: &mut Repo, upstream: bool) -> Result<bool> {
        let Self { remote, branch, .. } = self;
        let tracking = format!("{REMOTES}{remote}/{branch}");
        let Some(tip) = self.tip else {
            repo.set(|state| {
                state.refs.remove(&tracking);
                state
                    .settings
                    .upstreams
                    .retain(|_, (there, theirs)| there != remote || theirs != branch);
            })?;
            return Ok(false);
        };
        stop("push-noted");
        let follows = upstream
            && repo
                .state
                .settings
                .upstreams
                .get(branch)
                .is_none_or(|(there, theirs)| there != remote || theirs != branch);
        if follows || repo.state.refs.get(&tracking) != Some(&tip) {
            repo.set(|state| {
                state.refs.insert(tracking, tip);
                if follows {
                    state
                        .settings
                        .upstreams
                        .insert(branch.clone(), (remote.clone(), branch.clone()));
                }
            })?;
        }
        Ok(follows)
    }
}

impl Repo {
    /// Push each local branch to the same remote. An error leaves earlier
    /// pushes published, and names them so the caller can reconcile them.
    pub fn push_all(
        &mut self,
        remote: Option<&str>,
        options: PushOptions,
    ) -> Result<(String, Vec<Pushed>)> {
        self.mutation()?;
        self.leads()?;
        if options.tags || options.delete {
            return Err(
                Error::invalid("push --all cannot be combined with --tags or --delete")
                    .named("usage"),
            );
        }
        let (remote, address) = self.remote(remote)?;
        // Snapshot committed branch tips once. Tracking updates below change
        // the reference map, but must not change the set we intend to send.
        let branches = super::local_branches(&self.state);
        if branches.is_empty() {
            return Err(
                Error::invalid("there are no local branches to push").named("unknown-revision")
            );
        }
        let mut done: Vec<Pushed> = Vec::with_capacity(branches.len());
        for (branch, tip) in branches {
            let target = Destination {
                remote: remote.clone(),
                address: address.clone(),
                branch: branch.clone(),
                tip: Some(tip),
            };
            let result = self.push_to(target, options).map_err(|e| {
                if done.is_empty() {
                    return e;
                }
                let published = done
                    .iter()
                    .map(|p| p.branch.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                e.told(|why| {
                    format!(
                        "push to {remote} completed for {published} before {branch} failed. {why}"
                    )
                })
            })?;
            done.push(result);
        }
        Ok((remote, done))
    }

    /// Send a branch to a remote: every commit that it leads to and that is not there,
    /// and then the branch there is moved to the commit that it has here.
    ///
    /// Without `force`, the branch there moves only forward. A branch that the other
    /// repository has its working files on is not moved at all.
    pub fn push(
        &mut self,
        remote: Option<&str>,
        branch: Option<&str>,
        options: PushOptions,
    ) -> Result<Pushed> {
        self.mutation()?;
        let target = Destination::resolve(self, remote, branch, options)?;
        self.push_to(target, options)
    }

    fn push_to(&mut self, target: Destination, options: PushOptions) -> Result<Pushed> {
        let address = &target.address;
        let (mut other, info) = self.reach(address, super::Access::Push)?;
        if info.follows_git {
            return Err(Error::invalid(format!(
                "the repository at {address} follows Git, whose branches say which data is in place there"
            ))
            .named("follows-git"));
        }
        if self.lock().is_some() && !info.bare {
            return Err(Error::invalid("send data history to a bare repository")
                .next("make one", "dvn init --bare PATH"));
        }
        let old = info.tip(&target.branch);
        let data = self.lock().map(crate::Lock::data_id).transpose()?;
        let how = target.change(self, &info, old, options.force)?;
        // Refuse predictable tracking conflicts before the other end commits.
        let tracking = format!("{REMOTES}{}/{}", target.remote, target.branch);
        if target.tip.is_some() && !self.state.refs.contains_key(&tracking) {
            self.check_ref_names(self.state.refs.keys().chain([&tracking]))
                .map_err(|e| {
                    e.next(
                        "refresh tracking branches",
                        format!("dvn fetch --prune {}", target.remote),
                    )
                })?;
        }
        let tags = if options.tags && target.tip.is_some() {
            target.tags(self, &info, options.force)?
        } else {
            Vec::new()
        };
        if self.lock().is_some() {
            self.lock_stands()?;
        }
        // As in Git, finish after the advertisement if no reference moves.
        // A repeat after a stop can still have a tracking name to repair.
        let done = if how == NameChange::Same && tags.is_empty() {
            Accepted::default()
        } else {
            let ask = PushAsk {
                branch: target.branch.clone(),
                tip: target.tip,
                force: options.force,
                tags,
            };
            other.send(self, &ask)?
        };
        other.end();
        let follows = target.note(self, options.upstream).map_err(|e| {
            e.told(|why| {
                format!(
                    "{} accepted the push to {}, but updating local tracking failed: {why}",
                    target.remote, target.branch
                )
            })
        })?;
        Ok(Pushed {
            data,
            remote: target.remote,
            address: target.address,
            branch: target.branch,
            old: old.map(|id| hex(&id)),
            new: target.tip.map(|id| hex(&id)),
            how,
            tags: done.tags,
            copied: done.copied,
            follows,
        })
    }
}
