//! Which rows of two versions belong together, told by the values that stayed the same.
//!
//! Nothing here decides whether rows are equal. It proposes places to cut and rows to
//! compare with each other. A bad proposal makes a report longer and never wrong, because
//! whoever asked compares everything in full. All of it follows from the rows alone, so it
//! is the same for every number of threads.
//!
//! Over a long distance, both versions are read once and a sample of their rows is kept:
//! those whose hash starts with enough zero bits. The same rows are then sampled on both
//! sides, however far they moved. If hardly any row has a partner, a column changed
//! everywhere. Small samples of the values of each column tell which ones, and the rows are
//! sampled again by the other columns.
use crate::{
    Result,
    diff::{Gap, Hashed, alone},
    rows::mix,
};
use std::{collections::BTreeSet, ops::Range};

/// Rows of one version that a sample holds at most.
const ROWS: usize = 1 << 15;
/// Values of one column that are kept to compare the columns of two versions.
const VALUES: usize = 256;
/// Columns whose values are kept.
const COLUMNS: usize = 256;
/// A column with fewer values may hold the same ones although each row has another.
const FEW: usize = 8;

fn join(h: u64, next: u64) -> u64 {
    (h.rotate_left(23) ^ next).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}
/// A hash of the values in some columns, with every bit as good as the others.
fn hash(row: &[u64], columns: &[usize]) -> u64 {
    let h = columns.iter().fold(0, |h, &c| join(h, row[c]));
    mix(&h.to_le_bytes())
}

/// The smallest hashes of the values of a column.
struct Least {
    values: BTreeSet<u64>,
    /// Values that came lately. Most columns repeat a few.
    lately: [u64; 64],
}
impl Least {
    fn new() -> Self {
        Self {
            values: BTreeSet::new(),
            lately: [0; 64],
        }
    }
    fn take(&mut self, value: u64) {
        let slot = &mut self.lately[value as usize % 64];
        if *slot == value {
            return;
        }
        *slot = value;
        self.insert(mix(&value.to_le_bytes()))
    }
    fn insert(&mut self, hash: u64) {
        let full = self.values.len() == VALUES;
        if full && self.values.last().is_some_and(|&last| hash >= last) {
            return;
        }
        if self.values.insert(hash) && full {
            self.values.pop_last();
        }
    }
    /// Values up to where both samples are complete: of the side with fewer, and of both.
    fn meet(&self, other: &Self) -> (usize, usize) {
        let end = |least: &Self| match least.values.len() {
            VALUES => *least.values.last().unwrap(),
            _ => u64::MAX,
        };
        let end = end(self).min(end(other));
        let count = |least: &Self| least.values.range(..=end).count();
        let both = self.values.range(..=end);
        let both = both.filter(|v| other.values.contains(v)).count();
        (count(self).min(count(other)), both)
    }
}
/// Rows by the hash of some columns, and where they are.
#[derive(Default)]
struct Sample {
    rows: Vec<(u64, u64)>,
    /// How many zero bits the hash of a row starts with to be kept.
    bits: u32,
}
impl Sample {
    fn take(&mut self, hash: u64, at: u64) {
        if hash.leading_zeros() >= self.bits {
            self.rows.push((hash, at));
            self.shrink()
        }
    }
    fn shrink(&mut self) {
        while self.rows.len() > ROWS {
            self.raise(self.bits + 1)
        }
    }
    fn raise(&mut self, bits: u32) {
        self.bits = bits;
        self.rows.retain(|(h, _)| h.leading_zeros() >= bits)
    }
    fn join(&mut self, mut other: Self) {
        let bits = self.bits.max(other.bits);
        self.raise(bits);
        other.raise(bits);
        self.rows.append(&mut other.rows);
        self.shrink()
    }
    /// Rows that both versions have once. Also how many the shorter version has.
    fn meet(mut self, mut other: Self) -> (Vec<(u64, u64)>, usize) {
        let bits = self.bits.max(other.bits);
        self.raise(bits);
        other.raise(bits);
        let fewer = self.rows.len().min(other.rows.len());
        let mut all: Vec<_> = self.rows.iter().map(|&(h, at)| (h, false, at)).collect();
        all.extend(other.rows.iter().map(|&(h, at)| (h, true, at)));
        (once(all), fewer)
    }
}
/// Places of what each side holds exactly once.
fn once<T: Copy + Ord>(mut all: Vec<(u64, bool, T)>) -> Vec<(T, T)> {
    all.sort_unstable();
    let runs = all.chunk_by(|a, b| a.0 == b.0);
    runs.filter_map(|run| match run {
        [(_, false, i), (_, true, j)] => Some((*i, *j)),
        _ => None,
    })
    .collect()
}

