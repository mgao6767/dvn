//! What changed between two versions of a Parquet file: rows, and columns by name.
//!
//! A Parquet file ends with a footer that says where the values of each column are. This
//! module reads the two footers and compares the stored bytes of each column. Where they
//! differ, `parquet_rows` decodes the values and tells in which rows they do, and
//! `parquet_table` shows those. If values cannot be read, the columns are listed that
//! differ in their bytes, and why no more is known.
//!
//! The footer is a structure of numbered fields in the compact protocol of Apache Thrift.
//! Only the fields needed here are read. A footer can come from anywhere, so its reader
//! uses no recursion, checks every length, and gives up on anything it does not expect.

mod compare;
mod footer;

use super::{
    diff::Answer,
    parquet_rows::{Cells, NESTED, Stretches},
    parquet_table::{self, Opens},
    show,
};
use crate::{
    Result,
    report::{About, Report, Summary},
    rows::show as shown,
    rows::{Text, group},
};
use compare::{compare, equal, pair, suspects};

pub(super) use footer::{Fields, Footer, Node, Path, STRUCT, load, read};

const MAGIC: &[u8] = b"PAR1";

/// Largest footer that is read.
const FOOTER: u64 = 16 << 20;

/// Most that the paths of all columns may take. A nested schema can spell far longer paths
/// than its own length.
const PATHS: usize = 64 << 20;

/// Deepest nesting of columns, and of fields that are skipped.
const DEPTH: usize = 64;

/// Most columns named on one line.
const NAMES: usize = 12;

/// Most characters of one name.
const NAME: usize = 80;

/// Stored bytes of a column that one worker decodes at a time, unless one row group has more.
const PART: u64 = 4 << 20;

/// A column of both versions.
struct Pair {
    old: usize,
    new: usize,
    /// In how many row groups its stored bytes differ. That does not prove another value:
    /// other pages, levels of compression or statistics give other bytes as well.
    differs: usize,
    /// In how many rows its value differs, or why that cannot be told. None if its bytes and
    /// its type are the same, or if it is not known which rows belong together.
    values: Option<Answer<u64>>,
}
struct Match {
    /// In the order of the new version.
    pairs: Vec<Pair>,
    added: Vec<usize>,
    removed: Vec<usize>,
}

/// How far the contents of two versions were compared.
struct Compared {
    /// Row groups at the start of both versions that were compared.
    groups: usize,
    /// How many of them come before the first one that differs.
    same: usize,
    /// Whether the row groups are too different to compare their columns.
    moved: bool,
    /// The rows in which a value differs.
    rows: Stretches,
}
fn count(n: usize, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {what}{s}", group(n as u64))
}
fn name(path: &Path<'_>) -> String {
    let names: Vec<&[u8]> = path.iter().map(|n| n.name).collect();
    shown(&names.join(&b'.'), NAME)
}

/// The first of some names, and how many there are besides.
fn list(all: impl ExactSizeIterator<Item = String>) -> String {
    let more = all.len().saturating_sub(NAMES);
    let mut out = all.take(NAMES).collect::<Vec<_>>().join(", ");
    if more != 0 {
        out.push_str(&format!(" and {} more", group(more as u64)))
    }
    out
}

