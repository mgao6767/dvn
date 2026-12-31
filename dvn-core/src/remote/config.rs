use super::{ORIGIN, Upstream, location::kept};
use crate::{Error, Repo, Result, format::*, model::*, names};
use std::path::Path;

impl Repo {
    /// The remotes with their addresses, by name.
    pub fn remotes(&self) -> Vec<(String, String)> {
        let all = self.state.settings.remotes.iter();
        all.map(|(name, address)| (name.clone(), address.clone()))
            .collect()
    }
    fn no_remote(&self, name: &str) -> Error {
        let e = Error::invalid(format!("there is no remote {name}")).named("unknown-remote");
        match self.state.settings.remotes.is_empty() {
            true => e.next("name a repository", format!("dvn remote add {name} PATH")),
            false => e.next("list the remotes", "dvn remote -v"),
        }
    }
    /// The remote of this name with its address. Without a name: the one that the branch
    /// of `HEAD` follows, or `origin`, or the only one.
    pub(super) fn remote(&self, name: Option<&str>) -> Result<(String, String)> {
        let all = &self.state.settings.remotes;
        let follows = || {
            if self.lock().is_some() {
                return None;
            }
            let branch = self.state.head.as_ref()?;
            Some(self.state.settings.upstreams.get(branch)?.0.as_str())
        };
        let only = || match all.len() {
            1 => all.keys().next().map(String::as_str),
            _ => None,
        };
        let name = name
            .or_else(follows)
            .or_else(|| all.contains_key(ORIGIN).then_some(ORIGIN))
            .or_else(only);
        let Some(name) = name else {
            return Err(match all.is_empty() {
                true => Error::invalid("this repository knows no other one")
                    .named("unknown-remote")
                    .next("name one", "dvn remote add origin PATH"),
                false => Error::invalid("name the remote")
                    .named("unknown-remote")
                    .next("list the remotes", "dvn remote -v"),
            });
        };
        match all.get(name) {
            Some(address) => Ok((name.to_string(), address.clone())),
            None => Err(self.no_remote(name)),
        }
    }
    /// The remote and its branch that a push or a pull without names means: what the
    /// branch of `HEAD` follows.
    pub(super) fn followed(
        &self,
        remote: Option<&str>,
        verb: &str,
    ) -> Result<(String, String, String)> {
        let Some(branch) = self.state.head.clone() else {
            return Err(
                Error::invalid("HEAD names no branch, so name the remote and the branch")
                    .named("no-upstream")
                    .next("for example", format!("dvn {verb} origin main")),
            );
        };
        match self.state.settings.upstreams.get(&branch) {
            Some((there, theirs)) if remote.is_none_or(|remote| remote == there) => {
                Ok((there.clone(), branch, theirs.clone()))
            }
            _ => {
                let remote = remote.unwrap_or(ORIGIN);
                let flag = match verb {
                    "push" => "-u ",
                    _ => "",
                };
                Err(
                    Error::invalid(format!("the branch {branch} follows no branch of {remote}"))
                        .named("no-upstream")
                        .next("name both", format!("dvn {verb} {flag}{remote} {branch}")),
                )
            }
        }
    }
    /// Give a repository a name. A path is kept in full, as seen from `cwd`.
    pub fn remote_add(&mut self, name: &str, address: &str, cwd: &Path) -> Result<()> {
        self.mutation()?;
        names::remote(name)?;
        if self.state.settings.remotes.contains_key(name) {
            return Err(Error::conflict(format!("there is a remote {name} already"))
                .named("remote-exists")
                .next(
                    "change its address",
                    format!("dvn remote set-url {name} PATH"),
                ));
        }
        self.check_remote_prefix(name)?;
        let address = kept(address, cwd)?;
        self.set(|state| {
            state.settings.remotes.insert(name.to_string(), address);
        })?;
        Ok(())
    }
    fn check_remote_prefix(&self, name: &str) -> Result<()> {
        // `origin/main` would then name two things.
        let start = format!("{name}/");
        if let Some(branch) = self.state.branch_names().find(|b| b.starts_with(&start)) {
            return Err(Error::conflict(format!(
                "the branch {branch} starts with {start}, which the branches of the remote {name} would as well"
            ))
            .named("branch-exists"));
        }
        Ok(())
    }
    /// Change the address of a remote.
    pub fn remote_set_url(&mut self, name: &str, address: &str, cwd: &Path) -> Result<()> {
        self.mutation()?;
        if !self.state.settings.remotes.contains_key(name) {
            return Err(self.no_remote(name));
        }
        let address = kept(address, cwd)?;
        self.set(|state| {
            state.settings.remotes.insert(name.to_string(), address);
        })?;
        Ok(())
    }
    /// Forget a remote: its name, what is known of its branches, and which branches
    /// follow it. The repository that it names stays as it is.
    pub fn remote_remove(&mut self, name: &str) -> Result<()> {
        self.mutation()?;
        if !self.state.settings.remotes.contains_key(name) {
            return Err(self.no_remote(name));
        }
        let start = format!("{REMOTES}{name}/");
        self.set(|state| {
            state.settings.remotes.remove(name);
            state
                .settings
                .upstreams
                .retain(|_, (remote, _)| remote != name);
            state.refs.retain(|full, _| !full.starts_with(&start));
        })?;
        Ok(())
    }
    /// Give a remote another name, with all that is known of it.
    pub fn remote_rename(&mut self, old: &str, new: &str) -> Result<()> {
        self.mutation()?;
        names::remote(new)?;
        let settings = &self.state.settings;
        if !settings.remotes.contains_key(old) {
            return Err(self.no_remote(old));
        }
        if settings.remotes.contains_key(new) {
            return Err(
                Error::conflict(format!("there is a remote {new} already")).named("remote-exists")
            );
        }
        self.check_remote_prefix(new)?;
        let start = format!("{REMOTES}{old}/");
        self.set(|state| {
            let settings = &mut state.settings;
            if let Some(address) = settings.remotes.remove(old) {
                settings.remotes.insert(new.to_string(), address);
            }
            for (remote, _) in settings.upstreams.values_mut() {
                if remote == old {
                    *remote = new.to_string()
                }
            }
            let moved: Vec<String> = state
                .refs
                .keys()
                .filter(|k| k.starts_with(&start))
                .cloned()
                .collect();
            for full in moved {
                if let Some(id) = state.refs.remove(&full) {
                    state
                        .refs
                        .insert(format!("{REMOTES}{new}/{}", &full[start.len()..]), id);
                }
            }
        })?;
        Ok(())
    }
    /// Every setting with its value, under the names that Git has for them.
    pub fn config_list(&self) -> Vec<(String, String)> {
        let settings = &self.state.settings;
        let mut all = Vec::new();
        if settings.bare {
            all.push(("core.bare".to_string(), "true".to_string()))
        }
        for (key, value) in [
            ("user.name", &settings.name),
            ("user.email", &settings.email),
        ] {
            if !value.is_empty() {
                all.push((key.to_string(), value.clone()))
            }
        }
        for (name, address) in &settings.remotes {
            all.push((format!("remote.{name}.url"), address.clone()))
        }
        for (branch, (remote, theirs)) in &settings.upstreams {
            all.push((format!("branch.{branch}.remote"), remote.clone()));
            all.push((format!("branch.{branch}.merge"), format!("{HEADS}{theirs}")))
        }
        all
    }
    /// Let a branch, or the one that `HEAD` names, follow `REMOTE/BRANCH`, as
    /// `git branch -u` does, or with no upstream follow nothing any more. Returns the
    /// branch.
    pub fn set_upstream(&mut self, branch: Option<&str>, upstream: Option<&str>) -> Result<String> {
        self.mutation()?;
        self.leads()?;
        let branch = match branch {
            Some(branch) => branch.to_string(),
            None => self.state.head.clone().ok_or_else(|| {
                Error::invalid("HEAD is on no branch: name the branch that is to follow")
                    .named("no-upstream")
            })?,
        };
        if self.state.branch(&branch).is_none() {
            return Err(self.no_branch(&branch));
        }
        let Some(upstream) = upstream else {
            if !self.state.settings.upstreams.contains_key(&branch) {
                return Err(
                    Error::invalid(format!("the branch {branch} follows no branch"))
                        .named("no-upstream"),
                );
            }
            self.set(|state| _ = state.settings.upstreams.remove(&branch))?;
            return Ok(branch);
        };
        let (remote, theirs) = upstream.split_once('/').ok_or_else(|| {
            Error::invalid(format!(
                "{upstream} names no branch of a remote. Expected REMOTE/BRANCH, such as origin/main"
            ))
        })?;
        self.remote(Some(remote))?;
        // As in Git: only a branch that was seen there.
        if !self
            .state
            .refs
            .contains_key(&format!("{REMOTES}{upstream}"))
        {
            return Err(Error::invalid(format!(
                "{upstream} is not known here: no fetch or push has seen the branch {theirs} of {remote}"
            ))
            .named("unknown-revision")
            .next("see what the remote has", format!("dvn fetch {}", crate::word(remote)))
            .next("list its branches", "dvn branch -a"));
        }
        let follows = (remote.to_string(), theirs.to_string());
        self.set(|state| _ = state.settings.upstreams.insert(branch.clone(), follows))?;
        Ok(branch)
    }
    /// The value of a setting, if it is set.
    pub fn config_get(&self, key: &str) -> Option<String> {
        let all = self.config_list().into_iter();
        all.rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value)
    }
    /// Set who makes the commits of this repository: `user.name` or `user.email`. None
    /// takes the setting away.
    pub fn config_set(&mut self, key: &str, value: Option<&str>) -> Result<()> {
        self.mutation()?;
        let value = value.unwrap_or("").trim();
        if !Settings::line(value) {
            return Err(Error::invalid(format!(
                "{key} takes one line of at most 200 characters"
            )));
        }
        let name = match key {
            "user.name" => true,
            "user.email" => false,
            _ => {
                return Err(Error::invalid(format!(
                    "{key} cannot be set here. dvn config sets user.name and user.email, and dvn remote and dvn push -u set the rest"
                ))
                .named("unknown-key"));
            }
        };
        self.set(|state| match name {
            true => state.settings.name = value.to_string(),
            false => state.settings.email = value.to_string(),
        })?;
        Ok(())
    }
    /// Who makes the commits here, as far as it is set in this repository.
    pub fn author(&self) -> (Option<String>, Option<String>) {
        let some = |text: &String| (!text.is_empty()).then(|| text.clone());
        (
            some(&self.state.settings.name),
            some(&self.state.settings.email),
        )
    }
    pub(crate) fn upstream_of(&self, branch: &str) -> Option<(String, Id)> {
        let (remote, theirs) = self.state.settings.upstreams.get(branch)?;
        let name = format!("{remote}/{theirs}");
        let id = self.state.refs.get(&format!("{REMOTES}{name}"))?;
        Some((name, *id))
    }
    /// The branch of a remote that the branch of `HEAD` follows, if it was seen yet.
    pub fn upstream(&self) -> Result<Option<Upstream>> {
        let Some((name, theirs)) = self.state.head.as_deref().and_then(|b| self.upstream_of(b))
        else {
            return Ok(None);
        };
        let (ahead, behind) = match self.state.tip {
            Some(ours) if ours == theirs => (0, 0),
            Some(ours) => crate::history::History::ahead_behind(self, ours, theirs)?,
            None => (0, self.before(&[theirs])?.len()),
        };
        Ok(Some(Upstream {
            name,
            ahead: ahead as u64,
            behind: behind as u64,
        }))
    }
}