/// The longest list of pairs that is in order on both sides, or nothing if it lacks many.
/// Rows that belong together are in order. Those that only share a few values are not.
fn ordered<T: Copy + Ord>(mut pairs: Vec<(T, T)>) -> Vec<(T, T)> {
    let all = pairs.len();
    crate::diff::rising(&mut pairs);
    if pairs.len() * 4 < all * 3 {
        pairs.clear()
    }
    pairs
}

/// What to note about the rows of both versions.
pub(crate) struct Ask {
    /// Sets of columns by which rows are sampled.
    keys: Vec<Vec<usize>>,
    /// Columns whose values are sampled, from the first one on.
    values: usize,
}
impl Ask {
    /// Memory for the notes on one version.
    pub fn cost(&self) -> usize {
        self.keys.len() * ROWS * 32 + self.values * (VALUES * 16 + 512)
    }
}
/// What was noted about rows that follow each other in one version.
pub(crate) struct Notes {
    samples: Vec<Sample>,
    least: Vec<Least>,
}
impl Notes {
    pub fn new(ask: &Ask) -> Self {
        Self {
            samples: ask.keys.iter().map(|_| Sample::default()).collect(),
            least: (0..ask.values).map(|_| Least::new()).collect(),
        }
    }
    /// Note a row that starts at `at`, given a hash of each of its values.
    pub fn take(&mut self, ask: &Ask, at: u64, row: &[u64]) {
        for (sample, columns) in self.samples.iter_mut().zip(&ask.keys) {
            sample.take(hash(row, columns), at)
        }
        for (least, &value) in self.least.iter_mut().zip(row) {
            least.take(value)
        }
    }
    /// Add what was noted about the rows that come next.
    pub fn join(&mut self, next: Self) {
        for (sample, next) in self.samples.iter_mut().zip(next.samples) {
            sample.join(next)
        }
        for (least, next) in self.least.iter_mut().zip(next.least) {
            next.values.into_iter().for_each(|v| least.insert(v))
        }
    }
}