/// Describe two Parquet files of these sizes, the old and the new one, as
/// `super::diff::describe` does. `memory` is for windows of rows, and `limits` are the
/// threads and the memory for all else. False if either is no Parquet file or cannot be read
/// as one.
pub(crate) fn describe<T: Text + Send>(
    sizes: (u64, u64),
    open: &Opens<'_, T>,
    (limits, memory): ((usize, usize), usize),
    report: &mut Report<'_>,
) -> Result<bool> {
    let (mut old, mut new) = (open(false)?, open(true)?);
    let (Some(x), Some(y)) = (load(sizes.0, &mut old)?, load(sizes.1, &mut new)?) else {
        return Ok(false);
    };
    let (Some(a), Some(b)) = (Footer::read(&x.0, x.1), Footer::read(&y.0, y.1)) else {
        return Ok(false);
    };
    let names = |footer: &Footer<'_>| -> Vec<String> {
        let names = footer.columns.iter().map(parquet_table::named);
        names.map(|name| crate::visible(&name)).collect()
    };
    let renamed = match crate::report::renames(report.opts, &names(&a), &names(&b)) {
        Ok(renamed) => renamed,
        Err(why) => {
            report.refused = Some(why);
            return Ok(false);
        }
    };
    let keyed = !report.opts.key.is_empty();
    let mut found = pair(&a.columns, &b.columns, &renamed);
    let nested = |p: &Pair| Cells::both((&a, p.old), (&b, p.new)).err() == Some(NESTED);
    let (deep, flat): (Vec<usize>, Vec<usize>) =
        (0..found.pairs.len()).partition(|&n| nested(&found.pairs[n]));
    let places = |which: &[usize]| -> Vec<(usize, usize)> {
        let pairs = which.iter().map(|&n| &found.pairs[n]);
        pairs.map(|p| (p.old, p.new)).collect()
    };
    let (all, flat) = (
        places(&(0..found.pairs.len()).collect::<Vec<_>>()),
        places(&flat),
    );
    let mut compared = None;
    let mut why = None;
    // Nested columns whose stored bytes differ.
    let mut differ = Vec::new();
    let parts = if a.groups == b.groups && !keyed {
        let result = compared.insert(compare((&a, &b), open, &mut found.pairs, limits)?);
        differ.extend(deep.iter().filter(|&&n| found.pairs[n].differs != 0));
        let rows = std::mem::take(&mut result.rows).rows;
        let flat = |p: &Pair| matches!(p.values, Some(Err(why)) if why != NESTED);
        // The list of columns says what is wrong with them.
        let known = !found.pairs.iter().any(flat);
        known.then(|| rows.into_iter().map(|rows| (rows.clone(), rows)).collect())
    } else {
        for &n in &deep {
            let (i, j) = all[n];
            let mut same = a.groups.len() == b.groups.len();
            for g in 0..a.groups.len() {
                same = same && equal(&mut old, &mut new, a.chunk(g, i), b.chunk(g, j))?
            }
            if !same {
                differ.push(n)
            }
        }
        Some(vec![match keyed {
            true => (0..a.rows, 0..b.rows),
            false => suspects((&a, &mut old), (&b, &mut new), &flat)?,
        }])
    };
    drop((old, new));
    if let Some(parts) = parts {
        let notes = |rows| notes((&a, &b), &found, (&deep, &differ), rows);
        let room = (limits, memory);
        match parquet_table::describe((&a, &b), open, (&all, parts), &notes, room, report)? {
            Ok(()) => return Ok(true),
            Err(reason) => why = Some(reason),
        }
    }
    let compared = match compared {
        Some(compared) => compared,
        None => compare((&a, &b), open, &mut found.pairs, limits)?,
    };
    let mut lines = lines(&a, &b, &found, &compared);
    if let Some(why) = why
        && (a.rows, b.rows) != (0, 0)
    {
        let why = report.refused.take().unwrap_or(why.into());
        lines.push(format!("changed rows are not listed: {why}"))
    }
    let rows = match a.rows == b.rows {
        true => format!("{} (same)", group(a.rows)),
        false => format!("{} -> {}", group(a.rows), group(b.rows)),
    };
    let columns = count(b.columns.len(), "column");
    let told = match a.columns.len() == b.columns.len() {
        true => format!("rows: {rows}; {columns}"),
        false => format!(
            "rows: {rows}; {} -> {columns}",
            group(a.columns.len() as u64)
        ),
    };
    let shared: Vec<_> = {
        let mut places: Vec<_> = found.pairs.iter().map(|p| (p.old, p.new)).collect();
        places.sort_unstable();
        places
    };
    let columns = show::columns((a.columns.len(), b.columns.len()), &shared);
    let about = |c: show::Column| {
        let path = match c.new {
            Some(n) => &b.columns[n],
            None => &a.columns[c.old.unwrap_or(0)],
        };
        let holds = |footer, n: Option<usize>| {
            n.map(|n| Cells::shown(footer, n).map_or("nested", |cells| cells.holds()))
        };
        let pair = found.pairs.iter().find(|p| Some(p.new) == c.new);
        let about = About {
            name: Some(name(path)),
            types: (holds(&a, c.old), holds(&b, c.new)),
            changed: pair.and_then(|p| p.values?.ok()),
            old_name: pair
                .filter(|p| renamed.contains(&(p.old, p.new)))
                .map(|p| name(&a.columns[p.old])),
            ..About::default()
        };
        (c, about)
    };
    let columns: Vec<_> = columns.into_iter().map(about).collect();
    let chosen = report.choose(&columns);
    let summary = Summary {
        format: "parquet",
        compared: "columns",
        told,
        rows: Some((a.rows, b.rows)),
        columns,
        notes: lines,
        ..Summary::default()
    };
    report.begin(&summary, &chosen, (0, 0))?;
    Ok(true)
}

