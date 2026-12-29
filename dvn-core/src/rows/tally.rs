use super::print::show;
use super::{
    Form, Row, Tally,
    fields::{Names, content},
    group,
    print::{last_line, listed, write},
};
use crate::{
    DiffOptions, Result,
    list::{Entry, Kept, Pick},
    report::About,
    table::show::{Column, Mark, VALUE},
};
use std::collections::BTreeSet;

/// Columns that are counted apart.
const COUNTED: usize = 4096;

/// Rows that are shown as examples where every row changed in the same way.
pub(crate) const EXAMPLES: usize = 5;

/// Two texts that differ, in at most `most` characters each that differ as well. If the
/// first ones are the same, these are the ones around the first difference.
pub(crate) fn differing(a: &[u8], b: &[u8], most: usize) -> (String, String) {
    let (x, y) = (show(a, most), show(b, most));
    if x != y {
        return (x, y);
    }
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let mut from = same.saturating_sub(16);
    // Not within a character.
    while from > 0 && same - from < 20 && a.get(from).is_some_and(|b| b & 0xc0 == 0x80) {
        from -= 1
    }
    let cut = |text: String| {
        if from == 0 {
            text
        } else {
            format!("…{text}")
        }
    };
    let (a, b) = (&a[from..], &b[from..]);
    let (x, y) = (show(a, most), show(b, most));
    if x != y {
        return (cut(x), cut(y));
    }
    // One of them holds as text what stands for a byte in the other.
    (cut(write(a, most, true)), cut(write(b, most, true)))
}

/// Whether a text has more characters than these.
pub(crate) fn longer(bytes: &[u8], most: usize) -> bool {
    let count =
        |chunk: std::str::Utf8Chunk<'_>| chunk.valid().chars().count() + chunk.invalid().len();
    bytes.len() > most && bytes.utf8_chunks().map(count).sum::<usize>() > most
}

impl Tally {
    pub fn take(&mut self, row: Row<'_>, form: &Form, pick: &Pick) {
        self.bytes.0 += row.old.end - row.old.start;
        self.bytes.1 += row.new.end - row.new.start;
        let net = self.added as i64 - self.removed as i64;
        let open = |line: &[u8]| !line.is_empty() && !line.ends_with(b"\n");
        self.open.0 |= open(row.was);
        self.open.1 |= open(row.now);
        let (mark, picked) = match (row.was.is_empty(), row.now.is_empty()) {
            (false, true) => {
                self.removed += 1;
                (Mark::Removed, pick.takes(Mark::Removed, |_| false))
            }
            (true, _) => {
                self.added += 1;
                (Mark::Added, pick.takes(Mark::Added, |_| false))
            }
            (false, false) => {
                self.changed += 1;
                (Mark::Changed, self.compare(row.was, row.now, form, pick))
            }
        };
        if picked {
            let entry = Entry {
                n: self.rows(),
                mark,
                old: row.old,
                new: row.new,
                net,
            };
            self.found.take(pick, entry)
        }
    }
    /// Count the columns in which a row changed. Tells whether the row is to be listed.
    fn compare(&mut self, was: &[u8], now: &[u8], form: &Form, pick: &Pick) -> bool {
        let rows = (
            form.split(was, form.counts.0),
            form.split(now, form.counts.1),
        );
        let mark = Mark::Changed;
        let (Some(was), Some(now)) = rows else {
            if form.shared.is_none() && content(was) == content(now) {
                self.endings += 1;
                return pick.endings && pick.takes(mark, |_| false);
            }
            self.reshaped += u64::from(!form.whole);
            return pick.takes(mark, |_| false);
        };
        let mut differs = false;
        let mut late = false;
        for (_, j) in form.places.iter().filter(|&&(i, j)| was[i] != now[j]) {
            // All later columns share a count, which a row raises once.
            let count = (*j).min(COUNTED);
            if self.columns.len() <= count {
                self.columns.resize(count + 1, 0)
            }
            self.columns[count] += u64::from(!late);
            late |= count == COUNTED;
            differs = true
        }
        if !differs {
            self.endings += 1;
            return pick.endings && pick.takes(mark, |_| false);
        }
        let place = |j: &usize| form.places.iter().find(|(_, new)| new == j);
        pick.takes(mark, |j| place(j).is_some_and(|&(i, j)| was[i] != now[j]))
    }
    /// Append what was found in the next part of the file.
    pub fn join(&mut self, part: Tally, pick: &Pick, kept: &mut Kept) -> Result<()> {
        let net = self.added as i64 - self.removed as i64;
        kept.join(part.found, pick, self.rows(), net)?;
        self.added += part.added;
        self.removed += part.removed;
        self.changed += part.changed;
        self.reshaped += part.reshaped;
        self.endings += part.endings;
        self.bytes.0 += part.bytes.0;
        self.bytes.1 += part.bytes.1;
        self.open.0 |= part.open.0;
        self.open.1 |= part.open.1;
        if self.columns.len() < part.columns.len() {
            self.columns.resize(part.columns.len(), 0)
        }
        for (all, n) in self.columns.iter_mut().zip(part.columns) {
            *all += n
        }
        Ok(())
    }
    pub fn rows(&self) -> u64 {
        self.added + self.removed + self.changed
    }
    pub(super) fn throughout(&self) -> bool {
        self.all && self.added + self.removed == 0 && throughout(&self.columns, self.changed)
    }
}

