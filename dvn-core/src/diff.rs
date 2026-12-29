mod align;
mod lines;
mod options;
mod pair;
mod repository;
mod select;
mod source;
mod tables;
mod working;

use crate::{
    Error, Repo, Result,
    buffer::Buffer,
    format::*,
    found::{DiffItem, Items, Sink, Written},
    model::Manifest,
    pack::Store,
    pages,
    recent::Recent,
    rows::Text,
};
use pair::two;
use source::{Origin, PART};
use std::{
    io::Write,
    ops::{ControlFlow, Range},
    path::PathBuf,
    sync::Arc,
};

#[cfg(test)]
pub(crate) use align::gaps;
pub(crate) use align::{Gap, Hashed, Seen, align, alone, rising};
pub use options::{Change, DiffOptions, Outcome};
pub use pair::{diff_files, diff_files_items};
pub(crate) use tables::no_workbook;

/// Two versions of a file, or two files, that differ.
struct Pair<'a> {
    kind: &'static str,
    /// What to call them. A file with versions has one name, the second.
    names: (Option<&'a str>, &'a str),
    ids: (Option<Id>, Option<Id>),
    profiles: (crate::Profile, crate::Profile),
    changes: pages::Changes,
    /// Where they are on the disk, unless they are stored.
    places: (Option<PathBuf>, Option<PathBuf>),
    /// Needed to read content, stored or not.
    store: Option<&'a Store>,
    /// Which side is not held here. Then there are no changes to read.
    not_held: Option<&'static str>,
}

fn offsets(m: &Manifest) -> Vec<u64> {
    let mut v = Vec::with_capacity(m.chunks.len() + 1);
    let mut pos = 0;
    v.push(pos);
    for (_, len) in &m.chunks {
        pos += u64::from(*len);
        v.push(pos)
    }
    v
}
pub(crate) type Span = (Range<u64>, Range<u64>);
// Ranges in file order. Counts stay exact after the retained list reaches its limit.
#[derive(Default)]
struct Edits {
    old: u64,
    new: u64,
    spans: Vec<Span>,
    truncated: bool,
}

impl Edits {
    /// Append edits found separately in the next part of the same range. The part must
    /// have kept one span more than `limit`, because its first may extend the last here.
    fn join(&mut self, part: Edits, limit: usize) {
        let (mut old, mut new) = (part.old, part.new);
        for (x, y) in part.spans {
            old -= x.end - x.start;
            new -= y.end - y.start;
            self.push((x, y), limit);
        }
        self.old += old;
        self.new += new;
        self.truncated |= part.truncated;
    }
    fn push(&mut self, (x, y): Span, limit: usize) {
        self.old += x.end - x.start;
        self.new += y.end - y.start;
        if let Some(last) = self.spans.last_mut()
            && !self.truncated
            && last.0.end == x.start
            && last.1.end == y.start
        {
            last.0.end = x.end;
            last.1.end = y.end;
        } else if self.spans.len() < limit {
            self.spans.push((x, y))
        } else {
            self.truncated = true
        }
    }
}

/// One version of a file, readable by several workers through sides of their own.
pub(crate) struct Source<'a> {
    chunks: &'a [(Id, u32)],
    offsets: Vec<u64>,
    store: &'a Store,
    working: Option<PathBuf>,
    recent: Arc<Recent>,
}
// Random access to one side of a comparison, holding a single validated chunk.
pub(crate) struct Side<'a> {
    chunks: &'a [(Id, u32)],
    offsets: &'a [u64],
    origin: Origin<'a>,
    /// The chunks that are there, by their place in the file.
    held: [Option<(usize, Arc<Buffer>)>; 2],
    recent: &'a Recent,
    /// The slot that was used last.
    last: usize,
    /// Whether both slots are used.
    pair: bool,
}
pub(crate) fn common_suffix(a: &[u8], b: &[u8]) -> usize {
    const STEP: usize = 4096;
    let n = a.len().min(b.len());
    let (a, b) = (&a[a.len() - n..], &b[b.len() - n..]);
    let mut left = n;
    while left >= STEP && a[left - STEP..left] == b[left - STEP..left] {
        left -= STEP;
    }
    while left > 0 && a[left - 1] == b[left - 1] {
        left -= 1;
    }
    n - left
}
// Compare equal-length ranges, skipping chunk pairs that share an ID and position.
fn compare(
    old: &mut Side<'_>,
    new: &mut Side<'_>,
    (mut x, mut y): Span,
    mut differs: impl FnMut(Span) -> bool,
) -> Result<()> {
    while x.start < x.end {
        let (i, j) = (old.index(x.start), new.index(y.start));
        if old.chunks[i] == new.chunks[j] && x.start - old.offsets[i] == y.start - new.offsets[j] {
            let n = (old.offsets[i + 1] - x.start).min(x.end - x.start);
            x.start += n;
            y.start += n;
            continue;
        }
        let a = old.after(x.start, x.end)?;
        let b = new.after(y.start, y.end)?;
        let n = a.len().min(b.len());
        let (p, q) = (x.start, y.start);
        if !crate::compare::AUTO.runs(&a[..n], &b[..n], |r| {
            let (start, end) = (r.start as u64, r.end as u64);
            differs((p + start..p + end, q + start..q + end))
        }) {
            return Ok(());
        }
        x.start += n as u64;
        y.start += n as u64;
    }
    Ok(())
}
// Trim shared bytes from both ends of an unmatched region. Equal lengths left over are
// compared in place. Unequal lengths stay one delete/insert pair.
fn refine(
    old: &mut Side<'_>,
    new: &mut Side<'_>,
    (mut x, mut y): Span,
    edits: &mut Edits,
    limit: usize,
) -> Result<()> {
    if x.end - x.start == y.end - y.start {
        return compare(old, new, (x, y), |span| {
            edits.push(span, limit);
            true
        });
    }
    let common = (x.end - x.start).min(y.end - y.start);
    let mut prefix = common;
    let origin = x.start;
    compare(
        old,
        new,
        (x.start..x.start + common, y.start..y.start + common),
        |(at, _)| {
            prefix = at.start - origin;
            false
        },
    )?;
    x.start += prefix;
    y.start += prefix;
    while !x.is_empty() && !y.is_empty() {
        let a = old.before(x.end, x.start)?;
        let b = new.before(y.end, y.start)?;
        let n = common_suffix(a, b);
        let whole = n == a.len().min(b.len());
        x.end -= n as u64;
        y.end -= n as u64;
        if !whole {
            break;
        }
    }
    edits.push((x, y), limit);
    Ok(())
}

