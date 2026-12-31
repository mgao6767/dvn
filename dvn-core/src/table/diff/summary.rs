//! Describe the differences independently of which rows and columns will be printed.
use super::{
    super::{
        layout,
        show::{self, VALUE},
    },
    Rows, Tables, Tally,
    columns::{called, name},
};
use crate::{
    report::{self, About, Counts, Summary},
    rows::{self, group},
};

/// Show the first names in a reader's note. Parquet can supply the
/// count without formatting the names that will be omitted.
pub(in crate::table) fn column_list(names: impl ExactSizeIterator<Item = String>) -> String {
    const LIMIT: usize = 12;
    let more = names.len().saturating_sub(LIMIT);
    let mut text = names.take(LIMIT).collect::<Vec<_>>().join(", ");
    if more != 0 {
        text.push_str(&format!(" and {} more", group(more as u64)))
    }
    text
}

pub(in crate::table) fn note_columns(notes: &mut Vec<String>, what: &str, names: Vec<String>) {
    if !names.is_empty() {
        notes.push(format!("{what}: {}", column_list(names.into_iter())))
    }
}

/// Columns without a partner, in the order in which each file stores them.
fn unmatched(all: &[(show::Column, Option<usize>)]) -> (Vec<usize>, Vec<usize>) {
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    for (column, _) in all {
        match (column.old, column.new) {
            (Some(i), None) => removed.push(i),
            (None, Some(j)) => added.push(j),
            _ => {}
        }
    }
    // The display puts removed columns next to their old neighbours, which may have moved.
    removed.sort_unstable();
    (removed, added)
}