/// How far apart cuts may be.
#[derive(Clone, Copy)]
pub(crate) struct Steps {
    /// Where one version has more than this between two sampled rows, there is a cut at
    /// both of them, so that a block that came or went is a part of its own.
    pub jump: u64,
    /// Length of an ordinary part.
    pub stride: u64,
}
/// Memory for the notes on both versions, whatever is asked.
pub(crate) const MEMORY: usize = 2 * (2 * ROWS * 32 + COLUMNS * (VALUES * 16 + 512));
/// Places at which both versions are cut, and columns that tell rows apart.
pub(crate) type Cuts = (Vec<(u64, u64)>, Vec<usize>);
/// Places in two long ranges at which rows belong together, in order. `pass` reads all rows
/// of both, which have `width` values each. It may be asked twice. Also the columns by which
/// those rows were found, if others changed everywhere.
pub(crate) fn cuts(
    (x, y): (&Range<u64>, &Range<u64>),
    width: usize,
    steps: Steps,
    mut pass: impl FnMut(&Ask) -> Result<(Notes, Notes)>,
) -> Result<Cuts> {
    let only = |mut notes: Notes| notes.samples.pop().unwrap_or_default();
    let ask = Ask {
        keys: vec![(0..width).collect()],
        values: width.min(COLUMNS),
    };
    let (old, new) = pass(&ask)?;
    let (mut kept, mut many) = (Vec::new(), Vec::new());
    for (n, (a, b)) in old.least.iter().zip(&new.least).enumerate() {
        let (fewer, both) = a.meet(b);
        if both != 0 && both * 2 >= fewer {
            kept.push(n);
            if fewer >= FEW {
                many.push(n)
            }
        }
    }
    // Equal rows are a place to cut even where others moved.
    let (mut pairs, fewer) = only(old).meet(only(new));
    let mut by = Vec::new();
    crate::diff::rising(&mut pairs);
    if pairs.len() * 2 < fewer {
        let mut keys = vec![kept, many];
        keys.dedup();
        keys.retain(|key| !key.is_empty() && key.len() < width);
        if !keys.is_empty() {
            let ask = Ask { keys, values: 0 };
            let (old, new) = pass(&ask)?;
            let samples = old.samples.into_iter().zip(new.samples);
            for ((a, b), key) in samples.zip(ask.keys) {
                let found = ordered(a.meet(b).0);
                if found.len() > pairs.len() {
                    (pairs, by) = (found, key)
                }
            }
        }
    }
    let mut out = Vec::new();
    let mut last = (x.start, y.start);
    let mut before = last;
    let after = |a: (u64, u64), b: (u64, u64)| a.0 > b.0 && a.1 > b.1;
    let apart = |a: (u64, u64), b: (u64, u64), n: u64| a.0 - b.0 > n || a.1 - b.1 > n;
    for at in pairs {
        if !after(at, last) {
            continue;
        }
        if apart(at, before, steps.jump) {
            if after(before, last) {
                out.push(before)
            }
            out.push(at);
            last = at
        } else if apart(at, last, steps.stride) {
            out.push(at);
            last = at
        }
        before = at
    }
    if after(before, last) && apart((x.end, y.end), before, steps.jump) {
        out.push(before)
    }
    Ok((out, by))
}
/// The parts between these cuts.
pub(crate) fn parts(
    (x, y): (Range<u64>, Range<u64>),
    cuts: Vec<(u64, u64)>,
) -> impl Iterator<Item = (Range<u64>, Range<u64>)> {
    let mut last = (x.start, y.start);
    cuts.into_iter().chain([(x.end, y.end)]).map(move |at| {
        let part = (last.0..at.0, last.1..at.1);
        last = at;
        part
    })
}

/// Hashes of the values of some rows, which need not have equally many.
#[derive(Default)]
pub(crate) struct Fields {
    hashes: Vec<u64>,
    ends: Vec<usize>,
    /// Values that there can be.
    most: usize,
}
impl Fields {
    /// For so many rows of at most `most` values together.
    pub fn new(rows: usize, most: usize) -> Self {
        Self {
            hashes: Vec::new(),
            ends: Vec::with_capacity(rows),
            most,
        }
    }
    pub fn push(&mut self, row: impl IntoIterator<Item = u64>) {
        self.hashes.extend(row);
        self.ends.push(self.hashes.len());
        if self.ends.len() == 1 {
            // Most rows have as many as the first one.
            let all = self.hashes.len().saturating_mul(self.ends.capacity());
            let rest = all.min(self.most).saturating_sub(self.hashes.len());
            self.hashes.reserve(rest)
        }
    }
    fn len(&self) -> usize {
        self.ends.len()
    }
    fn row(&self, n: usize) -> &[u64] {
        let start = if n == 0 { 0 } else { self.ends[n - 1] };
        &self.hashes[start..self.ends[n]]
    }
}
/// Two rows that belong together.
pub(crate) struct Pair {
    pub old: usize,
    pub new: usize,
    /// Whether that is more than a guess from their neighbours: they agree in columns that
    /// tell rows apart, as other rows near them do.
    pub sure: bool,
}
/// Up to so many comparisons, the best way to pair rows is looked for.
const CELLS: usize = 1024;
/// Rows from which the columns that stayed the same are learned.
const LEARN: usize = 1024;
/// Columns that are searched for values that only one row has, and pairs taken from them.
const PROBES: usize = 64;
const PROOFS: usize = 256;

