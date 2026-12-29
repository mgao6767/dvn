//! Choose the local commits to replay, in parent order.
use crate::{
    Repo, Result,
    format::Id,
    history::{History, Trees},
    model::changes,
};
use std::collections::{HashMap, HashSet};

type Patch = Vec<(String, Option<Id>, Option<Id>)>;

/// As in rev-list --cherry-pick, index the smaller side. An upstream
/// patch excludes every copy of it, even when the change was reverted
/// and applied again. Keep the order of the local commits.
fn exclude_upstream(
    upstream: Vec<Id>,
    local: Vec<Id>,
    mut patch: impl FnMut(Id) -> Result<Patch>,
) -> Result<Vec<Id>> {
    let mut todo = Vec::new();
    if upstream.len() <= local.len() {
        let mut known = HashSet::new();
        for id in upstream {
            known.insert(patch(id)?);
        }
        for id in local {
            if !known.contains(&patch(id)?) {
                todo.push(id);
            }
        }
    } else {
        // Repeated changes share one decision, with no allocation per match.
        let mut slots = HashMap::new();
        let mut order = Vec::with_capacity(local.len());
        for &id in &local {
            let next = slots.len();
            order.push(*slots.entry(patch(id)?).or_insert(next));
        }
        let mut skip = vec![false; slots.len()];
        for id in upstream {
            if slots.is_empty() {
                break;
            }
            if let Some(slot) = slots.remove(&patch(id)?) {
                skip[slot] = true;
            }
        }
        for (id, slot) in local.into_iter().zip(order) {
            if !skip[slot] {
                todo.push(id);
            }
        }
    }
    Ok(todo)
}

impl Repo {
    pub(super) fn rebase_order(&self, upstream: Id, tip: Id) -> Result<(Vec<Id>, bool)> {
        let mut history = History::default();
        let (mut left, mut right) = history.sides(self, upstream, tip)?;
        let total = right.len();
        let single = |id: &Id| history.commits[id].merged.is_empty();
        right.retain(single);
        right.reverse();
        left.retain(single);
        if !left.is_empty() && !right.is_empty() {
            // Use the revisions just verified by the walk. Compare complete
            // changes, including both file IDs, even for identical-looking tables.
            let mut trees = Trees::default();
            let patch = |id: Id| -> Result<Patch> {
                let commit = &history.commits[&id];
                let before = trees.get(self, &history, commit.parent)?;
                let after = trees.load(self, id, commit.tree)?;
                Ok(changes(&before, &after)
                    .map(|(p, a, b)| (p.clone(), a, b))
                    .collect())
            };
            right = exclude_upstream(left, right, patch)?;
        }
        let straight = right.len() == total;
        Ok((right, straight))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Start;

    #[test]
    fn compare_each_change_at_most_once_and_keep_the_order() {
        // Every split of seven commits between the branches. Each commit
        // makes one of two changes, including runs of the same change.
        let ids: Vec<Id> = (0..7).map(|i| [i; 32]).collect();
        for bits in 0u8..128 {
            let value = |id: &Id| (bits >> id[0]) & 1;
            for split in 1..ids.len() {
                let (left, right) = ids.split_at(split);
                let mut read = HashSet::new();
                let actual = exclude_upstream(left.to_vec(), right.to_vec(), |id| {
                    assert!(read.insert(id));
                    Ok(vec![("file".into(), None, Some([value(&id); 32]))])
                })
                .unwrap();
                let expected: Vec<_> = right
                    .iter()
                    .copied()
                    .filter(|id| !left.iter().any(|other| value(id) == value(other)))
                    .collect();
                assert_eq!(actual, expected);
            }
        }
    }

    #[test]
    fn a_change_upstream_excludes_every_copy_on_both_short_and_long_branches() {
        let dir = tempfile::tempdir().unwrap();
        Repo::init(dir.path()).unwrap();
        let mut repo = Repo::open(dir.path(), true).unwrap();
        let file = dir.path().join("value.csv");
        std::fs::write(&file, "0").unwrap();
        repo.track(&["value.csv".into()], true).unwrap();
        repo.commit("base").unwrap();
        for n in 1..=8 {
            std::fs::write(&file, n.to_string()).unwrap();
            repo.commit(&format!("rate {n}")).unwrap();
        }
        repo.switch_to(Start::New("flip", Some("main~8")), false)
            .unwrap();
        for n in 1..=4 {
            std::fs::write(&file, (n % 2).to_string()).unwrap();
            repo.commit(&format!("flip {n}")).unwrap();
        }

        // Both branches take 0 to 1. Only flip takes 1 back to 0, twice.
        let plan = |upstream: &str, branch: &str| {
            let (ids, straight) = repo
                .rebase_order(
                    repo.resolve(upstream).unwrap(),
                    repo.resolve(branch).unwrap(),
                )
                .unwrap();
            assert!(!straight);
            ids.into_iter()
                .map(|id| repo.commit_obj(id).unwrap().message)
                .collect::<Vec<_>>()
        };
        assert_eq!(plan("main", "flip"), ["flip 2", "flip 4"]);
        assert_eq!(plan("main~6", "flip"), ["flip 2", "flip 4"]);
        assert_eq!(plan("flip", "main~6"), ["rate 2"]);
        assert_eq!(
            plan("flip", "main"),
            [
                "rate 2", "rate 3", "rate 4", "rate 5", "rate 6", "rate 7", "rate 8"
            ]
        );
    }
}