/// Do a job with the rows of one Parquet file of this size.
pub(crate) fn single<T: Text + Send>(
    size: u64,
    open: &Opens<'_, T>,
    limits: (usize, usize),
    job: &mut dyn FnMut(&mut dyn super::diff::Rows) -> Result<()>,
) -> Result<Answer<()>> {
    let mut text = open(true)?;
    let Some(bytes) = load(size, &mut text)? else {
        return Ok(Err(FOOTLESS));
    };
    drop(text);
    match Footer::read(&bytes.0, bytes.1) {
        Some(footer) => parquet_table::single(&footer, open, limits, job).map(Ok),
        None => Ok(Err(FOOTLESS)),
    }
}
const FOOTLESS: &str = "its footer cannot be read";

/// Columns with the number of row groups in which their stored bytes differ.
fn stored(b: &Footer<'_>, which: &[&Pair], groups: usize, what: &str) -> String {
    let names = which.iter().enumerate().map(|(n, p)| {
        let of = match n {
            0 => count(groups, what),
            _ => group(groups as u64),
        };
        let differs = group(p.differs as u64);
        format!("{} ({differs} of {of})", name(&b.columns[p.new]))
    });
    list(names)
}

/// What is said below a table in which `rows` rows differ. `deep` are the nested columns,
/// and `differ` those of them whose stored bytes do.
fn notes(
    (a, b): (&Footer<'_>, &Footer<'_>),
    found: &Match,
    (deep, differ): (&[usize], &[usize]),
    rows: u64,
) -> Vec<String> {
    let mut notes = Vec::new();
    let aligned = a.groups == b.groups;
    let names = |which: &[&Pair]| list(which.iter().map(|p| name(&b.columns[p.new])));
    let some =
        |f: &dyn Fn(&Pair) -> bool| -> Vec<&Pair> { found.pairs.iter().filter(|p| f(p)).collect() };
    let types = some(&|p| a.columns[p.old] != b.columns[p.new]);
    if !types.is_empty() {
        notes.push(format!("columns of another type: {}", names(&types)))
    }
    for (differs, what) in [
        (true, "and their stored bytes differ"),
        (false, "but their stored bytes are the same"),
    ] {
        let which = deep.iter().filter(|n| differ.contains(n) == differs);
        let which: Vec<&Pair> = which.map(|&n| &found.pairs[n]).collect();
        if !which.is_empty() {
            let names = names(&which);
            notes.push(format!("nested columns are not compared, {what}: {names}"))
        }
    }
    let same = some(&|p| p.differs != 0 && p.values == Some(Ok(0)));
    if !same.is_empty() {
        let names = stored(b, &same, b.groups.len(), "row group");
        notes.push(format!(
            "stored in another way, with the same values: {names}"
        ))
    }
    if rows == 0 {
        let others = !found.added.is_empty()
            || !found.removed.is_empty()
            || !found.pairs.is_sorted_by_key(|p| p.old)
            || !types.is_empty()
            || !differ.is_empty();
        let text = match others {
            true => "all other values in the rows are unchanged",
            false if !aligned => "no row differs, but they are in other row groups than before",
            false if same.is_empty() => "only metadata differs, no column changed",
            false => return notes,
        };
        notes.push(text.into())
    }
    notes
}
fn lines(a: &Footer<'_>, b: &Footer<'_>, found: &Match, compared: &Compared) -> Vec<String> {
    let mut lines = Vec::new();
    let aligned = a.groups == b.groups;
    let all = |of: &[Path<'_>], which: &[usize]| list(which.iter().map(|&n| name(&of[n])));
    if !found.added.is_empty() {
        lines.push(format!("columns added: {}", all(&b.columns, &found.added)))
    }
    if !found.removed.is_empty() {
        let names = all(&a.columns, &found.removed);
        lines.push(format!("columns removed: {names}"))
    }
    if !found.pairs.is_sorted_by_key(|p| p.old) {
        lines.push("columns are in another order".into())
    }
    let differ = |p: &&Pair| a.columns[p.old] != b.columns[p.new];
    let types: Vec<usize> = found.pairs.iter().filter(differ).map(|p| p.new).collect();
    if !types.is_empty() {
        lines.push(format!(
            "columns of another type: {}",
            all(&b.columns, &types)
        ))
    }
    if !compared.moved {
        // Where only the first row groups could be compared, the numbers are about those.
        let what = if aligned {
            "row group"
        } else {
            "compared row group"
        };
        let stored = |which: &[&Pair]| stored(b, which, compared.groups, what);
        let some = |f: &dyn Fn(&Pair) -> bool| -> Vec<&Pair> {
            found.pairs.iter().filter(|p| f(p)).collect()
        };
        let changed = some(&|p| matches!(p.values, Some(Ok(1..))));
        if !changed.is_empty() {
            let names = changed.iter().map(|p| {
                let rows = p.values.and_then(Answer::ok).unwrap_or(0);
                format!(
                    "{} ({})",
                    name(&b.columns[p.new]),
                    count(rows as usize, "row")
                )
            });
            lines.push(format!("values differ in: {}", list(names)))
        }
        let same = some(&|p| p.differs != 0 && p.values == Some(Ok(0)));
        if !same.is_empty() {
            let names = stored(&same);
            lines.push(format!(
                "stored in another way, with the same values: {names}"
            ))
        }
        let mut reasons: Vec<&str> = Vec::new();
        for pair in &found.pairs {
            if let Some(Err(why)) = pair.values
                && !reasons.contains(&why)
            {
                reasons.push(why)
            }
        }
        for why in reasons {
            let which = some(&|p| p.differs != 0 && p.values == Some(Err(why)));
            if !which.is_empty() {
                let names = stored(&which);
                lines.push(format!(
                    "stored bytes differ in: {names} (the values may be the same: {why})"
                ))
            }
            let which = some(&|p| p.differs == 0 && p.values == Some(Err(why)));
            if !which.is_empty() {
                let names = list(which.iter().map(|p| name(&b.columns[p.new])));
                lines.push(format!("values not compared in: {names} ({why})"))
            }
        }
    }
    if !aligned && !found.pairs.is_empty() {
        if compared.same != 0 {
            // A row group with a column more or less is not the same as before.
            let others = match found.added.is_empty() && found.removed.is_empty() {
                true => "",
                false => "in the other columns, ",
            };
            lines.push(match compared.same {
                1 => format!("{others}the first row group is unchanged"),
                n => format!(
                    "{others}the first {} row groups are unchanged",
                    group(n as u64)
                ),
            })
        }
        if !compared.moved {
            lines.push(match compared.groups {
                1 => "only the first row group was compared".into(),
                n => format!(
                    "only the first {} row groups were compared",
                    group(n as u64)
                ),
            })
        }
        if compared.moved && a.rows != 0 && b.rows != 0 {
            // A single row group that grew says nothing about where the new rows are.
            lines.push(match a.groups.len() == 1 && b.groups.len() == 1 {
                true => "the number of rows changed, so columns were not compared".into(),
                false => "the row groups differ, so columns were not compared".into(),
            })
        }
    }
    if lines.is_empty() && aligned {
        lines.push("only metadata differs, no column changed".into())
    }
    lines
}

#[cfg(test)]
mod tests;
