//! Revision syntax shared by history, comparisons and the sequencer.
use crate::{Error, Repo, Result, format::*};

/// The two ends of A..B or A...B. Omitted ends mean HEAD.
#[derive(Clone, Copy, Debug)]
pub struct RevisionRange<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub symmetric: bool,
}
impl<'a> RevisionRange<'a> {
    pub fn parse(word: &'a str) -> Option<Self> {
        let (from, rest) = word.split_once("..")?;
        let both = rest.strip_prefix('.');
        let to = both.unwrap_or(rest);
        Some(Self {
            from: if from.is_empty() { "HEAD" } else { from },
            to: if to.is_empty() { "HEAD" } else { to },
            symmetric: both.is_some(),
        })
    }
}

pub(crate) struct Revision<'a> {
    pub name: &'a str,
    pub steps: Vec<(u64, u64)>,
}
impl<'a> Revision<'a> {
    pub fn parse(rev: &'a str) -> Result<Self> {
        let (name, mut rest) = rev.split_at(rev.find(['~', '^']).unwrap_or(rev.len()));
        let mut steps = Vec::new();
        while !rest.is_empty() {
            let first = rest.starts_with('~');
            rest = rest.strip_prefix(['~', '^']).ok_or_else(|| {
                Error::invalid(format!("{rev} is no revision")).named("unknown-revision")
            })?;
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let n = match digits {
                0 => 1,
                _ => rest[..digits].parse::<u64>().map_err(|_| {
                    Error::invalid(format!("{rev}: expected a parent number"))
                        .named("unknown-revision")
                })?,
            };
            rest = &rest[digits..];
            if n != 0 {
                steps.push(if first { (n, 1) } else { (1, n) });
            }
        }
        Ok(Self { name, steps })
    }
}

impl Repo {
    /// A tag made by an older version can contain `..`. Prefer the exact
    /// name, just as for show. Qualify the endpoints to request a range.
    pub fn revision_range<'a>(&self, word: &'a str) -> Result<Option<RevisionRange<'a>>> {
        let Some(range) = RevisionRange::parse(word) else {
            return Ok(None);
        };
        let name = word.split(['~', '^']).next().unwrap_or_default();
        if name.contains("..") && self.tagged(name)?.is_some() {
            return Ok(None);
        }
        Ok(Some(range))
    }

    /// Like the reflog, ORIG_HEAD is a local recovery aid. Record the tip
    /// only after a successful move. It can outlive the object it names.
    pub(crate) fn original_head(&self, id: Id) {
        let _ = publish(&self.db.join("ORIG_HEAD"), hex(&id).as_bytes());
    }

    pub(crate) fn special_revision(&self, name: &str) -> Result<Option<Id>> {
        let unknown = || Error::invalid(format!("{name} is no revision")).named("unknown-revision");
        if name == "ORIG_HEAD" && self.db.join(name).try_exists()? {
            let raw = read_small(&self.db.join(name))?;
            let id = parse(std::str::from_utf8(&raw).map_err(|_| unknown())?)?;
            self.commit_obj(id).map_err(|_| unknown())?;
            return Ok(Some(id));
        }
        if name == "stash" && !self.state.stash.is_empty() {
            return self.stashed(0).map(Some);
        }
        let Some((before, suffix)) = name.strip_suffix('}').and_then(|s| s.rsplit_once("@{"))
        else {
            return Ok(None);
        };
        if suffix.eq_ignore_ascii_case("u") || suffix.eq_ignore_ascii_case("upstream") {
            let branch = match before {
                "" | "HEAD" | "@" => self.state.head.as_deref().ok_or_else(unknown)?,
                _ => before,
            };
            return self
                .upstream_of(branch)
                .map(|(_, id)| Some(id))
                .ok_or_else(|| {
                    Error::invalid(format!("{branch} has no upstream here")).named("no-upstream")
                });
        }
        if before.is_empty()
            && let Some(number) = suffix.strip_prefix('-')
        {
            let n = number
                .parse::<usize>()
                .ok()
                .and_then(|n| n.checked_sub(1))
                .ok_or_else(unknown)?;
            let (_, id) = self.previous_checkout(n)?.ok_or_else(unknown)?;
            return Ok(Some(id));
        }
        let n = suffix
            .parse::<u64>()
            .ok()
            .filter(|_| !suffix.starts_with('+'))
            .ok_or_else(|| {
                Error::invalid(format!("{name}: expected a number between the braces"))
                    .named("unknown-revision")
            })?;
        match before {
            "stash" => self.stashed(n),
            "" | "HEAD" | "@" => self.reflogged("HEAD", n),
            branch => self.reflogged(branch, n),
        }
        .map(Some)
    }
}
