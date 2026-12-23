use crate::{
    Error, Limits, Profile, Repo, Result, bad,
    buffer::Buffer,
    format::*,
    guide::{self, Notes},
    model::Manifest,
    pack::Store,
    pages, paths,
    rows::{self, Form, Job, Tally, Text, Walk, group},
    scan,
    table::{
        self,
        packed::{self, Laid, Packed},
        show::{BOLD, GREEN, Look, RED},
    },
};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

pub struct DiffOptions {
    /// One line for each file, from what the repository records about it. No content is
    /// read.
    pub stat: bool,
    pub regions: bool,
    pub bytes: bool,
    pub json: bool,
    /// Count the rows before each row shown, however much of the file that reads.
    pub numbers: bool,
    pub limit: usize,
    /// Characters that a line of the table of rows may take.
    pub width: usize,
    /// Whether that view is coloured, with the codes that terminals know.
    pub color: bool,
}
impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            stat: false,
            regions: false,
            bytes: false,
            json: false,
            numbers: false,
            limit: 100,
            width: 120,
            color: false,
        }
    }
}
impl DiffOptions {
    /// Whether the rows that differ are shown, and none of the other views.
    pub fn plain(&self) -> bool {
        !(self.stat || self.regions || self.bytes || self.json)
    }
}
/// Rows are numbered without being asked if that reads no more than this much of a file.
const NUMBERED: u64 = 1 << 30;
fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}
pub(crate) type Gap = (Range<usize>, Range<usize>);
fn gap<T: PartialEq>(
    a: &[T],
    b: &[T],
    mut x: Range<usize>,
    mut y: Range<usize>,
    gaps: &mut Vec<Gap>,
) {
    while !x.is_empty() && !y.is_empty() && a[x.start] == b[y.start] {
        x.start += 1;
        y.start += 1
    }
    while !x.is_empty() && !y.is_empty() && a[x.end - 1] == b[y.end - 1] {
        x.end -= 1;
        y.end -= 1
    }
    if !x.is_empty() || !y.is_empty() {
        gaps.push((x, y))
    }
}
// Patience alignment: items that both sides hold once, in monotone order, with equal runs
// extended in each gap. The items are chunks of two versions, or lines of two windows.
pub(crate) fn gaps<T: Copy + Ord>(a: &[T], b: &[T]) -> Vec<Gap> {
    align(a, b, |_| 1_000_000)
}
/// Sort pairs of places, and keep the longest list that is in order on both sides.
pub(crate) fn rising<T: Copy + Ord>(pairs: &mut Vec<(T, T)>) {
    pairs.sort_unstable();
    let mut tails: Vec<usize> = Vec::new();
    let mut prev = vec![None; pairs.len()];
    for (i, &(_, j)) in pairs.iter().enumerate() {
        let k = tails.partition_point(|&t| pairs[t].1 < j);
        if k > 0 {
            prev[i] = Some(tails[k - 1])
        }
        if k == tails.len() {
            tails.push(i)
        } else {
            tails[k] = i
        }
    }
    let mut kept = Vec::with_capacity(tails.len());
    let mut at = tails.last().copied();
    while let Some(i) = at {
        kept.push(pairs[i]);
        at = prev[i]
    }
    kept.reverse();
    *pairs = kept
}
/// Like `gaps`, where `work` bounds the search in a gap by the number of its items.
pub(crate) fn align<T: Copy + Ord>(a: &[T], b: &[T], work: impl Fn(usize) -> usize) -> Vec<Gap> {
    let mut outer = Vec::new();
    gap(a, b, 0..a.len(), 0..b.len(), &mut outer);
    let Some((x, y)) = outer.pop() else {
        return outer;
    };
    let mut seen: Vec<_> = x.clone().map(|i| (a[i], false, i)).collect();
    seen.extend(y.clone().map(|j| (b[j], true, j)));
    seen.sort_unstable();
    let mut pairs = Vec::new();
    // Items that the other side holds as well, once or more often.
    let (mut left, mut right) = (vec![false; x.len()], vec![false; y.len()]);
    for run in seen.chunk_by(|left, right| left.0 == right.0) {
        if let [(_, false, i), (_, true, j)] = run {
            pairs.push((*i, *j))
        }
        // The old side sorts first within a run.
        if !run[0].1 && run[run.len() - 1].1 {
            for &(_, new, n) in run {
                if new {
                    right[n - y.start] = true
                } else {
                    left[n - x.start] = true
                }
            }
        }
    }
    drop(seen);
    rising(&mut pairs);
    let (mut i, mut j) = (x.start, y.start);
    for (ai, bj) in pairs {
        gap(a, b, i..ai, j..bj, &mut outer);
        i = ai + 1;
        j = bj + 1;
    }
    gap(a, b, i..x.end, j..y.end, &mut outer);
    outer
        .into_iter()
        .flat_map(|(u, v)| {
            // A gap whose sides share no item has nothing to refine.
            let shares =
                u.clone().any(|i| left[i - x.start]) && v.clone().any(|j| right[j - y.start]);
            let most = work(u.len() + v.len());
            shares
                .then(|| myers(a, b, u.clone(), v.clone(), most))
                .flatten()
                .unwrap_or_else(|| vec![(u, v)])
        })
        .collect()
}
// Refine gaps containing repeated items. Each frontier stores only d+1
// diagonals; backtracking uses the same predecessor rule as the forward search.
fn myers<T: PartialEq>(
    a: &[T],
    b: &[T],
    x: Range<usize>,
    y: Range<usize>,
    work: usize,
) -> Option<Vec<Gap>> {
    if x.is_empty() || y.is_empty() {
        return Some(vec![(x, y)]);
    }
    let (n, m) = (x.len(), y.len());
    let mut remaining = work;
    let mut trace = Vec::<Vec<usize>>::new();
    for d in 0..=n.checked_add(m)? {
        remaining = remaining.checked_sub(d + 1)?;
        let mut next = Vec::with_capacity(d + 1);
        for j in 0..=d {
            let from_delete =
                d != 0 && j != 0 && (j == d || trace[d - 1][j - 1] >= trace[d - 1][j]);
            let mut i = if d == 0 {
                0
            } else if from_delete {
                trace[d - 1][j - 1] + 1
            } else {
                trace[d - 1][j]
            };
            let mut k = (i + d - j) - j;
            while i < n && k < m && a[x.start + i] == b[y.start + k] {
                remaining = remaining.checked_sub(1)?;
                i += 1;
                k += 1
            }
            next.push(i);
            if i == n && k == m {
                let mut matches = Vec::new();
                let mut slot = j;
                for depth in (1..=d).rev() {
                    let prev = &trace[depth - 1];
                    let delete = slot != 0 && (slot == depth || prev[slot - 1] >= prev[slot]);
                    if delete {
                        slot -= 1
                    }
                    let old = prev[slot];
                    let new = old + depth - 1 - 2 * slot;
                    while i > old + usize::from(delete) && k > new + usize::from(!delete) {
                        i -= 1;
                        k -= 1;
                        matches.push((i, k));
                    }
                    i = old;
                    k = new;
                }
                while i > 0 && k > 0 {
                    i -= 1;
                    k -= 1;
                    matches.push((i, k))
                }
                let mut gaps = Vec::new();
                let (mut old, mut new) = (0, 0);
                for (i, k) in matches.into_iter().rev() {
                    if old != i || new != k {
                        gaps.push((x.start + old..x.start + i, y.start + new..y.start + k))
                    }
                    old = i + 1;
                    new = k + 1;
                }
                if old != n || new != m {
                    gaps.push((x.start + old..x.end, y.start + new..y.end))
                }
                return Some(gaps);
            }
        }
        trace.push(next)
    }
    None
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
enum Origin<'a> {
    Stored(&'a Store),
    Working(File),
}
/// One version of a file, readable by several workers through sides of their own.
struct Source<'a> {
    chunks: &'a [(Id, u32)],
    offsets: Vec<u64>,
    store: &'a Store,
    working: Option<PathBuf>,
}
impl<'a> Source<'a> {
    fn new(m: &'a Manifest, store: &'a Store, working: Option<PathBuf>) -> Self {
        Self {
            chunks: &m.chunks,
            offsets: offsets(m),
            store,
            working,
        }
    }
    /// Length of the longest chunk that reaches into this range.
    fn longest(&self, range: &Range<u64>) -> usize {
        if range.is_empty() {
            return 0;
        }
        let first = self.offsets.partition_point(|&at| at <= range.start) - 1;
        let end = self.offsets.partition_point(|&at| at < range.end);
        let chunks = self.chunks.get(first..end).unwrap_or(&[]);
        chunks.iter().map(|c| c.1).max().unwrap_or(0) as usize
    }
    fn side(&self) -> Result<Side<'_>> {
        Ok(Side {
            chunks: self.chunks,
            offsets: &self.offsets,
            origin: match &self.working {
                Some(path) => Origin::Working(File::open(path)?),
                None => Origin::Stored(self.store),
            },
            held: [None; 2],
            bytes: Default::default(),
            last: 0,
            pair: false,
        })
    }
}
/// Bytes that one worker compares at a time.
const PART: u64 = 4 << 20;
// Random access to one side of a comparison, holding a single validated chunk.
struct Side<'a> {
    chunks: &'a [(Id, u32)],
    offsets: &'a [u64],
    origin: Origin<'a>,
    held: [Option<usize>; 2],
    bytes: [Buffer; 2],
    /// The slot that was used last.
    last: usize,
    /// Whether both slots are used.
    pair: bool,
}
impl<'a> Side<'a> {
    /// Hold two chunks, for a reader that goes back and forth across a boundary.
    fn pair(mut self) -> Self {
        self.pair = true;
        self
    }
    fn index(&self, at: u64) -> usize {
        self.offsets.partition_point(|&start| start <= at) - 1
    }
    fn load(&mut self, n: usize) -> Result<&[u8]> {
        let slot = match self.held.iter().position(|held| *held == Some(n)) {
            Some(slot) => slot,
            None => {
                let slot = if self.pair { 1 - self.last } else { 0 };
                // Give the old chunk back before the next one needs memory.
                self.held[slot] = None;
                self.bytes[slot] = Buffer::default();
                let (key, len) = self.chunks[n];
                match &mut self.origin {
                    Origin::Stored(store) => self.bytes[slot] = store.read(key, len)?,
                    Origin::Working(file) => {
                        self.bytes[slot] = Buffer::new(len as usize);
                        file.seek(SeekFrom::Start(self.offsets[n]))?;
                        file.read_exact(&mut self.bytes[slot])?;
                        if id(b'B', &self.bytes[slot]) != key {
                            return Err(Error::conflict("working file changed during diff"));
                        }
                    }
                }
                self.held[slot] = Some(n);
                slot
            }
        };
        self.last = slot;
        Ok(&self.bytes[slot])
    }
    // Bytes from `at` to the end of its chunk or of the range.
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        let n = self.index(at);
        let start = self.offsets[n];
        let stop = self.offsets[n + 1].min(end);
        Ok(&self.load(n)?[(at - start) as usize..(stop - start) as usize])
    }
    // Bytes before `at` back to the start of their chunk or of the range.
    fn before(&mut self, at: u64, begin: u64) -> Result<&[u8]> {
        let n = self.index(at - 1);
        let start = self.offsets[n];
        let from = start.max(begin);
        Ok(&self.load(n)?[(from - start) as usize..(at - start) as usize])
    }
}
impl Text for Side<'_> {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        Side::after(self, at, end)
    }
    fn before(&mut self, at: u64, begin: u64) -> Result<&[u8]> {
        Side::before(self, at, begin)
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        let n = self.index(at);
        (
            self.chunks[n].0,
            at - self.offsets[n],
            self.offsets[n + 1] - at,
        )
    }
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
fn size(source: &Source<'_>) -> u64 {
    *source.offsets.last().unwrap()
}
/// Formats of tables that are no text.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Known {
    Sas,
    Stata,
    Parquet,
}
/// What the first bytes of a file say it is.
fn known(head: &[u8]) -> Option<Known> {
    if head.starts_with(b"\0\0\0\0\0\0\0\0\0\0\0\0\xc2\xea\x81\x60") {
        Some(Known::Sas)
    } else if head.starts_with(b"<stata_dta>") || matches!(head, [114 | 115, 1 | 2, 1, ..]) {
        Some(Known::Stata)
    } else if head.starts_with(b"PAR1") {
        Some(Known::Parquet)
    } else {
        None
    }
}
/// Bytes that the comparison of two such tables holds at a time, besides the chunks. It is
/// the same under every memory limit, because the rows that pair may depend on it.
const TABLE: usize = 16 << 20;
/// What became of the attempt to compare two versions as tables that are no text.
enum Table {
    /// What belongs on the line of the file, and what follows below it.
    Told(String, Vec<u8>),
    /// Why they cannot be compared.
    Refused(String),
    /// They are no such tables, or not both.
    Other,
}
/// Describe two versions of a table that is no text. `now` reads the new version.
fn table_of<'a>(
    old: &'a Source<'_>,
    new: &'a Source<'_>,
    now: &mut Side<'a>,
    ranges: &[Span],
    (limit, look): (usize, &Look),
    (limits, most): ((usize, usize), u64),
) -> Result<Table> {
    if size(old) == 0 || size(new) == 0 {
        return Ok(Table::Other);
    }
    let Some(format) = known(Side::after(now, 0, size(new))?) else {
        return Ok(Table::Other);
    };
    let mut was = old.side()?.pair();
    let parquet = format == Known::Parquet;
    match known(Side::after(&mut was, 0, size(old))?) {
        Some(other) if parquet == (other == Known::Parquet) => {}
        _ => return Ok(Table::Other),
    }
    let mut below = Vec::new();
    if parquet {
        // Every worker reads for itself.
        let open = |which: bool| Ok(if which { new } else { old }.side()?.pair());
        let (sizes, room) = ((size(old), size(new)), (limits, TABLE));
        let told = table::parquet::describe(sizes, &open, (limit, look), room, &mut below)?;
        return Ok(match told {
            Some(line) => Table::Told(line, below),
            None => Table::Refused("a Parquet footer cannot be read".into()),
        });
    }
    let read = |side: &mut Side<'_>, size, which| {
        let layout = layout(side, size)?;
        Ok::<_, Error>(layout.map_err(|why| format!("no table that diff can read: {which}: {why}")))
    };
    let (a, b) = match (
        read(&mut was, size(old), "old version")?,
        read(now, size(new), "new version")?,
    ) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(why), _) | (_, Err(why)) => return Ok(Table::Refused(why)),
    };
    let (left, right) = (old, new);
    let (old, new) = ((&a, &mut was), (&b, now));
    let count = |which: bool, packed: &Packed, pages: &[Range<u64>]| {
        page_rows(limits, if which { right } else { left }, packed, pages)
    };
    let open = |which: bool| Ok(if which { right } else { left }.side()?.pair());
    // Two chunks of each version.
    let cost = |(x, y): &Span| {
        let longest = left.longest(x).max(right.longest(y));
        2 * (left.store.cost(longest) + crate::buffer::footprint(longest))
    };
    let readers = table::diff::Readers {
        limits,
        open: &open,
        cost: &cost,
    };
    let room = (TABLE, most, Some(&readers));
    let told = packed::describe(old, new, ranges, (limit, look), room, &count, &mut below)?;
    Ok(match told {
        Ok(line) => Table::Told(line, below),
        Err(why) => Table::Refused(format!("rows are not compared: {why}")),
    })
}
/// The layout of a table, or why there is none. That the file cannot be read, or that it
/// changed, is an error and no reason.
fn layout(side: &mut Side<'_>, size: u64) -> Result<table::diff::Answer<Laid>> {
    let mut failed = None;
    let layout = Laid::open(size, |into, at| {
        let mut filled = 0;
        while filled < into.len() {
            let at = at + filled as u64;
            match Side::after(side, at, size) {
                Ok(part) => {
                    let n = part.len().min(into.len() - filled);
                    into[filled..filled + n].copy_from_slice(&part[..n]);
                    filled += n
                }
                Err(error) => {
                    failed = Some(error);
                    return Err(bad("the table cannot be read"));
                }
            }
        }
        Ok(())
    });
    match failed {
        Some(error) => Err(error),
        None => Ok(layout),
    }
}
/// Rows on each of these stretches of pages of a compressed table. None if there is a page
/// that is not understood.
fn page_rows(
    limits: (usize, usize),
    source: &Source<'_>,
    packed: &Packed,
    pages: &[Range<u64>],
) -> Result<Option<Vec<u64>>> {
    let mut counts = Some(Vec::with_capacity(pages.len()));
    // Stretches that share a chunk go to one worker, up to the size of its part.
    let mut parts = Vec::new();
    let (mut from, mut size) = (0, 0);
    for (n, stretch) in pages.iter().enumerate() {
        let bytes = packed.bytes(stretch);
        size += bytes.end - bytes.start;
        if size >= PART || n + 1 == pages.len() {
            parts.push(from..n + 1);
            (from, size) = (n + 1, 0)
        }
    }
    crate::parallel::ordered(
        limits,
        |part: &Range<usize>| {
            let stretches = pages[part.clone()].iter();
            let longest = stretches.map(|pages| source.longest(&packed.bytes(pages)));
            let longest = longest.max().unwrap_or(0);
            source.store.cost(longest) + crate::buffer::footprint(longest)
        },
        |part: Range<usize>| {
            let mut side = source.side()?;
            let stretches = pages[part].iter();
            stretches
                .map(|pages| packed.count(&mut side, pages.clone()))
                .collect::<Result<Option<Vec<_>>>>()
        },
        |part: Option<Vec<u64>>| {
            counts = counts.take().zip(part).map(|(mut counts, part)| {
                counts.extend(part);
                counts
            });
            Ok(())
        },
        |push| parts.into_iter().try_for_each(push),
    )?;
    Ok(counts)
}
/// The rows that differ in one file, or None if the file is not lines of text. `ranges` are
/// the places where its chunks differ. `now` reads the new version.
fn rows_of(
    limits: (usize, usize),
    old: &Source<'_>,
    new: &Source<'_>,
    mut now: Side<'_>,
    ranges: &[Span],
    limit: usize,
) -> Result<Option<(Tally, Form)>> {
    let frame = &rows::FRAME;
    // The first two lines tell how the fields of a row are separated and what they are
    // called.
    let first = |side: &mut Side<'_>, size: u64| -> Result<Vec<u8>> {
        let mut lines = Vec::new();
        let most = size.min(frame.most as u64);
        let mut ends = 0;
        while (lines.len() as u64) < most && ends < 2 {
            let part = Side::after(side, lines.len() as u64, most)?;
            let mut taken = part.len();
            for (n, _) in part.iter().enumerate().filter(|(_, b)| **b == b'\n') {
                ends += 1;
                if ends == 2 {
                    taken = n + 1;
                    break;
                }
            }
            lines.extend_from_slice(&part[..taken]);
        }
        Ok(lines)
    };
    let start = first(&mut now, size(new))?;
    drop(now);
    // They are the same in both versions unless those differ from the start.
    let before = match ranges.first() {
        Some((x, _)) if x.start == 0 || x.start < start.len() as u64 => {
            first(&mut old.side()?, size(old))?
        }
        _ => start.clone(),
    };
    let form = Form::read(&before, &start);
    // Bytes of the line that names the columns.
    let head = |start: &[u8]| match start.iter().position(|&b| b == b'\n') {
        Some(end) if !form.names.0.is_empty() => end as u64 + 1,
        _ => 0,
    };
    let (was_head, now_head) = (head(&before), head(&start));
    // A zero byte where the versions first differ: this is no text, and nothing else of
    // the file needs to be read to know it.
    if let Some((x, y)) = ranges.first() {
        let (source, range) = if y.is_empty() { (old, x) } else { (new, y) };
        if !range.is_empty() {
            let mut side = source.side()?;
            let bytes = Side::after(&mut side, range.start, range.end)?;
            if bytes[..bytes.len().min(64 << 10)].contains(&0) {
                return Ok(None);
            }
        }
    }
    let sizes = (size(old), size(new));
    if let Some(shared) = &form.shared {
        // After columns were only renamed, all else is often the same.
        let (x, y) = (was_head..sizes.0, now_head..sizes.1);
        let len = x.end - x.start;
        if shared.still
            && !form.open()
            && len == y.end - y.start
            && rows::lead(&mut old.side()?.pair(), &mut new.side()?.pair(), x, y)? == len
        {
            return Ok(Some((Tally::default(), form)));
        }
        // Equal chunks may hold other values where columns moved, and quotes anywhere in
        // the file tell whether lines are rows. So every line is compared.
        let whole = [(0..sizes.0, 0..sizes.1)];
        match lines_of(limits, old, new, &whole, &form, limit)? {
            (Walk::Done, mut tally) => {
                settle(&mut tally, sizes, (was_head, now_head));
                return Ok(Some((tally, form)));
            }
            (Walk::Open, _) => {}
            _ => return Ok(None),
        }
    }
    let form = match form.shared {
        Some(_) => form.quoted(),
        None => form,
    };
    match lines_of(limits, old, new, ranges, &form, limit)? {
        (Walk::Done, mut tally) => {
            settle(&mut tally, sizes, (was_head, now_head));
            Ok(Some((tally, form)))
        }
        _ => Ok(None),
    }
}
/// Tell whether these are all rows of files of these sizes, whose first lines take so many
/// bytes if they hold names.
fn settle(tally: &mut Tally, sizes: (u64, u64), heads: (u64, u64)) {
    let rows = (sizes.0 - tally.bytes.0, sizes.1 - tally.bytes.1);
    tally.all = rows == heads;
    tally.condense()
}
/// The lines that differ within these ranges, and how the comparison ended. The lines count
/// only if it was done.
fn lines_of(
    limits: (usize, usize),
    old: &Source<'_>,
    new: &Source<'_>,
    ranges: &[Span],
    form: &Form,
    limit: usize,
) -> Result<(Walk, Tally)> {
    let frame = &rows::FRAME;
    let (comma, shared) = (form.comma, form.shared.as_ref());
    // Each range is widened to whole lines by the worker that compares it. Where a line
    // reaches from one range into the next, all of them are widened beforehand instead.
    for settled in [false, true] {
        let ranges = match settled {
            true => match rows::settle(&mut old.side()?, ranges, size(old), frame)? {
                Some(spans) => spans,
                None => return Ok((Walk::NotText, Tally::default())),
            },
            false => ranges.to_vec(),
        };
        // The first job, in the order of the file, that did not end well decides. Jobs
        // after it are skipped, so the answer never depends on which worker was first.
        let first = AtomicU64::new(u64::MAX);
        let mut verdict = Walk::Done;
        let mut tally = Tally::default();
        // Parts that are known, the range that is planned after them, and jobs so far.
        let (mut parts, mut next, mut n) = (Vec::new(), 0, 0);
        let mut by = Vec::new();
        loop {
            let mut lost = None;
            crate::parallel::ordered(
                limits,
                |(_, ((x, y), _)): &(u64, Job)| {
                    // A range is widened to whole lines, into the chunks next to it.
                    let wide = |r: &Range<u64>| r.start.saturating_sub(1)..r.end + 1;
                    let longest = old.longest(&wide(x)).max(new.longest(&wide(y)));
                    // Two chunks of each side, and two windows with what is noted about
                    // their lines.
                    let windows =
                        ((x.end - x.start + y.end - y.start) as usize).min(2 * frame.most);
                    // Only where both sides are longer than a window, all of them may be searched.
                    let least = (x.end - x.start).min(y.end - y.start);
                    let search = if least > frame.most as u64 {
                        guide::MEMORY
                    } else {
                        0
                    };
                    // The shared columns of each line are held once more.
                    let copies = if shared.is_some() { 3 } else { 2 };
                    2 * (old.store.cost(longest) + crate::buffer::footprint(longest))
                        + copies * windows
                        + search
                },
                |(n, job): (u64, Job)| {
                    let mut part = Tally::default();
                    if n > first.load(Relaxed) {
                        return Ok((part, Walk::Done));
                    }
                    let (mut a, mut b) = (old.side()?.pair(), new.side()?.pair());
                    let mut take = |row: rows::Row<'_>| part.take(row, form, limit);
                    let end =
                        rows::walk(&mut a, &mut b, job, comma, shared, (frame, &by), &mut take)?;
                    if end != Walk::Done {
                        first.fetch_min(n, Relaxed);
                    }
                    Ok((part, end))
                },
                |(part, end)| {
                    if verdict == Walk::Done {
                        match end {
                            Walk::Done => tally.join(part, limit),
                            end => verdict = end,
                        }
                    }
                    Ok(())
                },
                |push| {
                    // Long ranges are cut into parts, which are compared side by side.
                    let (mut a, mut b) = (old.side()?.pair(), new.side()?.pair());
                    let mut push = |job| {
                        if first.load(Relaxed) != u64::MAX {
                            return Ok(());
                        }
                        n += 1;
                        push((n - 1, job))
                    };
                    parts.drain(..).try_for_each(&mut push)?;
                    let ranges = (&ranges[..], next, size(old));
                    lost = rows::plan(&mut a, &mut b, ranges, settled, comma, shared, frame, push)?;
                    Ok(())
                },
            )?;
            // Where the versions lost each other, both are searched for equal rows.
            match lost {
                Some((after, job)) if verdict == Walk::Done => {
                    let (cuts, known) = guide(limits, old, new, &job, form)?;
                    if !known.is_empty() {
                        by = known
                    }
                    parts = rows::guided(job, cuts).collect();
                    next = after
                }
                _ => break,
            }
        }
        match verdict {
            Walk::Stuck => {}
            end => return Ok((end, tally)),
        }
    }
    // Ranges of whole lines cannot be stuck.
    Ok((Walk::NotText, Tally::default()))
}
/// Places in a long range where rows of both versions belong together.
fn guide(
    limits: (usize, usize),
    old: &Source<'_>,
    new: &Source<'_>,
    job: &Job,
    form: &Form,
) -> Result<guide::Cuts> {
    /// Bytes that one worker reads at a time.
    const PIECE: u64 = 4 << 20;
    let frame = &rows::FRAME;
    let ((x, y), _) = job;
    let columns = (form.comma, form.shared.as_ref());
    let read = rows::reading(&mut old.side()?, &mut new.side()?, job, columns, frame)?;
    guide::cuts((x, y), read.0.width(), rows::steps(frame), |ask| {
        let mut notes = (Notes::new(ask), Notes::new(ask));
        let side = |second: bool| {
            if second {
                (new, &read.1)
            } else {
                (old, &read.0)
            }
        };
        crate::parallel::ordered(
            limits,
            |(second, piece): &(bool, rows::Piece)| {
                let source = side(*second).0;
                let longest = source.longest(&piece.reach());
                2 * (source.store.cost(longest) + crate::buffer::footprint(longest)) + ask.cost()
            },
            |(second, piece): (bool, rows::Piece)| {
                let (source, reading) = side(second);
                let found = rows::note(&mut source.side()?.pair(), &piece, reading, ask, frame)?;
                Ok((second, found))
            },
            |(second, found)| {
                if second { &mut notes.1 } else { &mut notes.0 }.join(found);
                Ok(())
            },
            |push| {
                for (second, range) in [(false, x), (true, y)] {
                    for piece in rows::pieces(range, rows::starts(job), PIECE) {
                        push((second, piece))?
                    }
                }
                Ok(())
            },
        )?;
        Ok(notes)
    })
}
/// Line breaks before each of the places, which ascend.
fn breaks(limits: (usize, usize), source: &Source<'_>, places: &[u64]) -> Result<Vec<u64>> {
    let mut counts = Vec::with_capacity(places.len());
    counts.resize(places.partition_point(|&p| p == 0), 0);
    let end = places.last().copied().unwrap_or(0);
    let mut before = 0;
    crate::parallel::ordered(
        limits,
        |range: &Range<u64>| {
            let longest = source.longest(range);
            source.store.cost(longest) + crate::buffer::footprint(longest)
        },
        |range: Range<u64>| {
            let mut side = source.side()?;
            let (mut at, mut found) = (range.start, 0);
            let mut count = |to: u64| -> Result<u64> {
                while at < to {
                    let bytes = Side::after(&mut side, at, to)?;
                    found += bytes.iter().filter(|&&b| b == b'\n').count() as u64;
                    at += bytes.len() as u64;
                }
                Ok(found)
            };
            let inside = places.partition_point(|&p| p <= range.start)
                ..places.partition_point(|&p| p <= range.end);
            let at_places = places[inside]
                .iter()
                .map(|&place| count(place))
                .collect::<Result<Vec<_>>>()?;
            Ok((at_places, count(range.end)?))
        },
        |(at_places, all): (Vec<u64>, u64)| {
            counts.extend(at_places.into_iter().map(|n| before + n));
            before += all;
            Ok(())
        },
        |push| {
            (0..end)
                .step_by(PART as usize)
                .try_for_each(|at| push(at..end.min(at + PART)))
        },
    )?;
    Ok(counts)
}
/// Two versions of a file, or two files, that differ.
struct Pair<'a> {
    kind: &'static str,
    /// What to call them. A file with versions has one name, the second.
    names: (Option<&'a str>, &'a str),
    changes: pages::Changes,
    /// Where they are on the disk, unless they are stored.
    places: (Option<PathBuf>, Option<PathBuf>),
    /// Needed to read content, stored or not.
    store: Option<&'a Store>,
}
impl Pair<'_> {
    fn label(&self, show: impl Fn(&str) -> String) -> String {
        match self.names {
            (Some(old), new) => format!("{} -> {}", show(old), show(new)),
            (None, name) => show(name),
        }
    }
    /// The ranges without an equal chunk on the other side, and the new chunks in them.
    fn unmatched(&self) -> (Vec<Span>, BTreeSet<Id>) {
        let mut ranges = Vec::new();
        let mut ids = BTreeSet::new();
        for pages::Region { start, old, new } in &self.changes.regions {
            let (old_offsets, new_offsets) = (offsets(old), offsets(new));
            for (x, y) in gaps(&old.chunks, &new.chunks) {
                ids.extend(new.chunks[y.clone()].iter().map(|(i, _)| *i));
                ranges.push((
                    start + old_offsets[x.start]..start + old_offsets[x.end],
                    start + new_offsets[y.start]..start + new_offsets[y.end],
                ))
            }
        }
        (ranges, ids)
    }
    fn sources(&self) -> (Source<'_>, Source<'_>) {
        let store = self.store.expect("content is only read with a store");
        let pages::Region { old, new, .. } = &self.changes.regions[0];
        (
            Source::new(old, store, self.places.0.clone()),
            Source::new(new, store, self.places.1.clone()),
        )
    }
    /// The rows that differ, for a person.
    fn table(
        &self,
        mut out: &mut dyn Write,
        ranges: &[Span],
        opts: &DiffOptions,
        limits: (usize, usize),
    ) -> Result<()> {
        let (old_size, new_size) = (self.changes.old_size, self.changes.new_size);
        let old_un: u64 = ranges.iter().map(|(x, _)| x.end - x.start).sum();
        let new_un: u64 = ranges.iter().map(|(_, y)| y.end - y.start).sum();
        let (left, right) = self.sources();
        let sizes = format!("{} -> {} bytes", group(old_size), group(new_size));
        let look = Look {
            width: opts.width,
            color: opts.color,
        };
        let path = self.label(|name| rows::show(name.as_bytes(), usize::MAX));
        let title = |out: &mut dyn Write, what: &str| {
            let style = match self.kind {
                "added" => GREEN.bold(),
                "removed" => RED.bold(),
                _ => BOLD,
            };
            let line = look.paint(style, &format!("{}\t{path}\t{what}", self.kind));
            writeln!(out, "{line}")
        };
        let mut found = None;
        let mut why = "not lines of text".to_string();
        if self.kind == "modified" {
            let mut now = right.side()?.pair();
            let most = if opts.numbers { u64::MAX } else { NUMBERED };
            let room = (limits, most);
            let show = (opts.limit, &look);
            match table_of(&left, &right, &mut now, ranges, show, room)? {
                Table::Told(line, below) => {
                    title(out, &format!("{line} ({sizes})"))?;
                    out.write_all(&below)?;
                    return Ok(());
                }
                Table::Refused(reason) => why = reason,
                Table::Other if formats_differ(&left, &right)? => {
                    why = "in different formats".into()
                }
                Table::Other => found = rows_of(limits, &left, &right, now, ranges, opts.limit)?,
            }
        }
        match found {
            Some((tally, form)) => {
                let places: Vec<_> = tally.entries.iter().map(|e| e.new.start).collect();
                let near = places.last().is_none_or(|&last| last <= NUMBERED);
                let counts = (opts.numbers || near)
                    .then(|| breaks(limits, &right, &places))
                    .transpose()?;
                let rows = format!(
                    "rows: {} added, {} removed, {} changed{} ({sizes})",
                    group(tally.added),
                    group(tally.removed),
                    group(tally.changed),
                    form.told()
                );
                title(out, &rows)?;
                let (mut old, mut new) = (left.side()?.pair(), right.side()?.pair());
                let sides = (&mut old, &mut new);
                rows::print(&mut out, sides, &tally, &form, counts.as_deref(), &look)?
            }
            None if self.kind == "added" => title(out, &format!("{} bytes", group(new_size)))?,
            None if self.kind == "removed" => title(out, &format!("{} bytes", group(old_size)))?,
            None => title(
                out,
                &format!(
                    "{sizes}, {} replaced by {}; {why}, --bytes lists the edits",
                    group(old_un),
                    group(new_un)
                ),
            )?,
        }
        Ok(())
    }
    /// The views of bytes and chunks. `counts` are new chunks that the old side lacks, and
    /// those that the repository lacks, if there is one.
    fn figures(
        &self,
        out: &mut dyn Write,
        first: bool,
        ranges: &[Span],
        (absent, misses): (usize, Option<usize>),
        opts: &DiffOptions,
        limits: (usize, usize),
    ) -> Result<()> {
        let kind = self.kind;
        let (old_size, new_size) = (self.changes.old_size, self.changes.new_size);
        let old_un: u64 = ranges.iter().map(|(x, _)| x.end - x.start).sum();
        let new_un: u64 = ranges.iter().map(|(_, y)| y.end - y.start).sum();
        let reused = self.changes.old_size - old_un;
        if opts.json {
            if !first {
                write!(out, ",")?
            }
            write!(
                out,
                "{{\"path\":{},\"change\":\"{kind}\",\"old_bytes\":{},\"new_bytes\":{},\"aligned_reused_bytes\":{reused},\"old_unmatched_bytes\":{old_un},\"new_unmatched_bytes\":{new_un},\"objects_absent_from_old\":{absent}",
                quote(self.names.1),
                old_size,
                new_size
            )?;
            if let Some(old) = self.names.0 {
                write!(out, ",\"old_path\":{}", quote(old))?
            }
            if let Some(misses) = misses {
                write!(out, ",\"repository_misses\":{misses}")?
            }
        } else {
            write!(
                out,
                "{kind}\t{}\t{} -> {} bytes, {} unchanged, {} replaced by {}, {} chunks not in the old version",
                self.label(str::to_string),
                group(old_size),
                group(new_size),
                group(reused),
                group(old_un),
                group(new_un),
                group(absent as u64)
            )?;
            match misses {
                Some(misses) => writeln!(out, ", {} not stored yet", group(misses as u64))?,
                None => writeln!(out)?,
            }
        }
        if opts.regions {
            if opts.json {
                write!(out, ",\"regions\":[")?
            }
            for (n, (x, y)) in ranges.iter().take(opts.limit).enumerate() {
                if opts.json {
                    if n > 0 {
                        write!(out, ",")?
                    }
                    write!(
                        out,
                        "{{\"old\":[{},{}],\"new\":[{},{}]}}",
                        x.start, x.end, y.start, y.end
                    )?
                } else {
                    writeln!(
                        out,
                        "  old [{}, {}) new [{}, {})",
                        x.start, x.end, y.start, y.end
                    )?
                }
            }
            if opts.json {
                write!(out, "],\"regions_truncated\":{}", ranges.len() > opts.limit)?
            } else if ranges.len() > opts.limit {
                writeln!(out, "  remaining regions omitted")?
            }
        }
        if opts.bytes {
            let (left, right) = self.sources();
            let edits = refine_all(limits, &left, &right, ranges, opts.limit)?;
            // Without shifted content both views describe the same bytes.
            let in_place = ranges.iter().all(|(x, y)| x == y);
            let mut moved = Edits::default();
            if !in_place {
                let common = old_size.min(new_size);
                moved = refine_all(limits, &left, &right, &[(0..common, 0..common)], opts.limit)?;
                if old_size != new_size {
                    let tail = common..old_size.max(new_size);
                    moved.push((tail.clone(), tail), opts.limit)
                }
            }
            let details = if in_place { &edits } else { &moved };
            if opts.json {
                write!(
                    out,
                    ",\"positional_bytes_changed\":{},\"positional_ranges\":[",
                    details.old
                )?;
                for (n, (r, _)) in details.spans.iter().enumerate() {
                    if n != 0 {
                        write!(out, ",")?
                    }
                    write!(out, "[{},{}]", r.start, r.end)?
                }
                write!(
                    out,
                    "],\"positional_ranges_truncated\":{},\"edited_old_bytes\":{},\"edited_new_bytes\":{},\"byte_edits\":[",
                    details.truncated, edits.old, edits.new
                )?;
                for (n, (x, y)) in edits.spans.iter().enumerate() {
                    if n != 0 {
                        write!(out, ",")?
                    }
                    write!(
                        out,
                        "{{\"old\":[{},{}],\"new\":[{},{}]}}",
                        x.start, x.end, y.start, y.end
                    )?
                }
                write!(out, "],\"byte_edits_truncated\":{}", edits.truncated)?
            } else {
                writeln!(out, "  positional_bytes_changed {}", details.old)?;
                for (r, _) in &details.spans {
                    writeln!(out, "  positional [{}, {})", r.start, r.end)?
                }
                if details.truncated {
                    writeln!(out, "  remaining ranges omitted")?
                }
                writeln!(out, "  edited_bytes {} -> {}", edits.old, edits.new)?;
                if !in_place {
                    for (x, y) in &edits.spans {
                        writeln!(
                            out,
                            "  edit old [{}, {}) new [{}, {})",
                            x.start, x.end, y.start, y.end
                        )?
                    }
                    if edits.truncated {
                        writeln!(out, "  remaining edits omitted")?
                    }
                }
            }
        }
        if opts.json {
            write!(out, "}}")?
        }
        Ok(())
    }
}
/// Whether only one of two files is a table that is no text, or only one is Parquet.
fn formats_differ(old: &Source<'_>, new: &Source<'_>) -> Result<bool> {
    let read = |source: &Source<'_>| match size(source) {
        0 => Ok::<_, Error>(None),
        size => Ok(Some(known(Side::after(&mut source.side()?, 0, size)?))),
    };
    Ok(match (read(old)?, read(new)?) {
        (Some(old), Some(new)) => old != new,
        _ => false,
    })
}
/// Compare two files that are not stored, by their paths. No repository is needed. The
/// result tells whether they differ.
pub fn diff_files(
    old: &Path,
    new: &Path,
    limits: Limits,
    opts: &DiffOptions,
    mut out: impl Write,
) -> Result<bool> {
    let limits = limits.check()?;
    limits.apply(false);
    let shares = limits.reading();
    // Nothing is in this store. It says how much memory reading takes.
    let store = Store::load(Path::new(""), &[], Profile::Gear, false)?.limited(limits);
    let read = |path: &Path| {
        let name = path.display();
        let named = |e: Error| Error {
            code: e.code,
            message: format!("{name}: {}", e.message),
        };
        // Links are followed, since these are names that a person gave.
        let full = fs::canonicalize(path).map_err(|e| named(e.into()))?;
        let (true, Some(dir), Some(file)) = (full.is_file(), full.parent(), full.file_name())
        else {
            return Err(Error::invalid(format!("{name}: expected a file")));
        };
        let file = file
            .to_str()
            .ok_or_else(|| Error::invalid(format!("{name}: non-UTF-8 name")))?;
        let mut chunks = Vec::new();
        let (size, _) = scan::scan(dir, file, Profile::Gear, shares.both(), None, |i, b| {
            chunks.push((i, b.len() as u32));
            Ok(())
        })
        .map_err(named)?;
        Ok((Manifest { size, chunks }, full))
    };
    let ((a, was), (b, now)) = (read(old)?, read(new)?);
    let names = (old.display().to_string(), new.display().to_string());
    two(
        (&names.0, &names.1),
        (a, b),
        (Some(was), Some(now)),
        &store,
        opts,
        shares.both(),
        &mut out,
    )
}
/// Compare two files that need not be versions of each other.
fn two(
    (old_name, new_name): (&str, &str),
    (old, new): (Manifest, Manifest),
    places: (Option<PathBuf>, Option<PathBuf>),
    store: &Store,
    opts: &DiffOptions,
    limits: (usize, usize),
    out: &mut dyn Write,
) -> Result<bool> {
    let different = old.chunks != new.chunks;
    if opts.json {
        write!(out, "{{\"schema_version\":1,\"files\":[")?
    }
    if different {
        let mut known: Vec<_> = old.chunks.iter().map(|c| c.0).collect();
        known.sort_unstable();
        let pair = Pair {
            kind: "modified",
            names: (Some(old_name), new_name),
            changes: pages::Changes {
                old_size: old.size,
                new_size: new.size,
                regions: vec![pages::Region { start: 0, old, new }],
            },
            places,
            store: Some(store),
        };
        let (ranges, ids) = pair.unmatched();
        if opts.plain() {
            pair.table(out, &ranges, opts, limits)?
        } else {
            let absent = ids.iter().filter(|i| known.binary_search(i).is_err());
            pair.figures(out, true, &ranges, (absent.count(), None), opts, limits)?
        }
    }
    if opts.json {
        writeln!(out, "]}}")?
    }
    Ok(different)
}
impl Repo {
    /// Compare two committed files, each given by a revision and a path.
    pub fn diff_between(
        &self,
        old: (&str, &str),
        new: (&str, &str),
        opts: &DiffOptions,
        mut out: impl Write,
    ) -> Result<bool> {
        let read = |(rev, path): (&str, &str)| {
            let tree = self.tree(Some(self.resolve(rev)?))?;
            let file = tree
                .get(path)
                .ok_or_else(|| Error::invalid(format!("{rev} has no file {path}")))?;
            Ok::<_, Error>((self.manifest(*file)?, format!("{rev}:{path}")))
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
            &mut out,
        )
    }
    pub fn diff(
        &self,
        revs: &[String],
        selected: &[String],
        opts: &DiffOptions,
        mut out: impl Write,
    ) -> Result<bool> {
        if !matches!(revs.len(), 0 | 2) {
            return Err(Error::invalid("diff accepts zero or two revisions"));
        }
        let old = self.tree(if revs.is_empty() {
            self.state.tip
        } else {
            Some(self.resolve(&revs[0])?)
        })?;
        let stored = if revs.is_empty() {
            None
        } else {
            Some(self.tree(Some(self.resolve(&revs[1])?))?)
        };
        let mut names: BTreeSet<_> = old.keys().cloned().collect();
        if let Some(t) = &stored {
            names.extend(t.keys().cloned())
        } else {
            names.extend(self.state.tracked.keys().cloned())
        }
        if !selected.is_empty() {
            for p in selected {
                if !names.contains(p) {
                    return Err(Error::invalid(format!("unknown path: {p}")));
                }
            }
            names = selected.iter().cloned().collect()
        }
        // Rows are what a person reads. The other views are for programs and for looking
        // into how a file is stored.
        let plain = opts.plain();
        // Both sides of a historical summary are committed, so it needs no pack lookups.
        let store = if stored.is_none() || opts.bytes || plain {
            Some(self.store()?)
        } else {
            None
        };
        let manifests = self.db.join("manifests");
        let shares = self.shares();
        if stored.is_none() {
            // Hash small files together and leave only those that changed.
            let files: Vec<_> = names
                .iter()
                .filter(|p| self.state.tracked.contains_key(*p))
                .filter_map(|p| Some((p.as_str(), Some(*old.get(p)?))))
                .collect();
            let same: BTreeSet<_> = files
                .iter()
                .zip(self.small_ids(&files))
                .filter(|((_, id), found)| matches!(found, Some(Ok(found)) if found == id))
                .map(|((p, _), _)| p.to_string())
                .collect();
            names.retain(|p| !same.contains(p));
        }
        let mut different = false;
        let mut old_ids = None;
        if opts.json {
            write!(out, "{{\"schema_version\":1,\"files\":[")?
        }
        for p in names {
            let old_id = old.get(&p).copied();
            let mut scanned = None;
            let new_id = if let Some(t) = &stored {
                t.get(&p).copied()
            } else if self.state.tracked.contains_key(&p)
                && paths::inspect(&self.root, &p)?.is_some()
            {
                let mut builder = pages::Builder::new(self.profile, None);
                let mut chunks = Vec::new();
                let earlier = old_id.map(|file| scan::Earlier {
                    manifests: &manifests,
                    file,
                    pace: None,
                });
                let (size, _) = scan::scan(
                    &self.root,
                    &p,
                    self.profile,
                    shares.both(),
                    earlier,
                    |i, b| {
                        chunks.push((i, b.len() as u32));
                        builder.push(i, b.len() as u32)
                    },
                )?;
                scanned = Some(Manifest { size, chunks });
                Some(builder.finish()?)
            } else {
                None
            };
            if old_id == new_id {
                continue;
            }
            let changes = if let (Some(old), Some(new)) = (old_id, new_id)
                && stored.is_some()
                && !opts.bytes
                && !plain
            {
                pages::changes(&manifests, self.profile, old, new, self.limits.ahead())?
            } else {
                let old = old_id
                    .map(|i| self.manifest(i))
                    .transpose()?
                    .unwrap_or_default();
                let new = match (scanned, new_id) {
                    (Some(m), _) => m,
                    (None, Some(i)) => self.manifest(i)?,
                    _ => Manifest::default(),
                };
                pages::Changes {
                    old_size: old.size,
                    new_size: new.size,
                    regions: vec![pages::Region { start: 0, old, new }],
                }
            };
            let kind = match (old_id, new_id) {
                (None, _) => "added",
                (_, None) => "removed",
                _ => "modified",
            };
            let working = (stored.is_none() && new_id.is_some()).then(|| self.root.join(&p));
            let pair = Pair {
                kind,
                names: (None, &p),
                changes,
                places: (None, working),
                store: store.as_ref(),
            };
            let (ranges, ids) = pair.unmatched();
            if plain {
                pair.table(&mut out, &ranges, opts, shares.both())?;
                different = true;
                continue;
            }
            if !ids.is_empty() && old_ids.is_none() {
                let mut files: Vec<_> = old.values().copied().collect();
                files.sort_unstable();
                files.dedup();
                old_ids = Some(pages::chunk_ids(
                    &manifests,
                    self.profile,
                    &files,
                    self.limits.ahead(),
                )?);
            }
            let known = old_ids.as_deref().unwrap_or_default();
            let absent = ids
                .iter()
                .filter(|i| known.binary_search(i).is_err())
                .count();
            let mut misses = 0;
            if stored.is_none()
                && let Some(store) = &store
            {
                for i in &ids {
                    misses += usize::from(!store.contains(i)?)
                }
            }
            let counts = (absent, Some(misses));
            pair.figures(&mut out, !different, &ranges, counts, opts, shares.both())?;
            different = true
        }
        if opts.json {
            writeln!(out, "]}}")?
        }
        Ok(different)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_myers_replays_generated_repeated_chunks() {
        let mut x = 541u32;
        let mut next = || {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            x >> 24
        };
        for _ in 0..1500 {
            let mut fixture = || {
                let chunks: Vec<_> = (0..next() % 24)
                    .map(|_| ([((next() % 4) as u8); 32], 1))
                    .collect();
                Manifest {
                    size: chunks.len() as u64,
                    chunks,
                }
            };
            let a = fixture();
            let b = fixture();
            let (n, m) = (a.chunks.len(), b.chunks.len());
            let edits = myers(&a.chunks, &b.chunks, 0..n, 0..m, 1_000_000).unwrap();
            let (mut i, mut j, mut reused) = (0, 0, 0);
            for (x, y) in edits {
                assert_eq!(a.chunks[i..x.start], b.chunks[j..y.start]);
                reused += x.start - i;
                i = x.end;
                j = y.end;
            }
            assert_eq!(a.chunks[i..], b.chunks[j..]);
            reused += n - i;
            let mut row = vec![0; m + 1];
            for item in &a.chunks {
                let prev = row.clone();
                for k in 1..=m {
                    row[k] = if *item == b.chunks[k - 1] {
                        prev[k - 1] + 1
                    } else {
                        row[k - 1].max(prev[k])
                    }
                }
            }
            assert_eq!(reused, row[m]);
        }
    }
    #[test]
    fn only_first_bytes_make_a_table() {
        let sas = [&[0; 12][..], b"\xc2\xea\x81\x60\xb3\x14"].concat();
        for (head, format) in [
            (&sas[..], Some(Known::Sas)),
            (b"<stata_dta><header>", Some(Known::Stata)),
            (b"\x72\x02\x01\x00", Some(Known::Stata)),
            (b"PAR1\x15", Some(Known::Parquet)),
            (b"rst,uvw\n1,2\n", None),
            (b"r", None),
            (b"", None),
            (&[0; 64], None),
        ] {
            assert_eq!(known(head), format, "{head:?}");
        }
    }
    #[test]
    fn joined_parts_equal_one_pass() {
        // Spans of 1–3 bytes with gaps of 0–2 bytes, cut into parts at every width.
        let mut spans = Vec::new();
        let mut at = 0;
        for n in 0..60u64 {
            let len = 1 + n * 7 % 3;
            spans.push((at..at + len, at + 5..at + 5 + len));
            at += len + n * 5 % 3;
        }
        for limit in [0, 1, 2, 5, 30, usize::MAX] {
            let mut whole = Edits::default();
            spans.iter().for_each(|s| whole.push(s.clone(), limit));
            for width in 1..20 {
                let mut joined = Edits::default();
                for group in spans.chunks(width) {
                    let mut part = Edits::default();
                    let kept = limit.saturating_add(1);
                    group.iter().for_each(|s| part.push(s.clone(), kept));
                    joined.join(part, limit);
                }
                assert_eq!(joined.spans, whole.spans, "limit {limit}, width {width}");
                assert_eq!((joined.old, joined.new), (whole.old, whole.new));
                assert_eq!(joined.truncated, whole.truncated);
            }
        }
    }
}
