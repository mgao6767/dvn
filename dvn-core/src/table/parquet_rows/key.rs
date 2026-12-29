//! Look for a key by column. Pages in two columns need not start on
//! the same row. Only row numbers carry over from one column to the next.
use super::{
    super::lookup::{Field, unread},
    Kind, Rows, STEP, Values,
};
use crate::{Result, rows::Text};
use std::ops::Range;

impl<T: Text> Rows<'_, '_, T> {
    /// A null never matches a spelling, even the word "null". Nested
    /// values use the same text as full().
    pub fn matching(
        &mut self,
        (column, name): (usize, &str),
        field: Field<'_>,
        rows: Range<u64>,
        found: &mut dyn FnMut(u64) -> Result<()>,
    ) -> Result<()> {
        let mut values = Values::new(self.columns[column].stored);
        let kind = self.columns[column].kind;
        let mut row = rows.start;
        while row < rows.end {
            crate::watch::check()?;
            let before = self.size(column);
            let left = (rows.end - row).min(STEP as u64) as usize;
            let n = self
                .next(column, row, left, &mut values)?
                .map_err(|why| unread(name, row, why))?;
            if let Some(batch) = self.batch(column) {
                for at in row..row + n as u64 {
                    if batch.cell(at).is_some_and(|s| s.as_bytes() == field.text) {
                        found(at)?;
                    }
                }
            } else {
                let mut result = Ok(());
                values.each(&self.levels, |i, raw| {
                    let hit = match kind {
                        Kind::Int | Kind::Unsigned => Some(raw.whole(kind)) == field.integer,
                        Kind::Text | Kind::Bytes => raw.bytes() == field.text,
                        _ => raw.show(kind, false).as_bytes() == field.text,
                    };
                    if hit && result.is_ok() {
                        result = found(row + i as u64);
                    }
                });
                result?;
            }
            self.settle(column, before);
            row += n as u64;
        }
        Ok(())
    }
}