/// How many values two rows share, if they can be one row that changed: their first values
/// are equal, or half of all are.
fn likeness(a: &[u64], b: &[u64]) -> Option<usize> {
    let same = a.iter().zip(b).filter(|(x, y)| x == y).count();
    let first = a
        .first()
        .is_some_and(|x| b.first() == Some(x) && *x != mix(b""));
    (first || a.len() == b.len() && same * 2 >= a.len()).then_some(same)
}
/// Pair rows of which none equals the other side's in all columns, in their order.
pub(crate) fn partners(a: &Fields, b: &Fields, known: &mut Known) -> Vec<Pair> {
    let mut out = Vec::new();
    let (x, y) = (0..a.len(), 0..b.len());
    if x.is_empty() || y.is_empty() {
        return out;
    }
    let keys = match x.len().saturating_mul(y.len()) {
        0..=CELLS => None,
        _ => telling(a, b, known),
    };
    let Some((ka, kb, seen)) = keys else {
        near(a, b, x, y, &mut out);
        return out;
    };
    walk(
        &crate::rows::pairs_of(&ka, &kb, seen),
        (x.end, y.end),
        |part| match part {
            Part::Pair(old, new) => {
                if likeness(a.row(old), b.row(new)).is_some() {
                    out.push(Pair {
                        old,
                        new,
                        sure: true,
                    })
                }
            }
            Part::Gap(x, y) => near(a, b, x, y, &mut out),
        },
    );
    out
}
enum Part {
    Pair(usize, usize),
    Gap(Range<usize>, Range<usize>),
}
/// Go through the gaps between two lists and through the pairs around them, in order.
fn walk(gaps: &[Gap], ends: (usize, usize), mut each: impl FnMut(Part)) {
    let (mut i, mut j) = (0, 0);
    let end = (ends.0..ends.0, ends.1..ends.1);
    for (x, y) in gaps.iter().chain([&end]) {
        (i..x.start).for_each(|k| each(Part::Pair(k, j + k - i)));
        each(Part::Gap(x.clone(), y.clone()));
        (i, j) = (x.end, y.end)
    }
}
/// Pair rows between two sure pairs, or where there is none.
fn near(a: &Fields, b: &Fields, x: Range<usize>, y: Range<usize>, out: &mut Vec<Pair>) {
    if x.len().saturating_mul(y.len()) <= CELLS {
        return best(a, b, x, y, out);
    }
    // Too many for that. Their first values may tell.
    let first = |f: &Fields, rows: Range<usize>| -> Vec<u64> {
        rows.map(|n| f.row(n).first().copied().unwrap_or(0))
            .collect()
    };
    let gaps = crate::rows::pairs(&first(a, x.clone()), &first(b, y.clone()));
    let one = |out: &mut Vec<Pair>, old: usize, new: usize| {
        if likeness(a.row(old), b.row(new)).is_some() {
            out.push(Pair {
                old,
                new,
                sure: false,
            })
        }
    };
    walk(&gaps, (x.len(), y.len()), |part| match part {
        Part::Pair(i, j) => one(out, x.start + i, y.start + j),
        Part::Gap(u, v) => {
            let u = x.start + u.start..x.start + u.end;
            let v = y.start + v.start..y.start + v.end;
            if u.len().saturating_mul(v.len()) <= CELLS {
                best(a, b, u, v, out)
            } else if u.len() == v.len() {
                u.zip(v).for_each(|(i, j)| one(out, i, j))
            }
        }
    })
}
/// The pairs, in order, whose rows share the most. One pair that shares much counts for
/// more than two that share little.
fn best(a: &Fields, b: &Fields, x: Range<usize>, y: Range<usize>, out: &mut Vec<Pair>) {
    let (n, m) = (x.len(), y.len());
    if n == 0 || m == 0 {
        return;
    }
    let worth = |i: usize, j: usize| {
        let same = likeness(a.row(x.start + i), b.row(y.start + j))?;
        Some((same as u64 + 1).pow(2))
    };
    // What the rows from here on are worth.
    let mut sums = vec![0u64; (n + 1) * (m + 1)];
    let at = |i: usize, j: usize| i * (m + 1) + j;
    let mut pairs = vec![false; n * m];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            let apart = sums[at(i + 1, j)].max(sums[at(i, j + 1)]);
            let paired = worth(i, j).map(|w| w + sums[at(i + 1, j + 1)]);
            let pair = paired.is_some_and(|sum| sum >= apart);
            pairs[i * m + j] = pair;
            sums[at(i, j)] = if pair { paired.unwrap() } else { apart }
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if pairs[i * m + j] {
            out.push(Pair {
                old: x.start + i,
                new: y.start + j,
                sure: false,
            });
            i += 1;
            j += 1
        } else if sums[at(i + 1, j)] >= sums[at(i, j + 1)] {
            i += 1
        } else {
            j += 1
        }
    }
}
/// Columns that tell rows apart, as far as they are known.
pub(crate) struct Known<'a> {
    /// Those that did so all over both versions, or none.
    by: &'a [usize],
    /// Those that did so for the rows before these ones. They are tried first, which saves
    /// learning them again.
    lately: Vec<usize>,
}
impl<'a> Known<'a> {
    pub fn new(by: &'a [usize]) -> Self {
        Self {
            by,
            lately: by.to_vec(),
        }
    }
}
/// Hashes of old and of new rows.
type Keys = (Vec<u64>, Vec<u64>, Vec<Hashed>);
/// Hashes of the rows by columns that stayed the same and tell rows apart, and all of them
/// sorted.
fn telling(a: &Fields, b: &Fields, known: &mut Known) -> Option<Keys> {
    let width = a.row(0).len().min(b.row(0).len());
    if width < 2 {
        return None;
    }
    // The hashes, and how many rows they pair.
    let keys = |columns: &[usize]| -> (usize, Keys) {
        // A row with other columns is like no other row.
        let side = |f: &Fields, side: u64| -> Vec<u64> {
            let key = |n: usize| match f.row(n) {
                row if row.len() < width => hash(&[n as u64, side, u64::MAX], &[0, 1, 2]),
                row => hash(row, columns),
            };
            (0..f.len()).map(key).collect()
        };
        let (ka, kb) = (side(a, 0), side(b, 1));
        let seen = Hashed::all(&ka, &kb, 0..ka.len(), 0..kb.len());
        let count = ordered(alone(&seen, 0..ka.len())).len();
        (count, (ka, kb, seen))
    };
    let fit = |columns: &[usize]| !columns.is_empty() && columns.iter().all(|&c| c < width);
    let fewer = a.len().min(b.len());
    if fit(&known.lately) {
        let (count, keys) = keys(&known.lately);
        if count >= FEW && count * 4 >= fewer * 3 {
            return Some(keys);
        }
    }
    // A few rows show it, unless a longer block came or went right here.
    let mut most = LEARN;
    loop {
        let (x, y) = (a.len().min(most), b.len().min(most));
        let mut sets = stayed(a, b, (x, y), width);
        let sure = fit(known.by);
        if sure {
            sets.insert(0, known.by.to_vec())
        }
        let mut found: Option<(usize, usize, Keys)> = None;
        for (n, columns) in sets.iter().enumerate() {
            let (count, keys) = keys(columns);
            if count > found.as_ref().map_or(0, |f| f.0) {
                found = Some((count, n, keys))
            }
        }
        // By chance, a few rows have a partner in any columns that is in order. In those
        // that are known, one is enough: a block may have come or gone right after it.
        if let Some((count, n, keys)) = found
            && (sure && n == 0 || count >= FEW && count * 8 >= fewer)
        {
            known.lately = sets.swap_remove(n);
            return Some(keys);
        }
        if most >= a.len().max(b.len()) {
            return None;
        }
        most = usize::MAX
    }
}
/// Sets of columns that may have stayed the same, told by the first rows of both sides.
fn stayed(a: &Fields, b: &Fields, (x, y): (usize, usize), width: usize) -> Vec<Vec<usize>> {
    let full = |f: &Fields, n: &usize| f.row(*n).len() >= width;
    let probes = width.min(PROBES);
    let share = (PROOFS / probes).max(4);
    let (mut kept, mut many) = (Vec::new(), Vec::new());
    let mut proofs = BTreeSet::new();
    for probe in 0..probes {
        let c = probe * width / probes;
        let rows = (0..x)
            .filter(|n| full(a, n))
            .map(|n| (a.row(n)[c], false, n));
        let mut all: Vec<_> = rows.collect();
        all.extend(
            (0..y)
                .filter(|n| full(b, n))
                .map(|n| (b.row(n)[c], true, n)),
        );
        all.sort_unstable();
        // Values of the old side, of the new one, and of both.
        let (mut old, mut new, mut both) = (0, 0, 0);
        for run in all.chunk_by(|a, b| a.0 == b.0) {
            let (first, last) = (run[0].1, run[run.len() - 1].1);
            old += usize::from(!first);
            new += usize::from(last);
            both += usize::from(!first && last)
        }
        let fewer = old.min(new);
        if both != 0 && both * 2 >= fewer {
            kept.push(c);
            if fewer >= FEW {
                many.push(c)
            }
        }
        proofs.extend(once(all).into_iter().take(share))
    }
    // Rows that share a value no other row has, and at least half of all others with it.
    let mut votes = vec![0; width];
    let mut count = 0;
    for (i, j) in proofs {
        let (u, v) = (&a.row(i)[..width], &b.row(j)[..width]);
        let same = || (0..width).filter(|&c| u[c] == v[c]);
        if same().count() * 2 >= width {
            count += 1;
            same().for_each(|c| votes[c] += 1)
        }
    }
    let voted = (0..width).filter(|&c| count >= 3 && votes[c] * 4 >= count * 3);
    let mut sets = vec![voted.collect(), kept, many];
    sets.dedup();
    sets.retain(|set: &Vec<usize>| !set.is_empty());
    sets
}

