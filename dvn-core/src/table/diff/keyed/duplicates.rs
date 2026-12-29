//! Check the entire key before reporting any changes. A later batch
//! can repeat a key, and a whole array may have just one name.
use super::super::Rows;
use super::number;
use crate::{
    Result,
    report::{self, Report},
    rows::group,
};
use std::collections::BTreeMap;

/// Keys that a version has more than once.
#[derive(Default)]
pub(super) struct Twice {
    count: u64,
    /// The first row that has the key of an earlier one, and that one.
    first: Option<(u64, u64)>,
}
impl Twice {
    pub(super) fn repeat(&mut self, later: u32, first: u32) {
        self.count += 1;
        let found = (u64::from(later), u64::from(first));
        self.first = Some(self.first.map_or(found, |a| a.min(found)));
    }

    pub(super) fn found(&self) -> bool {
        self.first.is_some()
    }

    /// A group of identical keys can stand for billions of rows.
    pub(super) fn groups(&mut self, side: &dyn Rows, column: usize, numbers: bool) {
        let mut names = BTreeMap::new();
        side.groups(column, &mut |name, rows| {
            // With --key-numbers, even two different names may be
            // the same key. Then every row of the second group repeats.
            let first = if numbers && let Some(key) = number(name.as_bytes()) {
                *names.entry(key).or_insert(rows.start)
            } else {
                rows.start
            };
            let next = (first + 1).max(rows.start);
            if next < rows.end {
                self.first.get_or_insert((next, first));
                self.count += rows.end - next;
            }
        });
    }

    pub(super) fn refuse(
        &self,
        side: &mut dyn Rows,
        which: &str,
        report: &mut Report<'_>,
    ) -> Result<bool> {
        let Some((later, first)) = self.first else {
            return Ok(false);
        };
        let mut what = "rows";
        let mut place = |row| -> Result<String> {
            let line = side.line(row)?;
            if line.is_some() {
                what = "lines"
            }
            Ok(group(line.unwrap_or(row + 1)))
        };
        let (first, later) = (place(first)?, place(later)?);
        let more = match self.count {
            1 => String::new(),
            n => format!(", and {} more repeat one", group(n - 1)),
        };
        let key = report::join(&report.opts.key);
        report.refused = Some(format!(
            "the key {key} does not tell the rows apart: {what} {first} and {later} of the {which} version have the same one{more}. Add a column to --key"
        ));
        Ok(true)
    }
}

#[test]
fn repeated_keys_meet_across_runs_in_original_row_order() {
    use super::{Row, Runs, join};
    let mut rows = Runs::new(31 * size_of::<Row>());
    for at in (0..10000u32).rev() {
        rows.push(Row {
            key: [u64::from(at % 17), 0],
            new: at % 2 == 1,
            at: at / 2,
            values: [0, 0],
        })
        .unwrap();
    }
    let mut twice = [Twice::default(), Twice::default()];
    let mut pairs = Runs::new(64);
    join(rows, &mut twice, |pair| pairs.push(pair)).unwrap();
    for seen in twice {
        assert_eq!(seen.first, Some((17, 0)));
        assert_eq!(seen.count, 5000 - 17);
    }
    let mut count = 0;
    pairs
        .sorted(|_| {
            count += 1;
            Ok(())
        })
        .unwrap();
    assert_eq!(count, 17);
}
