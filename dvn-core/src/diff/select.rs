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
    report_conflicts: bool,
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
        let report_conflicts =
            revs.is_empty() || matches!(revs, [a, b] if a == index::HEAD && b == index::INDEX);
        Ok(Self {
            old,
            new,
            report_conflicts,
        })
    }

    pub fn select<'a>(&'a self, repo: &'a Repo, selected: &[String]) -> Result<Selection<'a>> {
        // A deletion on our side may leave no path in the index.
        let conflicts = repo
            .state
            .merge
            .as_ref()
            .filter(|_| self.report_conflicts)
            .map(|merge| &merge.conflicts);
        let mut names = BTreeSet::new();
        if selected.is_empty() {
            names.extend(self.old.tree.keys());
            match &self.new {
                Some(version) => names.extend(version.tree.keys()),
                None => names.extend(repo.state.tracked.keys()),
            }
            if let Some(open) = conflicts {
                names.extend(open.keys());
            }
        } else {
            let mut found = Vec::new();
            for p in selected {
                let spec = Pathspec::new(p)?;
                spec.select(&self.old.tree, &mut found);
                match &self.new {
                    Some(version) => spec.select(&version.tree, &mut found),
                    None => spec.select(&repo.state.tracked, &mut found),
                }
                if let Some(open) = conflicts {
                    spec.select(open, &mut found);
                }
                if found.is_empty() {
                    return Err(Error::invalid(format!(
                        "{p} is in neither of the versions that are compared"
                    ))
                    .named("unknown-path")
                    .about(p.clone())
                    .next("list the files", "dvn status --json"));
                }
                names.extend(found.drain(..));
            }
        }
        let open = conflicts
            .into_iter()
            .flatten()
            .filter(|(p, _)| names.contains(p))
            .map(|(p, sides)| (p.as_str(), Unmerged::of(sides)))
            .collect();
        Ok(Selection {
            names: names.into_iter().map(String::as_str).collect(),
            open,
        })
    }
}

pub(super) struct Selection<'a> {
    pub names: Vec<&'a str>,
    open: Vec<(&'a str, Unmerged)>,
}

impl Selection<'_> {
    /// Conflict notices already count towards the number of changed files.
    /// Both the conflict map and the selected subset are in path order.
    pub fn unmerged(&self, path: &str) -> bool {
        self.open.binary_search_by(|(p, _)| (*p).cmp(path)).is_ok()
    }

    /// Report conflicts before the first file, even if both copies still match.
    pub fn begin(&self, opts: &DiffOptions, out: &mut dyn Sink<DiffItem>) -> Result<Outcome> {
        let paint = Paint(opts.color);
        for &(path, how) in &self.open {
            if let Some(each) = out.each() {
                give(
                    each,
                    DiffItem::Unmerged {
                        path: path.to_owned(),
                        how,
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
