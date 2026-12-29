//! Rows that are paired by a key, wherever they stand in both versions.
//!
//! Every row is noted by a hash of its key and one of all its shared values. Sorted, the
//! same keys of both versions meet. Then only the rows whose values differ are read again.
//! Each key is hashed once. Large comparisons merge sorted runs of notes, then order
//! the paired positions by file before reading any changes.
//!
//! A key that a version has twice does not tell which rows belong together, so nothing is
//! compared then.
mod ahead;
mod changes;
mod duplicates;
mod runs;
mod scan;
#[cfg(test)]
mod tests;

use super::{ASTRAY, Answer, Crew, Plan, Tables, Tally, values::parts};
use crate::format::Reader;
use crate::{Result, list::Kept, report::Report};
use ahead::Ahead;
use duplicates::Twice;
use runs::{Record, Runs};
use scan::Scan;

/// What is noted about a row.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Row {
    key: [u64; 2],
    new: bool,
    at: u32,
    values: [u64; 2],
}
/// Memory that is used however little there should be.
const LEAST: usize = 16 << 20;
/// Rows that are read again at a time.
const BATCH: usize = 1 << 16;
/// Stands for a row without a partner.
const NONE: u32 = u32::MAX;

/// A number that is written in decimal, in the one form that all its writings share: the
/// sign, the digits without zeros at either end, and the power of ten of the last digit.
/// So 7, 007, 7.0 and 70e-1 are one, and no digit is lost however long the number is.
/// Nothing for text that is no such number.
fn number(text: &[u8]) -> Option<Vec<u8>> {
    let (minus, digits, power) = parts(text)?;
    if digits.is_empty() {
        return Some(b"0".to_vec());
    }
    let mut out = Vec::with_capacity(digits.len() + 8);
    if minus {
        out.push(b'-')
    }
    out.extend(digits);
    out.extend(format!("e{power}").bytes());
    Some(out)
}

/// The report follows new positions first, then old positions for removals.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    new: u32,
    old: u32,
    changed: bool,
}

impl Record for Row {
    const SIZE: usize = 37;
    fn write(self, out: &mut Vec<u8>) {
        for n in self.key.into_iter().chain(self.values) {
            out.extend(n.to_le_bytes());
        }
        out.extend(self.at.to_le_bytes());
        out.push(self.new as u8);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            key: [input.u64()?, input.u64()?],
            values: [input.u64()?, input.u64()?],
            at: input.u32()?,
            new: input.take(1)?[0] != 0,
        })
    }
}

impl Record for Position {
    const SIZE: usize = 9;
    fn write(self, out: &mut Vec<u8>) {
        out.extend(self.new.to_le_bytes());
        out.extend(self.old.to_le_bytes());
        out.push(self.changed as u8);
    }
    fn read(input: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            new: input.u32()?,
            old: input.u32()?,
            changed: input.take(1)?[0] != 0,
        })
    }
}

/// All occurrences of a key meet here, including repeats in different runs.
/// Only the first row of either version needs to be kept until the next key.
fn join(
    notes: Runs<Row>,
    twice: &mut [Twice; 2],
    mut visit: impl FnMut(Position) -> Result<()>,
) -> Result<()> {
    let mut first = [None, None];
    let mut key = None;
    let mut emit = |[old, new]: [Option<Row>; 2]| {
        visit(Position {
            old: old.map_or(NONE, |r| r.at),
            new: new.map_or(NONE, |r| r.at),
            changed: old.zip(new).is_some_and(|(a, b)| a.values != b.values),
        })
    };
    notes.sorted(|row| {
        if key != Some(row.key) {
            if key.is_some() {
                emit(first)?;
                first = [None, None];
            }
            key = Some(row.key);
        }
        let side = usize::from(row.new);
        if let Some(earlier) = first[side] {
            twice[side].repeat(row.at, earlier.at);
        } else {
            first[side] = Some(row);
        }
        Ok(())
    })?;
    if key.is_some() {
        emit(first)?;
    }
    Ok(())
}

fn pair(
    tables: &mut Tables<'_>,
    scan: Scan<'_>,
    crew: Option<&Crew<'_>>,
    report: &mut Report<'_>,
    room: usize,
    tally: &mut Tally<'_>,
) -> Result<Answer<Runs<Position>>> {
    if tables.old.count().max(tables.new.count()) >= u64::from(NONE) {
        return Ok(Err("a key takes no more than 4 billion rows"));
    }
    let mut twice = [Twice::default(), Twice::default()];
    if let [key] = scan.keys {
        let columns = tables.columns;
        let key = &columns.shared[*key];
        twice[0].groups(tables.old, key.old, columns.numbers);
        if !twice[0].found() {
            twice[1].groups(tables.new, key.new, columns.numbers);
        }
    }
    let mut notes = Runs::new(room - room / 4);
    if !twice.iter().any(Twice::found) {
        for new in [false, true] {
            if !tables.marks(new, &scan, crew, &mut notes)? {
                return Ok(Err(ASTRAY));
            }
        }
    }
    let mut pairs = Runs::new(room / 4);
    join(notes, &mut twice, |pair| pairs.record(pair, tally))?;
    if twice[0].refuse(tables.old, "old", report)? || twice[1].refuse(tables.new, "new", report)? {
        return Ok(Err(ASTRAY));
    }
    Ok(Ok(pairs))
}

/// Compare all rows by their keys, and describe what changed.
pub(super) fn compare(
    mut tables: Tables<'_>,
    keys: &[usize],
    (plan, most): (Plan<'_>, usize),
    crew: Option<&Crew<'_>>,
    report: &mut Report<'_>,
) -> Result<Answer<()>> {
    let room = (report.room / 2).max(LEAST);
    let columns = tables.columns;
    let pick = columns.pick(report.opts, tables.old, tables.new);
    let mut tally = Tally::new(columns.shared.len(), &pick);
    let scan = Scan { keys, most };
    let pairs = match pair(&mut tables, scan, crew, report, room, &mut tally)? {
        Ok(pairs) => pairs,
        Err(why) => return Ok(Err(why)),
    };
    if !pairs.count(&mut tables, room, most, &mut tally)? {
        return Ok(Err(ASTRAY));
    }
    // There is just one tally, already in report order.
    let mut kept = Kept::default();
    kept.join(std::mem::take(&mut tally.found), &pick, 0, 0)?;
    let mut old = Ahead::new(tables.old);
    let mut tables = Tables {
        old: &mut old,
        new: tables.new,
        columns,
    };
    tables.print((tally, kept), (plan.outside, plan.numbers), None, report)
}
