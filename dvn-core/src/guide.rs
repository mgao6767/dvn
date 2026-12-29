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

mod sample;

use crate::diff::{Hashed, alone};
use sample::{FEW, LEARN, PROBES, PROOFS, ROWS, Sample, VALUES, hash, once, ordered};
use std::collections::BTreeSet;

pub(crate) use sample::{Cuts, MEMORY, Steps, cuts, partners, parts};

/// The smallest hashes of the values of a column.
struct Least {
    values: BTreeSet<u64>,
    /// Values that came lately. Most columns repeat a few.
    lately: [u64; 64],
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
mod tests;
