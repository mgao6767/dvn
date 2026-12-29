//! Choose the two versions and the paths to visit before reading any files.
use super::{DiffOptions, Outcome};
use crate::{
    Error, Repo, Result, Unmerged,
    found::{DiffItem, Sink, give},
    index, json,
    lock::Version,
    paint::{Paint, Tone},
    paths::Pathspec,
};
use std::collections::BTreeSet;

pub(super) struct Versions {
    pub old: Version,
    /// None compares the working files with the first version.
    pub new: Option<Version>,
    conflicts: Vec<(String, Unmerged)>,
}

impl Versions {
    pub fn resolve(repo: &Repo, revs: &[String], opts: &DiffOptions) -> Result<Self> {
        let stored = |rev: &String| !rev.starts_with(':') || rev == index::EMPTY;
        if revs.len() < 2 || !revs.iter().all(stored) {
            repo.worktree()?;
        }
        opts.check()?;
        if revs.len() > 2 {
            return Err(Error::invalid(
                "diff compares two revisions, or one with the working files",
            ));
        }
        let old = match revs.first() {
            None if repo.indexing()? => repo.version(index::INDEX)?,
            None => repo.base()?,
            Some(rev) => repo.version(rev)?,
        };
        let new = revs.get(1).map(|rev| repo.version(rev)).transpose()?;
        // The ordinary and cached views report unresolved conflicts. A
        // comparison against a particular merge side uses that side alone.
        let conflicts = match revs {
            [] => repo.unmerged(),
            [a, b] if a == index::HEAD && b == index::INDEX => repo.unmerged(),
            _ => Vec::new(),
        };
        Ok(Self {
            old,
            new,
            conflicts,
        })
    }

    pub fn select<'a>(&'a self, repo: &'a Repo, selected: &[String]) -> Result<Selection<'a>> {
        let mut names: BTreeSet<&str> = self.old.tree.keys().map(String::as_str).collect();
        match &self.new {
            Some(version) => names.extend(version.tree.keys().map(String::as_str)),
            None => names.extend(repo.state.tracked.keys().map(String::as_str)),
        }
        // A deletion on our side may leave no path in the index.
        names.extend(self.conflicts.iter().map(|(p, _)| p.as_str()));
        if !selected.is_empty() {
            let mut matched = BTreeSet::new();
            for p in selected {
                let spec = Pathspec::new(p)?;
                let mut found = names
                    .iter()
                    .copied()
                    .filter(|path| spec.matches(path))
                    .peekable();
                if found.peek().is_none() {
                    return Err(Error::invalid(format!(
                        "{p} is in neither of the versions that are compared"
                    ))
                    .named("unknown-path")
                    .about(p.clone())
                    .next("list the files", "dvn status --json"));
                }
                matched.extend(found);
            }
            names = matched;
        }
        let open = self
            .conflicts
            .iter()
            .filter(|(p, _)| names.contains(p.as_str()))
            .collect();
        Ok(Selection {
            names: names.into_iter().collect(),
            open,
        })
    }
}

pub(super) struct Selection<'a> {
    pub names: Vec<&'a str>,
    open: Vec<&'a (String, Unmerged)>,
}

impl Selection<'_> {
    /// Conflict notices already count towards the number of changed files.
    /// Both the conflict map and the selected subset are in path order.
    pub fn unmerged(&self, path: &str) -> bool {
        self.open
            .binary_search_by(|(p, _)| p.as_str().cmp(path))
            .is_ok()
    }

    /// Report conflicts before the first file, even if both copies still match.
    pub fn begin(&self, opts: &DiffOptions, out: &mut dyn Sink<DiffItem>) -> Result<Outcome> {
        let paint = Paint(opts.color);
        for (path, how) in &self.open {
            if let Some(each) = out.each() {
                give(
                    each,
                    DiffItem::Unmerged {
                        path: path.clone(),
                        how: *how,
                    },
                )?;
            } else if opts.json {
                let mut line = json::Object::new("unmerged");
                line.text("path", path).text("how", how.name());
                writeln!(out, "{}", line.line())?
            } else {
                let head = paint.tone(Tone::Bad, "unmerged");
                writeln!(
                    out,
                    "{head}  {}  {}",
                    crate::answer::label(path),
                    how.words()
                )?
            }
        }
        if !self.open.is_empty() && !opts.json && out.each().is_none() {
            let line = "The sides of an unmerged file: dvn diff --ours, --theirs or --base";
            writeln!(out, "  {}", paint.soft(line))?
        }
        Ok(Outcome {
            compared: self.names.len() as u64,
            different: self.open.len() as u64,
            complete: true,
        })
    }
}
