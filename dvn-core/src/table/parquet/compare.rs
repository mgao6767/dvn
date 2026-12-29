use super::{
    super::{
        diff::Answer,
        parquet_rows::{self, LARGE, LIMIT, READER, SMALL, Stretches, WINDOW},
        parquet_table::Opens,
    },
    Compared, Match, PART, Pair,
    footer::{Chunk, Footer, Path},
};
use crate::{
    Result,
    diff::Span,
    rows::{Text, lead},
};
use std::cmp::Ordering;

/// Match columns by path, besides those that are `renamed`. If several have the same one,
/// they are taken in their order.
pub(super) fn pair(old: &[Path<'_>], new: &[Path<'_>], renamed: &[(usize, usize)]) -> Match {
    let names = |a: &Path<'_>, b: &Path<'_>| -> Ordering {
        a.iter().map(|n| n.name).cmp(b.iter().map(|n| n.name))
    };
    let sorted = |all: &[Path<'_>], new: bool| {
        let taken = |n: &usize| renamed.iter().any(|p| *n == if new { p.1 } else { p.0 });
        let mut order: Vec<usize> = (0..all.len()).filter(|n| !taken(n)).collect();
        order.sort_by(|&i, &j| names(&all[i], &all[j]));
        order
    };
    let (x, y) = (sorted(old, false), sorted(new, true));
    let (mut i, mut j) = (0, 0);
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    let both = |&(old, new): &(usize, usize)| Pair {
        old,
        new,
        differs: 0,
        values: None,
    };
    let mut pairs: Vec<Pair> = renamed.iter().map(both).collect();
    while i < x.len() || j < y.len() {
        let order = match (x.get(i), y.get(j)) {
            (Some(&a), Some(&b)) => names(&old[a], &new[b]),
            (Some(_), None) => Ordering::Less,
            _ => Ordering::Greater,
        };
        match order {
            Ordering::Less => removed.push(x[i]),
            Ordering::Greater => added.push(y[j]),
            Ordering::Equal => pairs.push(both(&(x[i], y[j]))),
        }
        i += usize::from(order.is_le());
        j += usize::from(order.is_ge());
    }
    pairs.sort_unstable_by_key(|p| p.new);
    added.sort_unstable();
    removed.sort_unstable();
    Match {
        pairs,
        added,
        removed,
    }
}

/// Whether two chunks hold the same bytes, stored in the same way.
pub(super) fn equal<T: Text>(old: &mut T, new: &mut T, x: &Chunk, y: &Chunk) -> Result<bool> {
    let len = x.at.end - x.at.start;
    Ok(x.codec == y.codec
        && len == y.at.end - y.at.start
        && lead(old, new, x.at.clone(), y.at.clone())? == len)
}

/// Compare the columns in the row groups that have the same place and number of rows.
pub(super) fn compare<T: Text + Send>(
    (a, b): (&Footer<'_>, &Footer<'_>),
    open: &Opens<'_, T>,
    pairs: &mut [Pair],
    limits: (usize, usize),
) -> Result<Compared> {
    let (mut old, mut new) = (open(false)?, open(true)?);
    let aligned = a.groups == b.groups;
    let groups = a.groups.iter().zip(&b.groups);
    let groups = groups.take_while(|(x, y)| x == y).count();
    let mut found = Compared {
        groups,
        same: groups,
        moved: !aligned && groups == 0,
        rows: Stretches::with(WINDOW),
    };
    // The row groups in which the bytes of each column differ.
    let mut which = vec![Vec::new(); pairs.len()];
    for n in 0..groups {
        let mut changed = 0;
        for (pair, which) in pairs.iter_mut().zip(&mut which) {
            let (x, y) = (a.chunk(n, pair.old), b.chunk(n, pair.new));
            if equal(&mut old, &mut new, x, y)? {
                continue;
            }
            found.same = found.same.min(n);
            pair.differs += 1;
            which.push(n);
            changed += 1
        }
        // Where most columns differ, rows may have come in, which shifts all that follow.
        // That says nothing about any one of them.
        if !aligned && 2 * changed > pairs.len() {
            found.moved = true;
            return Ok(found);
        }
    }
    let mut jobs = Vec::new();
    for (k, (pair, which)) in pairs.iter().zip(which).enumerate() {
        // Under another type, equal bytes are other values.
        let all = a.columns[pair.old] != b.columns[pair.new];
        let which = if all { (0..groups).collect() } else { which };
        let place = (k, pair.old, pair.new);
        let (mut some, mut size) = (Vec::new(), 0);
        for n in which {
            let at = &a.chunk(n, pair.old).at;
            size += at.end - at.start;
            some.push(n);
            if size >= PART {
                jobs.push((place, std::mem::take(&mut some)));
                size = 0
            }
        }
        if !some.is_empty() {
            jobs.push((place, some))
        }
    }
    let run = |((_, i, j), groups): &((usize, usize, usize), Vec<usize>), limit| {
        let (old, new) = ((a, open(false)?, *i), (b, open(true)?, *j));
        parquet_rows::compare(old, new, groups.iter().copied(), limit)
    };
    crate::parallel::ordered(
        limits,
        |_| 2 * READER,
        |job| Ok((run(&job, SMALL)?, job)),
        |(mut values, job)| {
            let pair = &mut pairs[job.0.0];
            // The first reason counts, whichever worker was faster.
            if let Some(Err(_)) = pair.values {
                return Ok(());
            }
            if values.as_ref().err() == Some(&LARGE) {
                values = run(&job, LIMIT)?
            }
            pair.values = Some(values.map(|values| {
                let rows = std::mem::take(&mut found.rows);
                found.rows = rows.join(values.rows);
                values.changed + pair.values.and_then(Answer::ok).unwrap_or(0)
            }));
            Ok(())
        },
        |push| jobs.into_iter().try_for_each(push),
    )?;
    Ok(found)
}

/// All rows but those in equal row groups at the start and at the end of both versions.
/// `flat` are the columns that are compared.
pub(super) fn suspects<T: Text>(
    (a, old): (&Footer<'_>, &mut T),
    (b, new): (&Footer<'_>, &mut T),
    flat: &[(usize, usize)],
) -> Result<Span> {
    let mut rows = (0..a.rows, 0..b.rows);
    if flat.iter().any(|&(i, j)| a.columns[i] != b.columns[j]) {
        return Ok(rows);
    }
    let mut equal = |n: usize, m: usize| -> Result<bool> {
        if a.groups[n] != b.groups[m] {
            return Ok(false);
        }
        for &(i, j) in flat {
            if !self::equal(old, new, a.chunk(n, i), b.chunk(m, j))? {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let least = a.groups.len().min(b.groups.len());
    let mut first = 0;
    while first < least && equal(first, first)? {
        rows.0.start += a.groups[first];
        rows.1.start += b.groups[first];
        first += 1
    }
    let mut last = 0;
    while last < least - first {
        let (n, m) = (a.groups.len() - 1 - last, b.groups.len() - 1 - last);
        if !equal(n, m)? {
            break;
        }
        rows.0.end -= a.groups[n];
        rows.1.end -= b.groups[m];
        last += 1
    }
    Ok(rows)
}
