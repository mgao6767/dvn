use super::{Ask, Fields, Known, Least, Notes, telling};
use crate::{Result, diff::Gap, rows::mix};
use std::{collections::BTreeSet, ops::Range};

/// Rows of one version that a sample holds at most.
pub(super) const ROWS: usize = 1 << 15;

/// Values of one column that are kept to compare the columns of two versions.
pub(super) const VALUES: usize = 256;

/// Columns whose values are kept.
const COLUMNS: usize = 256;

/// A column with fewer values may hold the same ones although each row has another.
pub(super) const FEW: usize = 8;
pub(super) fn join(h: u64, next: u64) -> u64 {
    (h.rotate_left(23) ^ next).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

/// A hash of the values in some columns, with every bit as good as the others.
pub(super) fn hash(row: &[u64], columns: &[usize]) -> u64 {
    let h = columns.iter().fold(0, |h, &c| join(h, row[c]));
    mix(&h.to_le_bytes())
}

impl Least {
    pub(super) fn new() -> Self {
        Self {
            values: BTreeSet::new(),
            lately: [0; 64],
        }
    }
    pub(super) fn take(&mut self, value: u64) {
        let slot = &mut self.lately[value as usize % 64];
        if *slot == value {
            return;
        }
        *slot = value;
        self.insert(mix(&value.to_le_bytes()))
    }
    pub(super) fn insert(&mut self, hash: u64) {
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
pub(super) struct Sample {
    rows: Vec<(u64, u64)>,
    /// How many zero bits the hash of a row starts with to be kept.
    bits: u32,
}

impl Sample {
    pub(super) fn take(&mut self, hash: u64, at: u64) {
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
    pub(super) fn join(&mut self, mut other: Self) {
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
pub(super) fn once<T: Copy + Ord>(mut all: Vec<(u64, bool, T)>) -> Vec<(T, T)> {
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
pub(super) fn ordered<T: Copy + Ord>(mut pairs: Vec<(T, T)>) -> Vec<(T, T)> {
    let all = pairs.len();
    crate::diff::rising(&mut pairs);
    if pairs.len() * 4 < all * 3 {
        pairs.clear()
    }
    pairs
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
pub(super) const LEARN: usize = 1024;

/// Columns that are searched for values that only one row has, and pairs taken from them.
pub(super) const PROBES: usize = 64;
pub(super) const PROOFS: usize = 256;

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
