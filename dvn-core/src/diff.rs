use crate::{
    Error, Limits, Profile, Repo, Result, bad,
    buffer::Buffer,
    format::*,
    found::{DiffItem, Items, Sink, Written},
    guide::{self, Notes},
    identity, json,
    list::{Kept, Pick},
    lock::not_held,
    model::Manifest,
    pack::Store,
    pages,
    paint::{Paint, Tone},
    paths,
    recent::Recent,
    report::{Head, Names, PAGE, Report, Summary},
    rows::{self, Form, Job, Tally, Text, Walk, group},
    scan,
    table::{
        self,
        packed::{self, Laid, Packed},
        show::Look,
    },
};
use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom, Write},
    ops::{ControlFlow, Range},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
};

/// What happened to a row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Change {
    Added = 0,
    Removed = 1,
    Changed = 2,
}
/// How a comparison is shown. What is left out is always counted.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct DiffOptions {
    /// One line for each file, from what the repository records about it. No content is
    /// read.
    pub stat: bool,
    pub regions: bool,
    pub bytes: bool,
    /// One object of JSON to a line, for programs.
    pub json: bool,
    /// Count the rows before each row shown, however much of the file that reads.
    pub numbers: bool,
    /// How many changes of a file to show. If not given, all of them in JSON and in a
    /// range that has an end, and 100 otherwise.
    pub limit: Option<u64>,
    /// The first and the last change to show, counted from 1.
    pub changes: Option<(u64, u64)>,
    /// Show only this kind of change.
    pub only: Option<Change>,
    /// Show only rows that changed in one of these columns.
    pub changed_in: Vec<String>,
    /// Show only these columns.
    pub columns: Vec<String>,
    /// Pair rows by the values of these columns, wherever they stand, and not by their
    /// order. No two rows of a version may agree in all of them.
    pub key: Vec<String>,
    /// Take two values of a key for the same if they are the same number, however it is
    /// written: 7, 007 and 7.0.
    pub key_numbers: bool,
    /// Compare a column of the old version with one of the new version that has another
    /// name.
    pub rename: Vec<(String, String)>,
    /// Take two numbers for equal if they differ by no more than this.
    pub tolerance: Option<f64>,
    /// The sheet of an Excel workbook to compare. If not given, the first one that is not
    /// hidden.
    pub sheet: Option<String>,
    /// Show every change with a line for each column, and shorten nothing.
    pub full: bool,
    /// Characters that a line of the table of rows may take.
    pub width: usize,
    /// Whether text is coloured, with the codes that terminals know.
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
            limit: None,
            changes: None,
            only: None,
            changed_in: Vec::new(),
            columns: Vec::new(),
            key: Vec::new(),
            key_numbers: false,
            rename: Vec::new(),
            tolerance: None,
            sheet: None,
            full: false,
            width: 120,
            color: false,
        }
    }
}
impl DiffOptions {
    /// Whether the rows that differ are shown, and none of the other views.
    pub fn plain(&self) -> bool {
        !(self.stat || self.regions || self.bytes)
    }
    /// Whether something says how rows or columns belong together, or what is equal.
    pub(crate) fn pairs(&self) -> bool {
        !(self.key.is_empty() && self.rename.is_empty() && self.tolerance.is_none())
    }
    /// These options for a command, after a blank.
    pub(crate) fn how(&self) -> String {
        let mut out = String::new();
        if !self.key.is_empty() {
            let key = crate::report::join(&self.key);
            out.push_str(&format!(" --key {}", crate::word(&key)))
        }
        if self.key_numbers {
            out.push_str(" --key-numbers")
        }
        for (old, new) in &self.rename {
            out.push_str(&format!(
                " --rename {} {}",
                crate::word(old),
                crate::word(new)
            ))
        }
        if let Some(tolerance) = self.tolerance {
            out.push_str(&format!(" --tolerance {tolerance}"))
        }
        out
    }
    /// How many changes to show.
    pub(crate) fn most(&self) -> u64 {
        match (self.limit, self.changes) {
            (Some(limit), _) => limit,
            (None, Some((_, to))) if to != u64::MAX => u64::MAX,
            _ if self.json && self.plain() => u64::MAX,
            _ => PAGE,
        }
    }
    /// Whether nothing says which changes to show or how.
    pub(crate) fn usual(&self) -> bool {
        !(self.json || self.full)
            && self.limit.is_none()
            && self.changes.is_none()
            && self.only.is_none()
            && self.changed_in.is_empty()
            && self.columns.is_empty()
    }
    /// The same for a program that gets the rows one by one.
    fn items(&self) -> Result<Self> {
        if !self.plain() {
            return Err(Error::invalid("stat, regions and bytes are only written"));
        }
        Ok(Self {
            json: true,
            full: false,
            ..self.clone()
        })
    }
    fn check(&self) -> Result<()> {
        let picks = self.changes.is_some()
            || self.only.is_some()
            || self.full
            || self.pairs()
            || !(self.changed_in.is_empty() && self.columns.is_empty());
        if picks && !self.plain() {
            return Err(Error::invalid(
                "--stat, --regions and --bytes show no rows, so options that choose or pair rows or columns cannot be used with them",
            ));
        }
        if self.tolerance.is_some_and(|t| !t.is_finite() || t < 0.0) {
            return Err(Error::invalid("a tolerance is a number from 0 on"));
        }
        match self.changes {
            Some((from, to)) if from == 0 || to < from => Err(Error::invalid(
                "changes are counted from 1, and a range starts with the smaller number",
            )),
            _ => Ok(()),
        }
    }
}
/// What a comparison found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Outcome {
    pub compared: u64,
    pub different: u64,
    /// Whether every change was shown.
    pub complete: bool,
}
impl Outcome {
    /// Write the end of the answer. `same` says what was compared if nothing differs.
    fn finish(&self, opts: &DiffOptions, same: &str, out: &mut dyn Write) -> Result<()> {
        if opts.json {
            let mut end = json::end();
            end.number("files", self.different)
                .number("compared", self.compared)
                .flag("different", self.different != 0)
                .flag("complete", self.complete);
            writeln!(out, "{}", end.line())?
        } else if self.different == 0 {
            let head = Paint(opts.color).head(Tone::Good, "identical:");
            writeln!(out, "{head} {same}")?
        }
        Ok(())
    }
}
/// Rows are numbered without being asked if that reads no more than this much of a file.
const NUMBERED: u64 = 1 << 30;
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
    let sort = |x: Range<usize>, y: Range<usize>| {
        let mut seen: Vec<_> = x.map(|i| (a[i], false, i)).collect();
        seen.extend(y.map(|j| (b[j], true, j)));
        seen.sort_unstable();
        seen
    };
    align(a, b, sort, |_| 1_000_000)
}
/// Sort pairs of places, and keep the longest list that is in order on both sides.
pub(crate) fn rising<T: Copy + Ord>(pairs: &mut Vec<(T, T)>) {
    pairs.sort_unstable();
    if pairs.is_sorted_by(|a, b| a.1 < b.1) {
        return;
    }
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
/// An item of one of two lists. Sorted, equal ones are next to each other, the old ones
/// first.
pub(crate) trait Seen: Copy {
    fn equals(&self, other: &Self) -> bool;
    fn is_new(&self) -> bool;
    fn at(&self) -> usize;
}
impl<T: Copy + PartialEq> Seen for (T, bool, usize) {
    fn equals(&self, other: &Self) -> bool {
        self.0 == other.0
    }
    fn is_new(&self) -> bool {
        self.1
    }
    fn at(&self) -> usize {
        self.2
    }
}
/// The same for a hash. One number holds it, the side and the place, and so sorts faster.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Hashed(u128);
impl Hashed {
    /// The hashes at these places of two lists, sorted.
    pub fn all(a: &[u64], b: &[u64], x: Range<usize>, y: Range<usize>) -> Vec<Self> {
        let one = |hash: u64, new: bool, at: usize| {
            Self(u128::from(hash) << 64 | u128::from(new) << 63 | at as u128)
        };
        let mut all = Vec::with_capacity(x.len() + y.len());
        all.extend(x.map(|i| one(a[i], false, i)));
        all.extend(y.map(|j| one(b[j], true, j)));
        all.sort_unstable();
        all
    }
}
impl Seen for Hashed {
    fn equals(&self, other: &Self) -> bool {
        self.0 >> 64 == other.0 >> 64
    }
    fn is_new(&self) -> bool {
        self.0 >> 63 & 1 != 0
    }
    fn at(&self) -> usize {
        (self.0 as u64 & (u64::MAX >> 1)) as usize
    }
}
/// Places of what each side holds exactly once, in the order of the old side. `seen` is
/// sorted, and its places on the old side are in `x`.
pub(crate) fn alone<S: Seen>(seen: &[S], x: Range<usize>) -> Vec<(usize, usize)> {
    let mut partners = vec![usize::MAX; x.len()];
    for run in seen.chunk_by(S::equals) {
        if let [old, new] = run
            && !old.is_new()
            && new.is_new()
        {
            partners[old.at() - x.start] = new.at()
        }
    }
    let pairs = x.zip(partners);
    pairs.filter(|&(_, new)| new != usize::MAX).collect()
}
/// Like `gaps`, where `work` bounds the search in a gap by the number of its items. `sort`
/// gives the items at these places of both sides, sorted.
pub(crate) fn align<T: PartialEq, S: Seen>(
    a: &[T],
    b: &[T],
    sort: impl FnOnce(Range<usize>, Range<usize>) -> Vec<S>,
    work: impl Fn(usize) -> usize,
) -> Vec<Gap> {
    let mut outer = Vec::new();
    gap(a, b, 0..a.len(), 0..b.len(), &mut outer);
    let Some((x, y)) = outer.pop() else {
        return outer;
    };
    let seen = sort(x.clone(), y.clone());
    let mut pairs = alone(&seen, x.clone());
    // Items that the other side holds as well, once or more often.
    let (mut left, mut right) = (vec![false; x.len()], vec![false; y.len()]);
    for run in seen.chunk_by(S::equals) {
        // The old side sorts first within a run.
        if !run[0].is_new() && run[run.len() - 1].is_new() {
            for item in run {
                if item.is_new() {
                    right[item.at() - y.start] = true
                } else {
                    left[item.at() - x.start] = true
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
pub(crate) struct Source<'a> {
    chunks: &'a [(Id, u32)],
    offsets: Vec<u64>,
    store: &'a Store,
    working: Option<PathBuf>,
    recent: Arc<Recent>,
}
impl<'a> Source<'a> {
    /// All readers of the same file, and those of the other version, share `recent`.
    pub fn new(
        m: &'a Manifest,
        store: &'a Store,
        working: Option<PathBuf>,
        recent: Arc<Recent>,
    ) -> Self {
        Self {
            chunks: &m.chunks,
            offsets: offsets(m),
            store,
            working,
            recent,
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
    pub fn side(&self) -> Result<Side<'_>> {
        Ok(Side {
            chunks: self.chunks,
            offsets: &self.offsets,
            origin: match &self.working {
                Some(path) => Origin::Working(File::open(path)?),
                None => Origin::Stored(self.store),
            },
            held: Default::default(),
            recent: &self.recent,
            last: 0,
            pair: false,
        })
    }
}
/// Both versions for a job that goes back and forth in them.
fn sides<'a>(old: &'a Source<'_>, new: &'a Source<'_>) -> Result<(Side<'a>, Side<'a>)> {
    Ok((old.side()?.pair(), new.side()?.pair()))
}
/// Bytes that one worker compares at a time.
const PART: u64 = 4 << 20;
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
impl<'a> Side<'a> {
    /// Hold two chunks, for a reader that goes back and forth across a boundary.
    pub fn pair(mut self) -> Self {
        self.pair = true;
        self
    }
    fn index(&self, at: u64) -> usize {
        self.offsets.partition_point(|&start| start <= at) - 1
    }
    fn load(&mut self, n: usize) -> Result<&[u8]> {
        let there = |held: &Option<(usize, _)>| held.as_ref().is_some_and(|held| held.0 == n);
        let slot = match self.held.iter().position(there) {
            Some(slot) => slot,
            None if self.pair => 1 - self.last,
            None => 0,
        };
        self.last = slot;
        let held = &mut self.held[slot];
        if !there(held) {
            // Give the old chunk back before the next one needs memory.
            *held = None;
        }
        let (_, bytes) = match held {
            Some(held) => held,
            None => {
                let (key, len) = self.chunks[n];
                let bytes = match &mut self.origin {
                    Origin::Stored(store) => store.read_near(key, len, self.recent)?,
                    Origin::Working(file) => {
                        crate::watch::read(len as usize)?;
                        let mut bytes = Buffer::new(len as usize);
                        file.seek(SeekFrom::Start(self.offsets[n]))?;
                        file.read_exact(&mut bytes)?;
                        if id(b'B', &bytes) != key {
                            return Err(Error::conflict("a file changed while it was read")
                                .named("file-changed-during-read"));
                        }
                        Arc::new(bytes)
                    }
                };
                held.insert((n, bytes))
            }
        };
        Ok(bytes)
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
pub(crate) enum Known {
    Sas,
    Xpt,
    Stata,
    Parquet,
    Rds,
    Spss,
    Feather,
    Array(table::layout::Format),
}
impl Known {
    /// Whether it can only be compared with its own kind.
    fn alone(self) -> bool {
        matches!(
            self,
            Self::Parquet | Self::Rds | Self::Spss | Self::Feather | Self::Array(_)
        )
    }
}
/// What the first bytes of a file say it is.
pub(crate) fn known(head: &[u8]) -> Option<Known> {
    if head.starts_with(b"\0\0\0\0\0\0\0\0\0\0\0\0\xc2\xea\x81\x60") {
        Some(Known::Sas)
    } else if head.starts_with(table::xpt::LIBRARY) || head.starts_with(table::xpt::LIBRARY_8) {
        Some(Known::Xpt)
    } else if head.starts_with(b"<stata_dta>")
        || matches!(head, [113..=115, 1 | 2, 1, ..])
        || table::stata::early(head)
    {
        Some(Known::Stata)
    } else if head.starts_with(b"PAR1") {
        Some(Known::Parquet)
    } else if table::spss::starts(head) {
        Some(Known::Spss)
    } else if table::feather::starts(head) {
        Some(Known::Feather)
    } else if let Some(format) = table::array::starts(head) {
        Some(Known::Array(format))
    } else if table::r::is_r(head) {
        Some(Known::Rds)
    } else {
        None
    }
}
/// Bytes that the comparison of two such tables holds at a time, besides the chunks. It is
/// the same under every memory limit, because the rows that pair may depend on it.
const TABLE: usize = 16 << 20;
/// What became of the attempt to compare two versions as tables that are no text.
enum Table {
    /// All was said.
    Told,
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
    (limits, most): ((usize, usize), u64),
    report: &mut Report<'_>,
) -> Result<Table> {
    if size(old) == 0 || size(new) == 0 {
        return Ok(Table::Other);
    }
    let mut was = old.side()?.pair();
    let before = Side::after(&mut was, 0, size(old))?;
    let after = Side::after(now, 0, size(new))?;
    let book = |head: &[u8]| table::excel::zipped(head) || table::excel::old(head);
    if book(before) && book(after) {
        drop(was);
        return workbook(old, new, limits, report);
    }
    if report.opts.sheet.is_some() {
        return Err(no_workbook());
    }
    let format = match (known(before), known(after)) {
        (None, None) => return Ok(Table::Other),
        // NetCDF-4 has an HDF5 signature. The container reader checks
        // the actual format after opening both files.
        (
            Some(Known::Array(table::layout::Format::Netcdf)),
            Some(Known::Array(table::layout::Format::Hdf5)),
        )
        | (
            Some(Known::Array(table::layout::Format::Hdf5)),
            Some(Known::Array(table::layout::Format::Netcdf)),
        ) => Known::Array(table::layout::Format::Netcdf),
        (Some(a), Some(b)) if a == b || !a.alone() && !b.alone() => b,
        _ => {
            return Ok(Table::Refused(
                "the versions are in different formats".into(),
            ));
        }
    };
    if format.alone() {
        // Every worker reads for itself.
        let open = |which: bool| Ok(if which { new } else { old }.side()?.pair());
        let (sizes, room) = ((size(old), size(new)), (limits, TABLE));
        if let Known::Array(format) = format {
            let told = table::array::describe(format, sizes, &open, TABLE, report)?;
            return Ok(match told {
                Ok(()) => Table::Told,
                Err(why) => Table::Refused(why.into()),
            });
        }
        if format == Known::Feather {
            let told = table::feather::describe(sizes, &open, room, report)?;
            return Ok(match told {
                Ok(()) => Table::Told,
                Err(why) => Table::Refused(why),
            });
        }
        if format == Known::Spss {
            let told = table::spss::describe(sizes, &open, room, report)?;
            return Ok(match told {
                Ok(()) => Table::Told,
                Err(why) => Table::Refused(why),
            });
        }
        if format == Known::Rds {
            let told = table::r_table::describe(sizes, &open, room, report)?;
            return Ok(match told {
                Ok(()) => Table::Told,
                Err(why) => Table::Refused(why),
            });
        }
        return Ok(
            match table::parquet::describe(sizes, &open, room, report)? {
                true => Table::Told,
                false => Table::Refused("a Parquet footer cannot be read".into()),
            },
        );
    }
    let read = |side: &mut Side<'_>, size, which| {
        let layout = layout(side, size)?;
        Ok::<_, Error>(
            layout.map_err(|why| format!("the {which} is no table that diff can read: {why}")),
        )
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
    let open = || sides(left, right);
    // Two chunks of each version.
    let cost = |(x, y): &Span| {
        let longest = left.longest(x).max(right.longest(y));
        left.store.pair_cost(longest)
    };
    let readers = table::diff::Readers {
        limits,
        open: &open,
        cost: &cost,
    };
    let room = (TABLE, most, Some(&readers));
    let told = packed::describe(old, new, ranges, room, &count, report)?;
    Ok(match told {
        Ok(()) => Table::Told,
        Err(why) => Table::Refused(why.to_string()),
    })
}
/// That a sheet was asked for of files that have none.
pub(crate) fn no_workbook() -> Error {
    Error::invalid("--sheet is for Excel workbooks, and this is none").named("no-workbook")
}
/// Some names, as a list for a person.
fn listed(names: &[&String]) -> String {
    const MOST: usize = 5;
    let shown = names.iter().take(MOST);
    let mut all: Vec<_> = shown
        .map(|name| rows::show(name.as_bytes(), usize::MAX))
        .collect();
    if names.len() > MOST {
        all.push(format!("and {} more", group((names.len() - MOST) as u64)))
    }
    all.join(", ")
}
/// Describe two versions of an Excel workbook: the rows of one sheet, and which other
/// sheets differ. Other files can have the same first bytes as a workbook.
fn workbook(
    old: &Source<'_>,
    new: &Source<'_>,
    limits: (usize, usize),
    report: &mut Report<'_>,
) -> Result<Table> {
    use table::excel::{self, Held, Opened};
    let opts = report.opts;
    let room = excel::room(limits.1);
    let books = crate::parallel::map(limits.0, &[false, true], |&which| {
        let source = if which { new } else { old };
        let file = (size(source), source.side()?.pair());
        excel::read(file, opts.sheet.as_deref(), true, room)
    });
    let mut books = books.into_iter();
    let mut next = || books.next().unwrap_or(Ok(Opened::Not));
    let (a, b) = match (next()?, next()?) {
        (Opened::Book(a), Opened::Book(b)) => (a, b),
        (Opened::Not, Opened::Not) if opts.sheet.is_some() => return Err(no_workbook()),
        (Opened::Not, Opened::Not) => return Ok(Table::Other),
        (Opened::Refused(a), Opened::Refused(b)) if a == b => {
            return Ok(Table::Refused(a.into()));
        }
        (Opened::Refused(why), _) => {
            return Ok(Table::Refused(format!("the old version: {why}")));
        }
        (_, Opened::Refused(why)) => {
            return Ok(Table::Refused(format!("the new version: {why}")));
        }
        _ => {
            let why = "only one version is an Excel workbook";
            return Ok(Table::Refused(why.into()));
        }
    };
    let shown = |name: &str| rows::show(name.as_bytes(), usize::MAX);
    let mut notes = Vec::new();
    if a.name() != b.name() {
        let (old, new) = (shown(a.name()), shown(b.name()));
        notes.push(format!("sheet {old} is compared with sheet {new}"))
    } else if a.sheets.len() > 1 || b.sheets.len() > 1 {
        notes.push(format!("sheet: {}", shown(a.name())))
    }
    // What every sheet holds, the compared one as well, which may have another name in
    // the other version.
    let all = |book: &'_ excel::Book| {
        let mut all = book.others.clone();
        all.insert(book.name().into(), Some(id(b'B', &book.text)));
        all
    };
    let (was, is) = (all(&a), all(&b));
    let (mut differ, mut came, mut went) = (Vec::new(), Vec::new(), Vec::new());
    let names: BTreeSet<&String> = a.others.keys().chain(b.others.keys()).collect();
    for name in names {
        match (was.get(name), is.get(name)) {
            (None, _) => came.push(name),
            (_, None) => went.push(name),
            (Some(x), Some(y)) if x.is_some() && x == y => {}
            _ => differ.push(name),
        }
    }
    for (what, names) in [
        ("other sheets that differ", &differ),
        ("sheets that only the new version has", &came),
        ("sheets that only the old version has", &went),
    ] {
        if !names.is_empty() {
            notes.push(format!("{what}: {}", listed(names)))
        }
    }
    let rest = !(differ.is_empty() && came.is_empty() && went.is_empty());
    if !differ.is_empty() && !opts.json {
        notes.push("to compare another sheet: --sheet NAME".into())
    }
    let same = match rest {
        true => "no value of this sheet differs",
        false => "no value differs in any sheet; formulas, formats and charts are not compared",
    };
    let (x, y) = (Held(&a.text), Held(&b.text));
    let open = |which: bool| Ok(if which { y } else { x });
    let readers = table::diff::Readers {
        limits,
        open: &|| Ok((x, y)),
        cost: &|_| 0,
    };
    let sizes = (a.text.len() as u64, b.text.len() as u64);
    let book = table::csv::Workbook {
        formats: (a.format, b.format),
        notes: &notes,
        same,
    };
    let told = table::csv::tables(sizes, &open, (TABLE, &readers), Some(&book), report)?;
    Ok(match told {
        Ok(()) => Table::Told,
        Err(why) => Table::Refused(why),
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
    opts: &DiffOptions,
) -> Result<Option<(Tally, Kept, Form)>> {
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
    let wanted: Vec<_> = opts.changed_in.iter().chain(&opts.columns).collect();
    let form = Form::read(&before, &start, &wanted);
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
            return Ok(Some((Tally::default(), Kept::default(), form)));
        }
        // Equal chunks may hold other values where columns moved, and quotes anywhere in
        // the file tell whether lines are rows. So every line is compared.
        let whole = [(0..sizes.0, 0..sizes.1)];
        match lines_of(limits, old, new, &whole, &form, &form.pick(opts))? {
            (Walk::Done, mut tally, kept) => {
                settle(&mut tally, sizes, (was_head, now_head));
                return Ok(Some((tally, kept, form)));
            }
            (Walk::Open, ..) => {}
            _ => return Ok(None),
        }
    }
    let form = match form.shared {
        Some(_) => form.quoted(),
        None => form,
    };
    match lines_of(limits, old, new, ranges, &form, &form.pick(opts))? {
        (Walk::Done, mut tally, kept) => {
            settle(&mut tally, sizes, (was_head, now_head));
            Ok(Some((tally, kept, form)))
        }
        _ => Ok(None),
    }
}
/// Tell whether these are all rows of files of these sizes, whose first lines take so many
/// bytes if they hold names.
fn settle(tally: &mut Tally, sizes: (u64, u64), heads: (u64, u64)) {
    let rows = (sizes.0 - tally.bytes.0, sizes.1 - tally.bytes.1);
    tally.all = rows == heads
}
/// The lines that differ within these ranges, and how the comparison ended. The lines count
/// only if it was done.
fn lines_of(
    limits: (usize, usize),
    old: &Source<'_>,
    new: &Source<'_>,
    ranges: &[Span],
    form: &Form,
    pick: &Pick,
) -> Result<(Walk, Tally, Kept)> {
    let frame = &rows::FRAME;
    let (comma, shared) = (form.comma, form.shared.as_ref());
    // Each range is widened to whole lines by the worker that compares it. Where a line
    // reaches from one range into the next, all of them are widened beforehand instead.
    for settled in [false, true] {
        let ranges = match settled {
            true => match rows::settle(&mut old.side()?, ranges, size(old), frame)? {
                Some(spans) => spans,
                None => return Ok((Walk::NotText, Tally::default(), Kept::default())),
            },
            false => ranges.to_vec(),
        };
        // The first job, in the order of the file, that did not end well decides. Jobs
        // after it are skipped, so the answer never depends on which worker was first.
        let first = AtomicU64::new(u64::MAX);
        let mut verdict = Walk::Done;
        let (mut tally, mut kept) = (Tally::default(), Kept::default());
        // Parts that are known, the range that is planned after them, and jobs so far.
        let (mut parts, mut next, mut n) = (Vec::new(), 0, 0);
        let mut by = Vec::new();
        loop {
            let mut lost = None;
            // The shared columns of each line are held once more.
            let copies = if shared.is_some() { 3 } else { 2 };
            // Few comparisons need long windows or search all lines, so memory for that is
            // taken when it is needed.
            let more = copies * 2 * frame.most + guide::MEMORY;
            crate::parallel::ordered_growing(
                limits,
                more,
                |(_, ((x, y), _)): &(u64, Job)| {
                    // A range is widened to whole lines, into the chunks next to it.
                    let wide = |r: &Range<u64>| r.start.saturating_sub(1)..r.end + 1;
                    let longest = old.longest(&wide(x)).max(new.longest(&wide(y)));
                    // Two chunks of each side, and two windows with what is noted about
                    // their lines.
                    let bytes = (x.end - x.start + y.end - y.start) as usize;
                    let windows = bytes.min(2 * frame.near);
                    // Where all changes are listed, there may be one for every two bytes.
                    let list = match pick.most <= PAGE {
                        true => 0,
                        false => (4 * bytes).min(crate::list::HELD),
                    };
                    old.store.pair_cost(longest) + copies * windows + list
                },
                |(n, job): (u64, Job), spare| {
                    let mut part = Tally::default();
                    if n > first.load(Relaxed) {
                        return Ok((part, Walk::Done));
                    }
                    let (mut a, mut b) = sides(old, new)?;
                    let mut take = |row: rows::Row<'_>| part.take(row, form, pick);
                    let with = (frame, &by[..], spare);
                    let end = rows::walk(&mut a, &mut b, job, comma, shared, with, &mut take)?;
                    if end != Walk::Done {
                        first.fetch_min(n, Relaxed);
                    }
                    Ok((part, end))
                },
                |(part, end)| {
                    if verdict == Walk::Done {
                        match end {
                            Walk::Done => tally.join(part, pick, &mut kept)?,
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
            end => return Ok((end, tally, kept)),
        }
    }
    // Ranges of whole lines cannot be stuck.
    Ok((Walk::NotText, Tally::default(), Kept::default()))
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
                source.store.pair_cost(longest) + ask.cost()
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
/// Line breaks between `from` and each of the places, which ascend and are not before it.
fn breaks(
    limits: (usize, usize),
    source: &Source<'_>,
    from: u64,
    places: &[u64],
) -> Result<Vec<u64>> {
    let mut counts = Vec::with_capacity(places.len());
    counts.resize(places.partition_point(|&p| p <= from), 0);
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
                    found += memchr::memchr_iter(b'\n', bytes).count() as u64;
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
            (from..end)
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
    ids: (Option<Id>, Option<Id>),
    changes: pages::Changes,
    /// Where they are on the disk, unless they are stored.
    places: (Option<PathBuf>, Option<PathBuf>),
    /// Needed to read content, stored or not.
    store: Option<&'a Store>,
    /// Which side is not held here. Then there are no changes to read.
    not_held: Option<&'static str>,
}
impl Pair<'_> {
    /// What to say about it, and where.
    fn report<'b>(
        &self,
        opts: &'b DiffOptions,
        names: &'b mut Names,
        out: &'b mut dyn Sink<DiffItem>,
    ) -> Report<'b> {
        Report {
            out,
            opts,
            look: Look {
                width: opts.width,
                color: opts.color,
            },
            head: Head {
                kind: self.kind,
                names: (self.names.0.map(str::to_string), self.names.1.to_string()),
                ids: self.ids,
                profiles: (Profile::Gear, Profile::Gear),
                sizes: (self.changes.old_size, self.changes.new_size),
                not_held: self.not_held,
            },
            names,
            partial: false,
            refused: None,
            room: 0,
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
    /// Both versions, and what is left of the memory for those who read them.
    fn sources(&self, limits: (usize, usize)) -> (Source<'_>, Source<'_>, (usize, usize)) {
        let store = self.store.expect("content is only read with a store");
        let (recent, limits) = store.versions(limits);
        let recent = Arc::new(recent);
        let pages::Region { old, new, .. } = &self.changes.regions[0];
        (
            Source::new(old, store, self.places.0.clone(), recent.clone()),
            Source::new(new, store, self.places.1.clone(), recent),
            limits,
        )
    }
    /// The rows that differ.
    fn table(
        &self,
        report: &mut Report<'_>,
        ranges: &[Span],
        limits: (usize, usize),
    ) -> Result<()> {
        let opts = report.opts;
        let mut summary = Summary {
            compared: "none",
            ..Summary::default()
        };
        if self.kind != "modified" {
            return report.begin(&summary, &[], (0, 0));
        }
        let (left, right, limits) = self.sources(limits);
        report.room = limits.1;
        let mut now = right.side()?.pair();
        let most = match opts.numbers || opts.json {
            true => u64::MAX,
            false => NUMBERED,
        };
        let why = match table_of(&left, &right, &mut now, ranges, (limits, most), report)? {
            Table::Told => return Ok(()),
            Table::Refused(why) => why,
            Table::Other => 'text: {
                let sizes = (size(&left), size(&right));
                let records = opts.pairs()
                    || rows::multiline(&mut left.side()?.pair(), &mut now, sizes, ranges)?;
                if records {
                    let open = |new: bool| Ok(if new { &right } else { &left }.side()?.pair());
                    let readers = table::diff::Readers {
                        limits,
                        open: &|| sides(&left, &right),
                        cost: &|(x, y)| {
                            let longest = left.longest(x).max(right.longest(y));
                            left.store.pair_cost(longest)
                        },
                    };
                    match table::csv::describe(sizes, &open, (TABLE, &readers), report)? {
                        Ok(()) => return Ok(()),
                        Err(why) if opts.pairs() => break 'text why,
                        // A broken quote or an uneven file. Show the lines as they stand.
                        Err(_) => {}
                    }
                }
                match rows_of(limits, &left, &right, now, ranges, opts)? {
                    Some((tally, kept, form)) => {
                        let again = rows::Again {
                            limits,
                            open: &|| sides(&left, &right),
                            cost: &|(x, y)| {
                                let longest = left.longest(x).max(right.longest(y));
                                left.store.pair_cost(longest)
                            },
                            breaks: &|from, places| breaks(limits, &right, from, places),
                            most,
                        };
                        return rows::print(report, &again, (tally, kept), &form);
                    }
                    None => "the file is not lines of text".into(),
                }
            }
        };
        let why = report.refused.take().unwrap_or(why);
        let old: u64 = ranges.iter().map(|(x, _)| x.end - x.start).sum();
        let new: u64 = ranges.iter().map(|(_, y)| y.end - y.start).sum();
        summary.compared = "bytes";
        summary.told = format!("bytes: {} replaced by {}", group(old), group(new));
        summary.notes = vec![format!("rows are not compared: {why}")];
        if !opts.json {
            summary.notes.push("to list the edits: --bytes".into())
        }
        report.begin(&summary, &[], (0, 0))
    }
    /// The views of bytes and chunks. `counts` are new chunks that the old side lacks, and
    /// those that the repository lacks, if there is one.
    fn figures(
        &self,
        report: &mut Report<'_>,
        ranges: &[Span],
        (absent, misses): (usize, Option<usize>),
        limits: (usize, usize),
    ) -> Result<()> {
        let opts = report.opts;
        let limit = usize::try_from(opts.most()).unwrap_or(usize::MAX);
        let (old_size, new_size) = (self.changes.old_size, self.changes.new_size);
        let old_un: u64 = ranges.iter().map(|(x, _)| x.end - x.start).sum();
        let new_un: u64 = ranges.iter().map(|(_, y)| y.end - y.start).sum();
        let reused = old_size - old_un;
        let mut line = report.object();
        if opts.json {
            line.number("aligned_reused_bytes", reused)
                .number("old_unmatched_bytes", old_un)
                .number("new_unmatched_bytes", new_un)
                .number("objects_absent_from_old", absent as u64);
            if let Some(misses) = misses {
                line.number("repository_misses", misses as u64);
            }
        } else {
            let mut told = format!(
                "{} -> {} bytes, {} unchanged, {} replaced by {}, {} chunk{} not in the old version",
                group(old_size),
                group(new_size),
                group(reused),
                group(old_un),
                group(new_un),
                group(absent as u64),
                if absent == 1 { "" } else { "s" }
            );
            if let Some(misses) = misses {
                told.push_str(&format!(", {} not stored yet", group(misses as u64)))
            }
            report.title(&told)?
        }
        let range = |r: &Range<u64>| format!("[{},{}]", r.start, r.end);
        let both = |(x, y): &Span| format!("{{\"old\":{},\"new\":{}}}", range(x), range(y));
        // Say how much of a list is missing.
        let more = |out: &mut dyn Write, shown: usize, what: &str| {
            let line = format!(
                "first {} {what} shown. More: --limit N",
                group(shown as u64)
            );
            writeln!(out, "  {}", Paint(opts.color).soft(&line))
        };
        if opts.regions {
            let shown = &ranges[..ranges.len().min(limit)];
            let truncated = shown.len() < ranges.len();
            report.partial |= truncated;
            if opts.json {
                line.raw("regions", &json::list(shown.iter().map(both)))
                    .flag("regions_truncated", truncated);
            } else {
                for (x, y) in shown {
                    writeln!(
                        report.out,
                        "  old [{}, {}) new [{}, {})",
                        x.start, x.end, y.start, y.end
                    )?
                }
                if truncated {
                    let of = format!("of {} regions", group(ranges.len() as u64));
                    more(report.out, shown.len(), &of)?
                }
            }
        }
        if opts.bytes {
            let (left, right, limits) = self.sources(limits);
            let edits = refine_all(limits, &left, &right, ranges, limit)?;
            // Without shifted content both views describe the same bytes.
            let in_place = ranges.iter().all(|(x, y)| x == y);
            let mut moved = Edits::default();
            if !in_place {
                let common = old_size.min(new_size);
                moved = refine_all(limits, &left, &right, &[(0..common, 0..common)], limit)?;
                if old_size != new_size {
                    let tail = common..old_size.max(new_size);
                    moved.push((tail.clone(), tail), limit)
                }
            }
            let details = if in_place { &edits } else { &moved };
            report.partial |= details.truncated || edits.truncated;
            if opts.json {
                let places = details.spans.iter().map(|(r, _)| range(r));
                line.number("positional_bytes_changed", details.old)
                    .raw("positional_ranges", &json::list(places))
                    .flag("positional_ranges_truncated", details.truncated)
                    .number("edited_old_bytes", edits.old)
                    .number("edited_new_bytes", edits.new)
                    .raw("byte_edits", &json::list(edits.spans.iter().map(both)))
                    .flag("byte_edits_truncated", edits.truncated);
            } else {
                let out = &mut *report.out;
                writeln!(out, "  positional_bytes_changed {}", details.old)?;
                for (r, _) in &details.spans {
                    writeln!(out, "  positional [{}, {})", r.start, r.end)?
                }
                if details.truncated {
                    more(out, details.spans.len(), "ranges")?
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
                        more(out, edits.spans.len(), "edits")?
                    }
                }
            }
        }
        if opts.json {
            writeln!(report.out, "{}", line.line())?
        }
        Ok(())
    }
}
/// Compare two files that are not stored, by their paths. No repository is needed. The
/// result tells whether they differ.
pub fn diff_files(
    old: &Path,
    new: &Path,
    limits: Limits,
    opts: &DiffOptions,
    out: impl Write,
) -> Result<Outcome> {
    files(old, new, limits, opts, &mut Written(out))
}
/// The same as data, one file and then one row after another. The options for how it is
/// written are left aside. Break ends the work with an error of the kind `Cancelled`.
pub fn diff_files_items(
    old: &Path,
    new: &Path,
    limits: Limits,
    opts: &DiffOptions,
    each: impl FnMut(DiffItem) -> ControlFlow<()>,
) -> Result<Outcome> {
    files(old, new, limits, &opts.items()?, &mut Items(each))
}
fn files(
    old: &Path,
    new: &Path,
    limits: Limits,
    opts: &DiffOptions,
    out: &mut dyn Sink<DiffItem>,
) -> Result<Outcome> {
    opts.check()?;
    let limits = limits.check()?;
    limits.apply(false);
    let shares = limits.reading();
    // Nothing is in this store. It says how much memory reading takes.
    let store = Store::load(Path::new(""), &[], Profile::Gear, false)?.limited(limits);
    let read = |path: &Path| {
        let name = path.display();
        let named = |e: Error| {
            e.told(|message| format!("{name}: {message}"))
                .about(name.to_string())
        };
        // Links are followed, since these are names that a person gave.
        let full = fs::canonicalize(path).map_err(|e| named(e.into()))?;
        let (true, Some(dir), Some(file)) = (full.is_file(), full.parent(), full.file_name())
        else {
            return Err(named(Error::invalid("this is no file").named("not-a-file")));
        };
        let file = file.to_str().ok_or_else(|| {
            named(Error::invalid("the name is not UTF-8").named("unsupported-path"))
        })?;
        let mut chunks = Vec::new();
        let mut builder = pages::Builder::new(Profile::Gear, None);
        let (size, _) = scan::scan(dir, file, Profile::Gear, shares.both(), None, |i, b| {
            chunks.push((i, b.len() as u32));
            builder.push(i, b.len() as u32)
        })
        .map_err(named)?;
        Ok(((Manifest { size, chunks }, builder.finish()?), full))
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
        out,
    )
}
/// Compare two files that need not be versions of each other.
fn two(
    (old_name, new_name): (&str, &str),
    ((old, old_id), (new, new_id)): ((Manifest, Id), (Manifest, Id)),
    places: (Option<PathBuf>, Option<PathBuf>),
    store: &Store,
    opts: &DiffOptions,
    limits: (usize, usize),
    out: &mut dyn Sink<DiffItem>,
) -> Result<Outcome> {
    let mut outcome = Outcome {
        compared: 1,
        different: u64::from(old.chunks != new.chunks),
        complete: true,
    };
    let mut seen = Names::default();
    if outcome.different != 0 {
        let mut known: Vec<_> = old.chunks.iter().map(|c| c.0).collect();
        known.sort_unstable();
        let pair = Pair {
            kind: "modified",
            names: (Some(old_name), new_name),
            ids: (Some(old_id), Some(new_id)),
            changes: pages::Changes {
                old_size: old.size,
                new_size: new.size,
                regions: vec![pages::Region { start: 0, old, new }],
            },
            places,
            store: Some(store),
            not_held: None,
        };
        let (ranges, ids) = pair.unmatched();
        let mut report = pair.report(opts, &mut seen, out);
        if opts.plain() {
            pair.table(&mut report, &ranges, limits)?
        } else {
            let absent = ids.iter().filter(|i| known.binary_search(i).is_err());
            pair.figures(&mut report, &ranges, (absent.count(), None), limits)?
        }
        outcome.complete = !report.partial
    }
    seen.check(opts)?;
    let show = |name: &str| rows::show(name.as_bytes(), usize::MAX);
    let same = format!("{} and {}", show(old_name), show(new_name));
    outcome.finish(opts, &same, out)?;
    Ok(outcome)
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
    fn differences(
        &self,
        revs: &[String],
        selected: &[String],
        opts: &DiffOptions,
        out: &mut dyn Sink<DiffItem>,
    ) -> Result<Outcome> {
        // Fewer than two commits means the working files or the index.
        let stored = |rev: &String| !rev.starts_with(':') || rev == crate::index::EMPTY;
        if revs.len() < 2 || !revs.iter().all(stored) {
            self.worktree()?
        }
        opts.check()?;
        if revs.len() > 2 {
            return Err(Error::invalid(
                "diff compares two revisions, or one with the working files",
            ));
        }
        let was = match revs.first() {
            // Without a lock, the working files are compared with the index.
            None if self.indexing()? => self.version(crate::index::INDEX)?,
            None => self.base()?,
            Some(rev) => self.version(rev)?,
        };
        let now = revs.get(1).map(|rev| self.version(rev)).transpose()?;
        let (old, stored) = (&was.tree, now.as_ref().map(|now| &now.tree));
        let mut names: BTreeSet<_> = old.keys().cloned().collect();
        if let Some(t) = stored {
            names.extend(t.keys().cloned())
        } else {
            names.extend(self.state.tracked.keys().cloned())
        }
        if !selected.is_empty() {
            let mut matched = BTreeSet::new();
            for p in selected {
                let spec = crate::paths::Pathspec::new(p)?;
                let mut found = names.iter().filter(|path| spec.matches(path)).peekable();
                if found.peek().is_none() {
                    return Err(Error::invalid(format!(
                        "{p} is in neither of the versions that are compared"
                    ))
                    .named("unknown-path")
                    .about(p.clone())
                    .next("list the files", "dvn status --json"));
                }
                matched.extend(found.cloned());
            }
            names = matched;
        }
        let mut outcome = Outcome {
            compared: names.len() as u64,
            different: 0,
            complete: true,
        };
        // As in Git: a file that both sides of a merge changed differs, whatever the
        // working file holds, as long as the working files or the index are compared.
        let current = match revs {
            [] => true,
            [old, new] => old == crate::index::HEAD && new == crate::index::INDEX,
            _ => false,
        };
        let mut open = match current {
            true => self.unmerged(),
            false => Vec::new(),
        };
        open.retain(|(p, _)| selected.is_empty() || selected.contains(p));
        outcome.different = open.len() as u64;
        let paint = Paint(opts.color);
        for (path, how) in &open {
            if let Some(each) = out.each() {
                let item = DiffItem::Unmerged {
                    path: path.clone(),
                    how: *how,
                };
                if each(item).is_break() {
                    return Err(crate::watch::cancelled());
                }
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
        if !open.is_empty() && !opts.json && out.each().is_none() {
            let line = "The sides of an unmerged file: dvn diff --ours, --theirs or --base";
            writeln!(out, "  {}", paint.soft(line))?
        }
        let mut seen = Names::default();
        // Rows are what is asked for most. The other views are for looking into how a file
        // is stored.
        let plain = opts.plain();
        // A historical summary needs no pack lookups unless it gives the IDs of
        // fixed files. Text does not show those IDs.
        let portable = self.profile == Profile::Fixed && (opts.json || out.each().is_some());
        let store = if stored.is_none() || opts.bytes || plain || portable {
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
                .filter(|((_, id), found)| {
                    matches!(found, Some(Ok(Some((found, _)))) if Some(*found) == *id)
                })
                .map(|((p, _), _)| p.to_string())
                .collect();
            names.retain(|p| !same.contains(p));
        }
        let mut old_ids = None;
        for p in names {
            let old_id = old.get(&p).copied();
            let mut scanned = None;
            let mut working_id = None;
            let new_id = if let Some(t) = stored {
                t.get(&p).copied()
            } else if self.state.tracked.contains_key(&p)
                && paths::inspect(&self.root, &p)?.is_some()
            {
                let mut builder = pages::Builder::new(self.profile, None);
                let mut public = portable.then(identity::FileId::new);
                let mut chunks = Vec::new();
                let earlier = old_id.map(|file| scan::Earlier {
                    manifests: &manifests,
                    file,
                    place: None,
                });
                let (size, _) = scan::scan(
                    &self.root,
                    &p,
                    self.profile,
                    shares.both(),
                    earlier,
                    |i, b| {
                        if let Some(file) = &mut public {
                            file.push(b)?;
                        }
                        chunks.push((i, b.len() as u32));
                        builder.push(i, b.len() as u32)
                    },
                )?;
                scanned = Some(Manifest { size, chunks });
                working_id = public.map(identity::FileId::finish).transpose()?;
                Some(builder.finish()?)
            } else {
                None
            };
            if old_id == new_id {
                continue;
            }
            let kind = match (old_id, new_id) {
                (None, _) => "added",
                (_, None) => "removed",
                _ => "modified",
            };
            let lacks = (
                was.lacks(old_id),
                now.as_ref().is_some_and(|now| now.lacks(new_id)),
            );
            let not_held = match lacks {
                // What was forgotten is told like what never came: the rest still compares.
                (true, _)
                    if !was.named && !old_id.is_some_and(|id| self.forgotten.contains(&id)) =>
                {
                    return Err(not_held(&p, &was.from));
                }
                (true, true) => Some("both"),
                (true, false) => Some("old"),
                (false, true) => Some("new"),
                (false, false) => None,
            };
            // Use the stored IDs for all lookups and comparisons. Only the report
            // names each version by the ID it would have in a Gear repository.
            let public = |file, missing: bool| match (file, &store) {
                (Some(id), _) if portable && missing && self.forgotten.contains(&id) => {
                    Ok::<_, Error>(match identity::forgotten(self, id)? {
                        Some(public) => (Some(public), Profile::Gear),
                        None => (file, Profile::Fixed),
                    })
                }
                (Some(id), Some(store)) if portable && !missing => {
                    Ok((Some(identity::stored(self, store, id)?), Profile::Gear))
                }
                _ => Ok((file, Profile::Gear)),
            };
            let (before, old_profile) = public(old_id, lacks.0)?;
            let (after, new_profile) = match working_id {
                Some(id) => (Some(id), Profile::Gear),
                None => public(new_id, lacks.1)?,
            };
            let ids = (before, after);
            if not_held.is_some() {
                let old_size = old_id.map(|id| was.bytes(self, &p, id)).transpose()?;
                let new_size = match (&scanned, new_id, &now) {
                    (Some(file), _, _) => file.size,
                    (_, Some(id), Some(now)) => now.bytes(self, &p, id)?,
                    _ => 0,
                };
                let pair = Pair {
                    kind,
                    names: (None, &p),
                    ids,
                    changes: pages::Changes {
                        old_size: old_size.unwrap_or(0),
                        new_size,
                        regions: Vec::new(),
                    },
                    places: (None, None),
                    store: None,
                    not_held,
                };
                outcome.different += 1;
                let mut report = pair.report(opts, &mut seen, &mut *out);
                report.head.profiles = (old_profile, new_profile);
                report.absent()?;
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
            let working = (stored.is_none() && new_id.is_some()).then(|| self.root.join(&p));
            let pair = Pair {
                kind,
                names: (None, &p),
                ids,
                changes,
                places: (None, working),
                store: store.as_ref(),
                not_held: None,
            };
            let (ranges, ids) = pair.unmatched();
            outcome.different += 1;
            let mut report = pair.report(opts, &mut seen, &mut *out);
            if plain {
                pair.table(&mut report, &ranges, shares.both())?;
                outcome.complete &= !report.partial;
                continue;
            }
            if !ids.is_empty() && old_ids.is_none() {
                let held = old.values().filter(|id| !was.lacks(Some(**id)));
                let mut files: Vec<_> = held.copied().collect();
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
            pair.figures(&mut report, &ranges, counts, shares.both())?;
            outcome.complete &= !report.partial
        }
        seen.check(opts)?;
        let same = crate::report::files(outcome.compared);
        outcome.finish(opts, &same, out)?;
        Ok(outcome)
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
            (table::xpt::LIBRARY, Some(Known::Xpt)),
            (table::xpt::LIBRARY_8, Some(Known::Xpt)),
            (&table::xpt::LIBRARY[..40], None),
            (b"\x72\x02\x01\x00", Some(Known::Stata)),
            (b"\x66\x00\x01\x00", Some(Known::Stata)),
            (b"\x6e\x01\x01\x00", Some(Known::Stata)),
            (b"\x70\x01\x01\x00", None),
            (b"\x66\x01\x01\x00", None),
            (b"PAR1\x15", Some(Known::Parquet)),
            (b"X\n\0\0\0\x03\0", Some(Known::Rds)),
            (b"RDX3\nX\n", Some(Known::Rds)),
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
