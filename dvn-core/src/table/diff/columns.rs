//! Pair columns by name and identify byte ranges that may have changed.
use super::{
    super::{
        layout::{Column, Format, Kind, Layout},
        reader::{Decode, Schema},
        show,
    },
    Columns, Pair, Version,
    display::SKIPPED,
};
use crate::{
    DiffOptions, Result,
    diff::Span,
    list::Pick,
    report::{self, Report},
    rows::{self, Text},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// One value of a changed cell, as text of any length.
pub(super) fn full(from: &mut dyn Decode, row: u64, column: usize, cell: &[u8]) -> Result<String> {
    Ok(match plain(from, row, column, cell)? {
        value if value.is_empty() => "\"\"".into(),
        value => value,
    })
}
pub(super) fn plain(from: &mut dyn Decode, row: u64, column: usize, cell: &[u8]) -> Result<String> {
    match from.columns()[column].kind {
        Kind::Other => Ok(SKIPPED.into()),
        _ => from.show(row, column, cell),
    }
}
pub(crate) fn place(column: &Column) -> Range<usize> {
    column.start as usize..column.start as usize + column.width as usize
}
pub(super) fn name(column: &Column, most: usize) -> String {
    rows::show(column.name.as_bytes(), most)
}

/// The name of a column in full.
pub(super) fn named(column: &show::Column, old: &dyn Schema, new: &dyn Schema) -> String {
    match *column {
        show::Column { new: Some(n), .. } => name(&new.columns()[n], usize::MAX),
        show::Column { old: n, .. } => {
            n.map_or(String::new(), |n| name(&old.columns()[n], usize::MAX))
        }
    }
}

/// The same under both names, if it has two.
pub(super) fn called(column: &show::Column, old: &dyn Schema, new: &dyn Schema) -> report::Called {
    let now = named(column, old, new);
    let was = column.old.map(|n| name(&old.columns()[n], usize::MAX));
    report::Called {
        old: was.filter(|was| *was != now),
        name: Some(now),
    }
}

/// The places of columns with the same name in both versions, in the order of the old one,
/// and those that are `renamed`. A file should not use a name twice. If it does, the first
/// one goes with the first one, and so on.
pub(crate) fn matched<N: Ord>(
    old: &[N],
    new: &[N],
    renamed: &[(usize, usize)],
) -> Vec<(usize, usize)> {
    let list = |all: &[N], taken: BTreeSet<usize>| {
        let mut left: Vec<usize> = (0..all.len()).filter(|n| !taken.contains(n)).collect();
        left.sort_by(|&a, &b| all[a].cmp(&all[b]));
        left
    };
    let x = list(old, renamed.iter().map(|p| p.0).collect());
    let y = list(new, renamed.iter().map(|p| p.1).collect());
    let mut pairs = renamed.to_vec();
    let (mut i, mut j) = (0, 0);
    while let (Some(&a), Some(&b)) = (x.get(i), y.get(j)) {
        let order = old[a].cmp(&new[b]);
        if order.is_eq() {
            pairs.push((a, b))
        }
        i += usize::from(order.is_le());
        j += usize::from(order.is_ge())
    }
    pairs.sort_unstable();
    pairs
}

impl Columns {
    /// All columns to show, with the place in `shared` of those that are compared.
    pub(super) fn all(
        &self,
        old: &dyn Schema,
        new: &dyn Schema,
    ) -> Vec<(show::Column, Option<usize>)> {
        let counts = (old.columns().len(), new.columns().len());
        let shared = self.shared.iter().enumerate();
        let compared: BTreeMap<usize, usize> = shared.map(|(n, pair)| (pair.new, n)).collect();
        let pair = |c: &show::Column| c.new.and_then(|new| compared.get(&new).copied());
        let all = show::columns(counts, &self.places);
        all.into_iter().map(|c| (c, pair(&c))).collect()
    }
    /// The changes to list.
    pub(super) fn pick(&self, opts: &DiffOptions, old: &dyn Schema, new: &dyn Schema) -> Pick {
        if opts.changed_in.is_empty() {
            return Pick::new(opts, None);
        }
        let all = self.all(old, new);
        let names: Vec<_> = all.iter().map(|(c, _)| called(c, old, new)).collect();
        let within = Report::within(opts, &names);
        Pick::new(
            opts,
            within.map(|within| within.into_iter().filter_map(|c| all[c].1).collect()),
        )
    }
    /// Match columns by name, besides those that are `renamed`.
    pub(super) fn find(old: &dyn Schema, new: &dyn Schema, renamed: Vec<(usize, usize)>) -> Self {
        let (all, others) = (old.columns(), new.columns());
        let names = |columns: &[Column]| columns.iter().map(|c| c.name.clone()).collect();
        let (was, now): (Vec<_>, Vec<_>) = (names(all), names(others));
        let places = matched(&was, &now, &renamed);
        let alike = old.coding() == new.coding();
        let mut found = Self {
            line_breaks: old.line_breaks() && new.line_breaks(),
            shared: Vec::new(),
            spans: Vec::new(),
            loose: Vec::new(),
            places,
            types: Vec::new(),
            widths: Vec::new(),
            skipped: Vec::new(),
            renamed,
            tolerance: None,
            numbers: false,
            still: alike && old.width() == new.width(),
        };
        for n in 0..found.places.len() {
            let (i, j) = found.places[n];
            let (a, b) = (&all[i], &others[j]);
            if a.kind != b.kind {
                found.types.push(j)
            } else if a.width != b.width && !old.holds(i).is_empty() {
                found.widths.push(j)
            }
            if a.kind == Kind::Other || b.kind == Kind::Other {
                found.skipped.push(j);
                continue;
            }
            let same = alike
                && a.width == b.width
                && a.kind == b.kind
                && !old.indirect(i)
                && !new.indirect(j);
            found.still &= same && a.start == b.start;
            // A layout does not tell whether a Stata date of four bytes is an integer.
            let stata = matches!(
                old.coding().0,
                Format::Stata | Format::StataOld | Format::StataEarly
            );
            let vague = stata && a.kind == Kind::Date && a.width == 4;
            let direct = same && !vague;
            let exact = direct && !old.aliases(i) && !new.aliases(j);
            if exact {
                let (x, y, n) = (a.start as usize, b.start as usize, a.width as usize);
                match found.spans.last_mut() {
                    Some(last) if last.0 + last.2 == x && last.1 + last.2 == y => last.2 += n,
                    _ => found.spans.push((x, y, n)),
                }
            } else {
                found.loose.push(found.shared.len())
            }
            found.shared.push(Pair {
                old: i,
                new: j,
                was: place(a),
                now: place(b),
                exact,
                direct,
                near: false,
            });
        }
        found
    }
    /// The places in `shared` of the columns by which rows are paired, or why they cannot
    /// be.
    pub(super) fn keys(
        &self,
        opts: &DiffOptions,
        old: &dyn Schema,
        new: &dyn Schema,
    ) -> std::result::Result<Vec<usize>, String> {
        if opts.key.is_empty() {
            return Ok(Vec::new());
        }
        let all = self.all(old, new);
        let names: Vec<_> = all.iter().map(|(c, _)| called(c, old, new)).collect();
        let mut keys = Vec::new();
        for name in &opts.key {
            let c = match report::find(name, &names)[..] {
                [] => return Err(format!("the table has no column {name:?} for the key")),
                [c] => c,
                _ => return Err(report::several(name)),
            };
            let (column, pair) = all[c];
            match (pair, column.old, column.new) {
                (Some(pair), ..) if keys.contains(&pair) => {}
                (Some(pair), ..) => keys.push(pair),
                (_, None, _) => {
                    return Err(format!(
                        "the old version has no column {name:?} for the key"
                    ));
                }
                (_, _, None) => {
                    return Err(format!(
                        "the new version has no column {name:?} for the key"
                    ));
                }
                _ => {
                    return Err(format!(
                        "the values of the column {name:?} cannot be compared"
                    ));
                }
            }
        }
        Ok(keys)
    }
    /// Take numbers for equal that are no further apart than this, but not those of a key.
    pub(super) fn loosen(
        &mut self,
        tolerance: f64,
        keys: &[usize],
        old: &dyn Schema,
        new: &dyn Schema,
    ) {
        self.tolerance = Some(tolerance);
        let number = |holds| matches!(holds, "number" | "");
        for (n, pair) in self.shared.iter_mut().enumerate() {
            pair.near =
                number(old.holds(pair.old)) && number(new.holds(pair.new)) && !keys.contains(&n)
        }
    }
}

/// The parts of both tables in which rows may differ. Between them, rows lie at the
/// same places within stretches of equal bytes.
pub(super) fn suspects(old: &Layout, new: &Layout, ranges: &[Span]) -> Vec<Span> {
    let mut out = Vec::new();
    let mut push = |x: Range<u64>, y: Range<u64>| {
        if !x.is_empty() || !y.is_empty() {
            out.push((x, y))
        }
    };
    let end = (old.size..old.size, new.size..new.size);
    let (mut p, mut q) = (0, 0);
    let mut from = (0, 0);
    for (x, y) in ranges.iter().chain([&end]) {
        if let Some((u, v)) = same(old, new, from.0..x.start, from.1..y.start)
            && u.start >= p
            && v.start >= q
        {
            push(p..u.start, q..v.start);
            (p, q) = (u.end, v.end)
        }
        from = (x.end, y.end)
    }
    push(p..old.rows.max(p), q..new.rows.max(q));
    out
}

/// The rows within two stretches that hold the same bytes. None if there are none, or
/// if the rows are not at the same places in both, so that their bytes differ in
/// meaning.
pub(super) fn same(old: &Layout, new: &Layout, x: Range<u64>, y: Range<u64>) -> Option<Span> {
    fn within(layout: &Layout, bytes: &Range<u64>) -> Range<u64> {
        let first = layout.row_at(bytes.start);
        let cut = layout.block(first, 1);
        let cut = cut.is_some_and(|block| block.offset < bytes.start);
        first + u64::from(cut)..layout.row_at(bytes.end).min(layout.rows)
    }
    if x.start > x.end || y.start > y.end || x.end - x.start != y.end - y.start {
        return None;
    }
    let (u, v) = (within(old, &x), within(new, &y));
    if u.is_empty() || v.is_empty() || u.end - u.start != v.end - v.start {
        return None;
    }
    let mut done = 0;
    while done < u.end - u.start {
        let left = u.end - u.start - done;
        let a = old.block(u.start + done, left)?;
        let b = new.block(v.start + done, left)?;
        let n = a.rows.min(b.rows);
        if n == 0 || a.offset.checked_sub(x.start)? != b.offset.checked_sub(y.start)? {
            return None;
        }
        done += n
    }
    Some((u, v))
}

/// Whether the files differ before their rows, and after them.
pub(super) fn outside<T: Text>(
    old: &mut Version<'_, T>,
    new: &mut Version<'_, T>,
) -> Result<(bool, bool)> {
    let (Some(a), Some(b)) = (old.rows(), new.rows()) else {
        return Ok((true, true));
    };
    let ends = (old.layout.size, new.layout.size);
    let after = match (&old.long, &new.long) {
        (Some(old), Some(new)) => (old.end, new.end),
        _ => (a.end, b.end),
    };
    let mut differ = |x: Range<u64>, y: Range<u64>| differ(old.text, new.text, x, y);
    Ok((
        differ(0..a.start, 0..b.start)?,
        differ(after.0..ends.0, after.1..ends.1)?,
    ))
}

/// Whether two stretches hold other bytes.
pub(in crate::table) fn differ<T: Text>(
    old: &mut T,
    new: &mut T,
    x: Range<u64>,
    y: Range<u64>,
) -> Result<bool> {
    let len = x.end.saturating_sub(x.start);
    Ok(len != y.end.saturating_sub(y.start) || rows::lead(old, new, x, y)? != len)
}

/// Whether equal bytes at the same place in a row hold equal values in both versions.
pub(crate) fn still(old: &dyn Schema, new: &dyn Schema, opts: &DiffOptions) -> bool {
    let renamed = report::renames(opts, &names(old), &names(new));
    // If names are wrong, `compare` says so.
    Columns::find(old, new, renamed.unwrap_or_default()).still && opts.key.is_empty()
}

/// The names of all columns, as they are shown.
pub(super) fn names(rows: &dyn Schema) -> Vec<String> {
    let columns = rows.columns().iter();
    columns.map(|c| name(c, usize::MAX)).collect()
}