/// Refine every range on several workers. Ranges of equal length are split further, and
/// the result is the same as going through them in order.
fn refine_all(
    limits: (usize, usize),
    old: &Source<'_>,
    new: &Source<'_>,
    ranges: &[Span],
    limit: usize,
) -> Result<Edits> {
    let mut edits = Edits::default();
    let kept = limit.saturating_add(1);
    crate::parallel::ordered(
        limits,
        // While one side reads a chunk, the other one holds its own.
        |(x, y): &Span| {
            let longest = old.longest(x).max(new.longest(y));
            old.store.cost(longest) + crate::buffer::footprint(longest)
        },
        |span: Span| {
            let mut part = Edits::default();
            refine(&mut old.side()?, &mut new.side()?, span, &mut part, kept)?;
            Ok(part)
        },
        |part| {
            edits.join(part, limit);
            Ok(())
        },
        |push| {
            for (x, y) in ranges {
                let size = x.end - x.start;
                if size != y.end - y.start {
                    push((x.clone(), y.clone()))?;
                    continue;
                }
                for at in (0..size).step_by(PART as usize) {
                    let n = PART.min(size - at);
                    let (p, q) = (x.start + at, y.start + at);
                    push((p..p + n, q..q + n))?;
                }
            }
            Ok(())
        },
    )?;
    Ok(edits)
}

impl Repo {
    /// The error for a path that a revision does not have.
    pub(crate) fn no_file(&self, rev: &str, path: &str) -> Error {
        let rev = match rev {
            crate::index::INDEX => "the index",
            crate::index::HEAD => "HEAD",
            crate::merge::BASE => "the base",
            crate::merge::OURS => "ours",
            crate::merge::THEIRS => "theirs",
            rev => rev,
        };
        let e = Error::invalid(format!("{rev} has no file {path}"))
            .named("unknown-path")
            .about(path);
        match self.log(Some(0), &[path.to_string()]) {
            Ok(_) => e.next(
                "find its commits",
                format!("dvn log -- {}", crate::word(path)),
            ),
            Err(_) => e.next("list the files", "dvn status --json"),
        }
    }
    /// Compare two committed files, each given by a revision and a path.
    pub fn diff_between(
        &self,
        old: (&str, &str),
        new: (&str, &str),
        opts: &DiffOptions,
        out: impl Write,
    ) -> Result<Outcome> {
        self.between(old, new, opts, &mut Written(out))
    }
    /// The same as data, as from [`diff_files_items`].
    pub fn diff_between_items(
        &self,
        old: (&str, &str),
        new: (&str, &str),
        opts: &DiffOptions,
        each: impl FnMut(DiffItem) -> ControlFlow<()>,
    ) -> Result<Outcome> {
        self.between(old, new, &opts.items()?, &mut Items(each))
    }
    fn between(
        &self,
        old: (&str, &str),
        new: (&str, &str),
        opts: &DiffOptions,
        out: &mut dyn Sink<DiffItem>,
    ) -> Result<Outcome> {
        opts.check()?;
        let read = |(rev, path): (&str, &str)| {
            let file = self.file_in(rev, path)?;
            Ok::<_, Error>(((self.manifest(file)?, file), format!("{rev}:{path}")))
        };
        let ((a, was), (b, now)) = (read(old)?, read(new)?);
        let (names, limits) = ((&was[..], &now[..]), self.shares().both());
        two(
            names,
            (a, b),
            (None, None),
            &self.store()?,
            opts,
            limits,
            out,
        )
    }
    /// Compare the working files with the last commit, or with the lock if there is one, or
    /// with one revision, or compare two revisions.
    pub fn diff(
        &self,
        revs: &[String],
        selected: &[String],
        opts: &DiffOptions,
        out: impl Write,
    ) -> Result<Outcome> {
        self.differences(revs, selected, opts, &mut Written(out))
    }
    /// The same as data, one file and then its rows after another. The options for how it
    /// is written are left aside. Break ends the work with an error of the kind `Cancelled`.
    pub fn diff_items(
        &self,
        revs: &[String],
        selected: &[String],
        opts: &DiffOptions,
        each: impl FnMut(DiffItem) -> ControlFlow<()>,
    ) -> Result<Outcome> {
        self.differences(revs, selected, &opts.items()?, &mut Items(each))
    }
}

#[cfg(test)]
mod tests;