/// Whether each column that changed did so in every one of the changed rows, and there are
/// more of those than examples.
pub(crate) fn throughout(columns: &[u64], changed: u64) -> bool {
    changed > EXAMPLES as u64
        && columns.len() <= COUNTED
        && columns.iter().any(|&n| n != 0)
        && columns.iter().all(|&n| n == 0 || n == changed)
}

/// That these columns changed in all rows. `name` gives a name or a number.
pub(crate) fn everywhere(columns: &[u64], rows: u64, name: impl Fn(usize) -> String) -> String {
    let changed: Vec<usize> = (0..columns.len()).filter(|&n| columns[n] != 0).collect();
    let mut names: Vec<String> = changed.iter().take(8).map(|&n| name(n)).collect();
    if changed.len() > 8 {
        names.push(format!("{} more", group(changed.len() as u64 - 8)))
    }
    let s = if changed.len() == 1 { "" } else { "s" };
    format!(
        "column{s} {} changed in all {} rows",
        names.join(", "),
        group(rows)
    )
}

/// How many rows changed in each column, the most frequent first.
pub(crate) fn frequent(columns: &[u64], name: impl Fn(usize) -> String) -> Vec<String> {
    let mut found: Vec<_> = columns
        .iter()
        .enumerate()
        .filter(|(_, count)| **count != 0)
        .collect();
    found.sort_by_key(|&(n, count)| (std::cmp::Reverse(*count), n));
    let mut parts: Vec<String> = found
        .iter()
        .take(8)
        .map(|&(n, count)| format!("{} ({})", name(n), group(*count)))
        .collect();
    if found.len() > 8 {
        parts.push(format!("{} more columns", group(found.len() as u64 - 8)))
    }
    parts
}

/// The columns that changed and how often only the line break changed.
pub(crate) fn changed_in(
    columns: &[u64],
    name: impl Fn(usize) -> String,
    endings: u64,
) -> Option<String> {
    let mut parts = frequent(columns, name);
    if endings != 0 {
        parts.push(format!("the line break only ({})", group(endings)))
    }
    (!parts.is_empty()).then(|| format!("changed in: {}", parts.join(", ")))
}

/// Changes of the line break that would be listed with --full.
pub(crate) fn silent(opts: &DiffOptions, endings: u64) -> u64 {
    match opts.changed_in.is_empty() && opts.only.is_none_or(|m| m == Mark::Changed) {
        true if !(opts.json || opts.full) => endings,
        _ => 0,
    }
}

impl Tally {
    pub(super) fn about(&self, form: &Form, column: &Column) -> About {
        let both = column.old.is_some() && column.new.is_some();
        About {
            name: form.name(column).map(|name| show(name, usize::MAX)),
            old_name: None,
            types: (None, None),
            within: None,
            largest: None,
            // Columns that are far to the right are not counted each.
            changed: column
                .new
                .filter(|&n| both && n < COUNTED)
                .map(|n| self.columns.get(n).copied().unwrap_or(0)),
        }
    }
    pub(super) fn changed_in(&self, form: &Form, throughout: bool) -> Option<String> {
        let names = &form.names.1;
        let name = |n: usize| match names.get(n) {
            _ if n >= COUNTED => "later columns".into(),
            Some(name) => show(name, VALUE),
            None if throughout => group(n as u64 + 1),
            None => format!("column {}", n + 1),
        };
        if throughout {
            return Some(everywhere(&self.columns, self.changed, name));
        }
        changed_in(&self.columns, name, self.endings)
    }
    /// What else is to be said.
    pub(super) fn notes(&self, form: &Form) -> Vec<String> {
        let mut notes = Vec::new();
        let (was, names) = &form.names;
        if was != names {
            let list = |from: &Names, other: &Names| {
                let other: BTreeSet<_> = other.iter().collect();
                let only = from.iter().filter(|name| !other.contains(name));
                listed(only.map(|name| name.as_slice()))
            };
            let (added, removed) = (list(names, was), list(was, names));
            let alike = added.is_none() && removed.is_none();
            if form.whole {
                let why = match form.quote {
                    true => "a quote is open where a line ends",
                    false => "the column names in line 1 differ",
                };
                notes.push(format!("{why}, so whole lines were compared"))
            } else if !alike {
                // That the first line holds names is a guess, and the reader should know.
                notes.push(
                    "line 1 was taken as the column names; values in columns that came or went are not compared"
                        .into(),
                )
            }
            if form.shared.is_some() && self.rows() == 0 {
                let other = if alike { "" } else { "other " };
                notes.push(format!("all {other}values are unchanged"))
            }
        }
        match self.reshaped {
            0 => {}
            1 => notes
                .push("1 changed row does not have these columns and is shown as a line".into()),
            n => notes.push(format!(
                "{} changed rows do not have these columns and are shown as lines",
                group(n)
            )),
        }
        notes.extend(last_line(self.open));
        notes
    }
}