impl Tables<'_> {
    /// What is to be said besides the rows.
    fn notes(&self, tally: &Tally<'_>, outside: (bool, bool), mut same: bool) -> Vec<String> {
        // Rows that count as equal or stand elsewhere differ as well.
        let rows = tally.rows() + tally.alike + u64::from(tally.moved);
        let mut notes = Vec::new();
        let columns = self.columns;
        let new = self.new.columns();
        let title = |&(i, j): &(usize, usize)| {
            let (was, now) = (&self.old.columns()[i], &new[j]);
            format!("{}->{}", name(was, VALUE), name(now, VALUE))
        };
        let renamed: Vec<String> = columns.renamed.iter().map(title).collect();
        if !renamed.is_empty() {
            notes.push(format!("compared under two names: {}", renamed.join(", ")))
        }
        let list = |which: &[usize]| rows::listed(which.iter().map(|&n| new[n].name.as_bytes()));
        for (what, names) in [
            ("of another type", list(&columns.types)),
            ("of another width", list(&columns.widths)),
        ] {
            if let Some(names) = names {
                notes.push(format!("columns {what}: {names}"));
                same = false
            }
        }
        let own = match (self.new.notes(rows), self.old.notes(rows)) {
            (Some(new), Some(old)) => Some([new, old].concat()),
            _ => None,
        };
        notes.extend(own.iter().flatten().cloned());
        if let Some(names) = list(&columns.skipped).filter(|_| own.is_none()) {
            let s = if columns.skipped.len() == 1 { "" } else { "s" };
            // Value labels are kept there as well.
            let text = match outside.1 {
                true => ", and the part of the file that holds them differs",
                false => "",
            };
            notes.push(format!(
                "the long strings in column{s} {names} are not compared{text}"
            ))
        }
        let marks = tally.marked;
        let marked = match (self.old.marked() || marks.0, self.new.marked() || marks.1) {
            (true, true) => Some("both versions mark"),
            (true, false) => Some("the old version marks"),
            (false, true) => Some("the new version marks"),
            _ => None,
        };
        notes.extend(marked.map(|who| {
            format!("{who} rows as deleted, and diff does not tell those from the others")
        }));
        let plain = same && columns.skipped.is_empty() && marked.is_none();
        if rows == 0 && own.is_none() {
            // Labels, for example, are kept outside the rows.
            let text = match plain {
                true => "no row differs, but other parts of the file do",
                false => "all other values in the rows are unchanged",
            };
            notes.push(text.into())
        }
        if tally.moved {
            notes.push(match tally.rows() {
                0 => "no row differs, but they are in another order".into(),
                _ => "rows that both versions have are in another order".into(),
            })
        }
        if let Some(most) = columns.tolerance {
            notes.extend(self.nearness(tally, most))
        }
        if (outside.0 || outside.1) && !(rows == 0 && plain) {
            notes.push(
                "the file also differs outside its rows (labels, dates), which is not compared"
                    .into(),
            )
        }
        notes
    }
    /// What a tolerance made of the differences.
    fn nearness(&self, tally: &Tally<'_>, most: f64) -> Vec<String> {
        let mut notes = Vec::new();
        let new = self.new.columns();
        let called = |n: usize| name(&new[self.columns.shared[n].new], VALUE);
        if tally.within.iter().any(|&n| n != 0) {
            let columns = rows::frequent(&tally.within, called).join(", ");
            notes.push(format!("equal within the tolerance of {most}: {columns}"))
        }
        if tally.alike != 0 {
            let s = if tally.alike == 1 { " has" } else { "s have" };
            notes.push(format!(
                "{} row{s} no other difference and {} not counted as changed",
                group(tally.alike),
                if tally.alike == 1 { "is" } else { "are" }
            ))
        }
        let mut far: Vec<(usize, f64)> = tally.largest.iter().copied().enumerate().collect();
        far.retain(|(_, far)| *far > 0.0);
        far.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        if !far.is_empty() {
            // Three digits say how large it is. JSON has all of them.
            let short = |v: f64| format!("{v:.2e}").parse().unwrap_or(v);
            let more = far.len().saturating_sub(8);
            let mut all: Vec<String> = far
                .iter()
                .take(8)
                .map(|&(n, v)| format!("{} {}", called(n), layout::plain(short(v), v)))
                .collect();
            if more != 0 {
                all.push(format!("{} more columns", group(more as u64)))
            }
            notes.push(format!("largest difference of a value: {}", all.join(", ")))
        }
        notes
    }

    pub(super) fn throughout(&self, tally: &Tally<'_>) -> bool {
        tally.added + tally.removed == 0
            && (tally.changed, tally.changed) == (self.old.count(), self.new.count())
            && rows::throughout(&tally.columns, tally.changed)
    }

    fn describe(
        &self,
        tally: &Tally<'_>,
        all: &[(show::Column, Option<usize>)],
    ) -> Vec<(show::Column, About)> {
        all.iter()
            .map(|&(c, pair)| {
                let type_of = |rows: &dyn Rows, n: Option<usize>| {
                    let holds = n.map(|n| rows.holds(n));
                    holds.filter(|holds| !holds.is_empty())
                };
                let names = called(&c, self.old, self.new);
                let near = pair.filter(|&n| self.columns.shared[n].near);
                let about = About {
                    name: names.name,
                    old_name: names.old,
                    types: (type_of(self.old, c.old), type_of(self.new, c.new)),
                    changed: pair.map(|n| tally.columns[n]),
                    within: near.map(|n| tally.within[n]),
                    largest: near.map(|n| tally.largest[n]).filter(|v| v.is_finite()),
                };
                (c, about)
            })
            .collect()
    }

    pub(super) fn summary(
        &self,
        tally: &Tally<'_>,
        outside: (bool, bool),
        all: &[(show::Column, Option<usize>)],
        throughout: bool,
        json: bool,
    ) -> Summary {
        let new = self.new.columns();
        let short = |n: usize| name(&new[self.columns.shared[n].new], VALUE);
        let changed_in = match (throughout, tally.changed) {
            (true, _) => Some(rows::everywhere(&tally.columns, tally.changed, short)),
            (_, 0) => None,
            _ => rows::changed_in(&tally.columns, short, tally.endings),
        };
        let (removed, added) = unmatched(all);
        let old = self.old.columns();
        let told = rows::came_and_went(
            rows::listed(added.iter().map(|&n| new[n].name.as_bytes())),
            rows::listed(removed.iter().map(|&n| old[n].name.as_bytes())),
        );
        let same = !all.iter().any(|(c, _)| c.differs());
        let mut notes = self.notes(tally, outside, same);
        if let ([i], [j]) = (&removed[..], &added[..])
            && !json
        {
            let was = name(&old[*i], usize::MAX);
            let now = name(&new[*j], usize::MAX);
            notes.push(report::hint((&was, *i), (&now, *j)))
        }
        let counts = (self.old.count(), self.new.count());
        Summary {
            format: self.new.coding().0.name(),
            compared: "rows",
            told: format!(
                "rows: {} added, {} removed, {} changed; {} row{}, {} column{}{told}",
                group(tally.added),
                group(tally.removed),
                group(tally.changed),
                match counts.0 == counts.1 {
                    true => group(counts.1),
                    false => format!("{} -> {}", group(counts.0), group(counts.1)),
                },
                if counts == (1, 1) { "" } else { "s" },
                group(new.len() as u64),
                if new.len() == 1 { "" } else { "s" }
            ),
            counts: Some(Counts {
                added: tally.added,
                removed: tally.removed,
                changed: tally.changed,
            }),
            rows: Some(counts),
            changed_in,
            notes,
            columns: self.describe(tally, all),
        }
    }
}
