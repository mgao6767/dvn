//! Intersect matches by row number. Each reader knows how to search
//! one field and which rows it can visit together.
use super::{Field, Key};
use crate::Result;
use std::ops::Range;

/// At most 128 KiB of row numbers even if every first field matches.
const WINDOW: u64 = 1 << 14;

type Found<'a> = dyn FnMut(u64) -> Result<()> + 'a;

impl Key<'_> {
    /// Visit each key column in file order. Its position in the key
    /// can differ from its column number in the unprojected file.
    /// Return how many fields were needed across all the windows.
    pub fn columns(
        &mut self,
        rows: Range<u64>,
        mut visit: impl FnMut(usize, Field<'_>, Range<u64>, &mut Found<'_>) -> Result<()>,
    ) -> Result<usize> {
        let Some(&first) = self.fields.first() else {
            return Ok(0);
        };
        if self.fields.len() == 1 {
            visit(0, first, rows, &mut |at| self.found(at))?;
            return Ok(1);
        }

        let mut used = 1;
        let mut candidates = Vec::new();
        let mut hits = vec![false; (rows.end - rows.start).min(WINDOW) as usize];
        let mut start = rows.start;
        while start < rows.end {
            let end = rows.end.min(start.saturating_add(WINDOW));
            visit(0, first, start..end, &mut |at| {
                candidates.push(at);
                Ok(())
            })?;
            // Read later columns only between the first and last
            // remaining candidates. A missing value never gives a hit.
            for (i, &field) in self.fields.iter().enumerate().skip(1) {
                let (Some(&from), Some(&last)) = (candidates.first(), candidates.last()) else {
                    break;
                };
                used = used.max(i + 1);
                hits[..=(last - from) as usize].fill(false);
                visit(i, field, from..last + 1, &mut |at| {
                    hits[(at - from) as usize] = true;
                    Ok(())
                })?;
                candidates.retain(|&at| hits[(at - from) as usize]);
            }
            for at in candidates.drain(..) {
                self.found(at)?;
            }
            start = end;
        }
        Ok(used)
    }
}
