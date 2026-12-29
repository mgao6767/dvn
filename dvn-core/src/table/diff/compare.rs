//! Resolve the columns and key before choosing a way to pair the rows.
use super::{
    super::show::Mark,
    ASTRAY, Answer, Columns, Crew, Plan, Rows, Tables, Tally,
    columns::{called, names},
    keyed, partition,
};
use crate::{
    Result,
    diff::Span,
    list::Kept,
    report::{self, Report},
};

/// Bytes that are noted about each row of a window while rows are paired.
pub(super) const NOTES: usize = 160;

/// Most rows of one window. The search for pairs may note up to 128 numbers per row.
pub(super) const ROWS: usize = 1 << 14;

/// Whether both versions have rows.
pub(crate) fn filled(old: &dyn Rows, new: &dyn Rows) -> Answer<()> {
    match (old.count(), new.count()) {
        (0, 0) => Err("neither version has rows"),
        (0, _) => Err("the old version has no rows"),
        (_, 0) => Err("the new version has no rows"),
        _ => Ok(()),
    }
}

fn select(
    old: &dyn Rows,
    new: &dyn Rows,
    report: &mut Report<'_>,
) -> Answer<(Columns, Vec<usize>)> {
    let opts = report.opts;
    let (was, now) = (names(old), names(new));
    let refuse = |report: &mut Report<'_>, columns: &Columns, why| {
        let all = columns.all(old, new);
        let all: Vec<_> = all.iter().map(|(c, _)| called(c, old, new)).collect();
        report.refuse(&all, (&was, &now), why);
        Err(ASTRAY)
    };
    let renamed = match report::renames(opts, &was, &now) {
        Ok(renamed) => renamed,
        Err(why) => return refuse(report, &Columns::find(old, new, Vec::new()), why),
    };
    let mut columns = Columns::find(old, new, renamed);
    let keys = match columns.keys(opts, old, new) {
        Ok(keys) => keys,
        Err(why) => return refuse(report, &columns, why),
    };
    if let Some(tolerance) = opts.tolerance {
        columns.loosen(tolerance, &keys, old, new)
    }
    columns.numbers = opts.key_numbers;
    Ok((columns, keys))
}

/// Compare two versions whose columns are within their rows, and describe what changed.
pub(crate) fn compare(
    old: &mut dyn Rows,
    new: &mut dyn Rows,
    plan: Plan<'_>,
    memory: usize,
    crew: Option<&Crew<'_>>,
    report: &mut Report<'_>,
) -> Result<Answer<()>> {
    let (columns, keys) = match select(old, new, report) {
        Ok(selection) => selection,
        Err(why) => return Ok(Err(why)),
    };
    let row = old.width().max(new.width());
    let most = (memory / 2 / row.saturating_add(NOTES)).min(ROWS);
    if columns.shared.is_empty() {
        return Ok(Err("the versions share no column that can be compared"));
    }
    if most == 0 {
        return Ok(Err("the rows are too long"));
    }
    let mut tables = Tables {
        old,
        new,
        columns: &columns,
    };
    if !keys.is_empty() {
        return keyed::compare(tables, &keys, (plan, most), crew, report);
    }
    let pick = columns.pick(report.opts, tables.old, tables.new);
    let mut tally = Tally::new(columns.shared.len(), &pick);
    let mut kept = Kept::default();
    let sound = match crew {
        Some(crew) => {
            partition::compare(&mut tables, plan.parts, most, crew, &mut tally, &mut kept)?
        }
        None => tables.in_order(plan.parts, most, &mut tally, &mut kept)?,
    };
    if !sound {
        return Ok(Err(ASTRAY));
    }
    tables.print((tally, kept), (plan.outside, plan.numbers), crew, report)
}

impl Tables<'_> {
    fn in_order(
        &mut self,
        parts: Vec<Span>,
        most: usize,
        tally: &mut Tally<'_>,
        kept: &mut Kept,
    ) -> Result<bool> {
        let pick = tally.pick;
        for part in parts {
            // A variable that came or went may have billions of implicit
            // rows. Their count and positions are known without reading them.
            if part.0.is_empty() && self.new.sparse(part.1.start).is_some() {
                tally.added += kept.unpaired(pick, tally.rows(), Mark::Added, part.1)?;
                continue;
            }
            if part.1.is_empty() && self.old.sparse(part.0.start).is_some() {
                tally.removed += kept.unpaired(pick, tally.rows(), Mark::Removed, part.0)?;
                continue;
            }
            let mut found = Tally::new(self.columns.shared.len(), pick);
            if !self.walk(part, (most, &[]), &mut found)? {
                return Ok(false);
            }
            tally.join(found, kept)?
        }
        Ok(true)
    }
}
