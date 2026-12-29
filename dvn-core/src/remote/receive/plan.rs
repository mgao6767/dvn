//! Discover missing history once, then ask for each distinct tree and
//! file in the order it is first needed. No local reference moves here.
use super::super::{Have, Source};
use crate::{
    Repo, Result,
    format::Id,
    history::Trees,
    model::{Commit, load_tree},
    pages::Level,
};
use std::collections::BTreeSet;

pub(super) struct Plan {
    pub commits: Vec<(Id, Commit)>,
    pub level: Level,
    pub trees: Vec<Id>,
    pub loaded: Trees,
    /// A false entry asks for the file record only, keeping its bytes forgotten.
    pub files: Vec<(Id, bool)>,
    /// A pushed branch must have all the bytes of its tip.
    pub required: BTreeSet<Id>,
}

struct History {
    commits: Vec<(Id, Commit)>,
    level: Level,
    /// Commits shared with the source at the edge of this walk.
    edge: BTreeSet<Id>,
}

impl History {
    fn discover(repo: &Repo, source: &mut dyn Source, tips: &[Id]) -> Result<Self> {
        let mut have = Have::new(repo);
        source.history(tips, &mut have)?;
        let mut commits = Vec::new();
        let mut level = Level::Plain;
        let mut seen = BTreeSet::new();
        let mut edge = BTreeSet::new();
        let mut open = tips.to_vec();
        while let Some(id) = open.pop() {
            if !seen.insert(id) {
                continue;
            }
            if have.contains(&id)? {
                edge.insert(id);
                continue;
            }
            let commit = Commit::load(source.commits(), id)?;
            if !commit.merged.is_empty() {
                level = Level::Merges;
            } else if !commit.notes.is_empty() {
                level = level.max(Level::Notes);
            }
            open.extend(commit.parents());
            commits.push((id, commit))
        }
        Ok(Self {
            commits,
            level,
            edge,
        })
    }
}

impl Plan {
    pub fn discover(
        repo: &Repo,
        source: &mut dyn Source,
        tips: &[Id],
        branch: Option<Id>,
    ) -> Result<Self> {
        let History {
            commits,
            level,
            edge,
        } = History::discover(repo, source, tips)?;
        // A tag may bring new commits even if the branch is already here.
        let mut required = BTreeSet::new();
        let mut held = BTreeSet::new();
        for id in edge {
            let paths = repo.tree(Some(id))?;
            if Some(id) == branch {
                required.extend(paths.values().copied());
            }
            held.extend(paths.into_values());
        }

        // Visit older trees first so later versions can reuse their chunks.
        // Keep the tip's tree ID from the verified commit, even if a tag
        // reaches that same tree before we visit the branch.
        let mut tip_tree = None;
        let mut listed = BTreeSet::new();
        let mut trees = Vec::new();
        for (id, commit) in commits.iter().rev() {
            if Some(*id) == branch {
                tip_tree = Some(commit.tree);
            }
            if listed.insert(commit.tree) {
                trees.push(commit.tree)
            }
        }
        source.trees(&trees)?;
        let mut files = Vec::new();
        let mut loaded = Trees::default();
        for &tree in &trees {
            let paths = load_tree(source.manifests(), tree)?;
            if Some(tree) == tip_tree {
                required.extend(paths.values().copied());
            }
            for &file in paths.values() {
                if listed.insert(file) {
                    files.push(file)
                }
            }
            loaded.remember(repo, tree, paths);
        }
        files.extend(required.iter().filter(|file| listed.insert(**file)));
        drop(listed);
        let files = files
            .into_iter()
            .filter_map(|file| {
                if repo.forgotten.contains(&file) {
                    Some((file, required.contains(&file)))
                } else if !held.contains(&file) {
                    Some((file, true))
                } else {
                    None
                }
            })
            .collect();
        Ok(Self {
            commits,
            level,
            trees,
            loaded,
            files,
            required,
        })
    }
}