#[cfg(test)]
mod tests {
    use super::*;

    fn random(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *state >> 20
    }
    /// Firms with a few rows each, a day, two amounts and two kinds.
    fn panel(rows: usize) -> Vec<Vec<u64>> {
        let mut s = 7;
        (0..rows)
            .map(|n| {
                let mut next = |below: u64| random(&mut s) % below;
                vec![
                    n as u64 / 40,
                    next(5000),
                    next(1 << 30),
                    next(3000),
                    next(4),
                    next(2),
                ]
            })
            .collect()
    }
    fn fields(rows: &[Vec<u64>]) -> Fields {
        let mut out = Fields::default();
        for row in rows {
            out.push(row.iter().map(|v| mix(&v.to_le_bytes())))
        }
        out
    }
    /// Rows by their number in the old version, with some columns changed in all of them.
    fn changed(
        rows: &[Vec<u64>],
        keep: impl Fn(usize) -> bool,
        columns: &[usize],
    ) -> (Vec<usize>, Vec<Vec<u64>>) {
        let kept: Vec<usize> = (0..rows.len()).filter(|&n| keep(n)).collect();
        let new = kept.iter().map(|&n| {
            let mut row = rows[n].clone();
            columns
                .iter()
                .for_each(|&c| row[c] = row[c] * 7 + 1_000_003);
            row
        });
        let new = new.collect();
        (kept, new)
    }
    #[test]
    fn rows_are_paired_by_the_columns_that_stayed() {
        let old = panel(600);
        type Keep = fn(usize) -> bool;
        let keeps: [Keep; 4] = [
            |_| true,
            |n| n % 97 != 5,
            |n| n * n % 10 < 4,
            |n| !(100..300).contains(&n),
        ];
        for keep in keeps {
            // One column, two of them, and all but the firm and the day.
            for columns in [&[2][..], &[3, 5], &[2, 3, 4, 5]] {
                let (kept, new) = changed(&old, keep, columns);
                let found = partners(&fields(&old), &fields(&new), &mut Known::new(&[]));
                let right = found.iter().filter(|p| kept[p.new] == p.old).count();
                assert_eq!(right, found.len(), "{columns:?}");
                assert!(right * 100 >= kept.len() * 98, "{columns:?}: {right}");
            }
        }
        // Rows that have nothing to do with each other have no sure partner.
        let mut other = panel(1200).split_off(600);
        other.iter_mut().for_each(|row| row[0] += 1000);
        let found = partners(&fields(&old), &fields(&other), &mut Known::new(&[]));
        assert!(found.iter().all(|p| !p.sure), "{}", found.len());
    }
    #[test]
    fn few_rows_are_paired_in_the_best_way() {
        let rows = |all: &[[u64; 4]]| fields(&all.iter().map(|r| r.to_vec()).collect::<Vec<_>>());
        let found = |a: &[[u64; 4]], b: &[[u64; 4]]| -> Vec<(usize, usize)> {
            partners(&rows(a), &rows(b), &mut Known::new(&[]))
                .iter()
                .map(|p| (p.old, p.new))
                .collect()
        };
        // The first row went and the second one changed.
        assert_eq!(
            found(&[[1, 5, 6, 7], [1, 8, 9, 3]], &[[1, 8, 9, 4]]),
            [(1, 0)]
        );
        // The same, and another row came.
        let new = [[1, 8, 9, 4], [1, 2, 2, 2]];
        assert_eq!(found(&[[1, 5, 6, 7], [1, 8, 9, 3]], &new), [(1, 0)]);
        assert_eq!(found(&[[1, 5, 6, 7]], &[[2, 5, 0, 0]]), []);
    }
    #[test]
    fn cuts_are_found_however_far_rows_moved() {
        let old = panel(100_000);
        let keeps: [&dyn Fn(usize) -> bool; 3] = [
            &|n| n >= 45_000,
            &|n| !(20_000..70_000).contains(&n) && n % 1000 != 1,
            &|n| n * n % 10 < 4,
        ];
        for keep in keeps {
            for columns in [&[][..], &[2], &[2, 5]] {
                let (kept, new) = changed(&old, keep, columns);
                let ranges = (0..old.len() as u64, 0..new.len() as u64);
                let steps = Steps {
                    jump: 2000,
                    stride: 5000,
                };
                let mut each = Vec::new();
                // The same whether the rows are noted at once or in pieces.
                for piece in [100_000, 7_001] {
                    let note = |ask: &Ask, rows: &[Vec<u64>]| {
                        let mut all = Notes::new(ask);
                        for (n, piece_of) in rows.chunks(piece).enumerate() {
                            let mut notes = Notes::new(ask);
                            for (k, row) in piece_of.iter().enumerate() {
                                let row: Vec<_> =
                                    row.iter().map(|v| mix(&v.to_le_bytes())).collect();
                                notes.take(ask, (n * piece + k) as u64, &row)
                            }
                            all.join(notes)
                        }
                        all
                    };
                    let pass = |ask: &Ask| Ok((note(ask, &old), note(ask, &new)));
                    each.push(cuts((&ranges.0, &ranges.1), 6, steps, pass).unwrap());
                }
                assert_eq!(each[0], each[1]);
                let found = &each[0];
                let (found, _) = found;
                assert!(found.len() >= 6, "{columns:?}: {}", found.len());
                assert!(found.iter().all(|&(a, b)| kept[b as usize] as u64 == a));
                // No part holds rows on both sides of a block that went.
                for (x, y) in parts(ranges.clone(), found.clone()) {
                    let gone = (x.end - x.start) as i64 - (y.end - y.start) as i64;
                    assert!(gone < 10_000 || y.end - y.start < 200, "{x:?} {y:?}");
                }
            }
        }
    }
}
