//! Receiving a push never relies on what the sender has checked.
use super::{Accepted, PushAsk, Seen, Source};
use crate::{
    Error, Repo, Result,
    model::HEADS,
    names,
    tags::{self, Update},
};

impl Repo {
    fn incoming_tags(&self, ask: &PushAsk, seen: Option<&Seen>) -> Result<Vec<Update>> {
        let mut updates = Vec::new();
        if !ask.tags.is_empty() {
            let here = self.tag_refs()?;
            let by_name = tags::by_name(&here)?;
            for (key, (name, id)) in tags::by_name(&ask.tags)? {
                let (name, old) = match by_name.get(&key) {
                    Some((_, old)) if old == id => continue,
                    Some((old, _)) if !ask.force => {
                        return Err(Error::conflict(format!(
                            "there is a tag {old} here already, at another commit"
                        ))
                        .named("tag-exists"));
                    }
                    Some((old, id)) => (old, Some(*id)),
                    None => (name, None),
                };
                // Local and SSH senders hold the lock from advertisement
                // through publication. HTTP must check even an absent tag.
                if let Some(seen) = seen
                    && seen.tags.get(&key).copied() != old
                {
                    return Err(Error::conflict(format!(
                        "the tag {name} changed while this push was on its way, and no references were updated"
                    ))
                    .named("remote-changed")
                    .next("see what is there now", "dvn fetch"));
                }
                updates.push(Update {
                    name: name.clone(),
                    old,
                    new: *id,
                });
            }
        }
        tags::check_names(
            self.state.branch_names().chain([ask.branch.as_str()]),
            updates.iter().map(|tag| tag.name.as_str()),
        )?;
        Ok(updates)
    }

    /// Check names before asking for objects. Ancestry can be checked
    /// once the commits are here, before publishing any of their names.
    pub(crate) fn accept_push(
        &mut self,
        source: &mut dyn Source,
        ask: &PushAsk,
        seen: Option<&Seen>,
    ) -> Result<Accepted> {
        self.mutation()?;
        if self.leads().is_err() {
            return Err(Error::invalid(
                "this repository follows Git, whose branches say which data is in place here",
            )
            .named("follows-git"));
        }
        let branch = &ask.branch;
        names::branch(branch)?;
        self.not_rebasing(branch)?;
        let full = format!("{HEADS}{branch}");
        let old = self.state.branch(branch);
        let on_it = self.state.head.as_deref() == Some(&branch[..]);
        let in_use = || {
            Error::conflict(format!("{branch} is the branch that this repository is on"))
                .named("branch-in-use")
        };
        let Some(tip) = ask.tip else {
            if old.is_none() {
                return Err(Error::invalid(format!("there is no branch {branch} here"))
                    .named("unknown-revision"));
            }
            if on_it {
                return Err(in_use());
            }
            self.set(|state| {
                state.refs.remove(&full);
                state.settings.upstreams.remove(branch);
            })?;
            return Ok(Accepted::default());
        };
        if on_it && !self.bare() {
            return Err(in_use());
        }
        if old.is_none() && !on_it {
            self.free(branch)?;
        }
        let updates = self.incoming_tags(ask, seen)?;
        let mut tips = vec![tip];
        tips.extend(updates.iter().map(|tag| tag.new));
        // What a branch names is whole, also where it was forgotten once.
        let copied = self.receive(source, &tips, Some(tip))?.copied;
        if let Some(old) = old
            && !ask.force
            && old != tip
            && !crate::history::History::is_ancestor(self, old, tip)?
        {
            return Err(Error::conflict(format!(
                "the branch {branch} has commits here that the push would drop"
            ))
            .named("not-fast-forward")
            .next("bring them first", "dvn pull"));
        }
        let mut state = self.state.clone();
        state.packs.extend(&copied.packs);
        match on_it {
            true => state.set_tip(Some(tip)),
            false => _ = state.refs.insert(full, tip),
        }
        let written = if !updates.is_empty()
            || state.packs != self.state.packs
            || state.refs != self.state.refs
        {
            let staged = self.stage_stored(state)?;
            self.publish_refs(staged, updates, "push-tags")?
        } else {
            Vec::new()
        };
        Ok(Accepted {
            copied: copied.counts(),
            tags: written,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::Local;

    #[test]
    fn the_receiver_checks_names_before_requesting_objects() {
        let from = tempfile::tempdir().unwrap();
        let to = tempfile::tempdir().unwrap();
        Repo::init(from.path()).unwrap();
        Repo::init(to.path()).unwrap();
        let mut repo = Repo::open(from.path(), true).unwrap();
        std::fs::write(from.path().join("a"), b"one").unwrap();
        repo.track(&["a".into()], true).unwrap();
        repo.commit("first").unwrap();
        let tip = repo.state.tip.unwrap();
        let mut target = Repo::open(to.path(), true).unwrap();
        let mut source = Local::new(&repo).unwrap();
        // The unborn branch and the proposed branch both reserve names.
        for name in ["Main", "Review"] {
            let ask = PushAsk {
                branch: "review".into(),
                tip: Some(tip),
                force: true,
                tags: vec![(name.into(), tip)],
            };
            let error = target.accept_push(&mut source, &ask, None).unwrap_err();
            assert_eq!(error.name, "name-taken");
            assert!(target.commit_obj(tip).is_err());
            assert!(target.state.refs.is_empty());
            assert!(target.state.packs.is_empty());
        }
    }
}
