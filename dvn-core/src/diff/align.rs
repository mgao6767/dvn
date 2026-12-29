use std::ops::Range;

/// Rows are numbered without being asked if that reads no more than this much of a file.
pub(super) const NUMBERED: u64 = 1 << 30;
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
pub(super) fn myers<T: PartialEq>(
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
