//! Intersect matches by row number. Each reader knows how to search
//! one field and which rows it can visit together.
use super::{Field, Key};
use crate::Result;
use std::ops::Range;

/// Two bits per row, one for the candidates and one for the next field.
const WINDOW: u64 = 1 << 14;
const WORDS: usize = (WINDOW / 64) as usize;

type Found<'a> = dyn FnMut(u64) -> Result<()> + 'a;

/// A later column only needs the rows between the first and last hits.
fn span(start: u64, words: &[u64]) -> Option<Range<u64>> {
    let first = words.iter().position(|&w| w != 0)?;
    let last = words.iter().rposition(|&w| w != 0)?;
    let from = first as u64 * 64 + u64::from(words[first].trailing_zeros());
    let to = last as u64 * 64 + u64::from(64 - words[last].leading_zeros());
    Some(start + from..start + to)
}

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
        let mut start = rows.start;
        while start < rows.end {
            let end = rows.end.min(start.saturating_add(WINDOW));
            let mut range = start..end;
            let mut candidates = [u64::MAX; WORDS];
            let words = (end - start).div_ceil(64) as usize;
            let candidates = &mut candidates[..words];
            for (i, &field) in self.fields.iter().enumerate() {
                used = used.max(i + 1);
                let mut hits = [0u64; WORDS];
                visit(i, field, range, &mut |at| {
                    // All columns use the window's origin, even when
                    // only a few rows remain to be read.
                    let bit = (at - start) as usize;
                    hits[bit / 64] |= 1 << (bit % 64);
                    Ok(())
                })?;
                for (word, hit) in candidates.iter_mut().zip(&hits) {
                    *word &= hit;
                }
                let Some(next) = span(start, candidates) else {
                    break;
                };
                range = next;
            }
            for (i, &bits) in candidates.iter().enumerate() {
                let mut word = bits;
                while word != 0 {
                    self.found(start + i as u64 * 64 + u64::from(word.trailing_zeros()))?;
                    word &= word - 1;
                }
            }
            start = end;
        }
        Ok(used)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> Key<'static> {
        Key {
            fields: [1, 3, 4].map(|n| Field::new(n, b"1")).into(),
            row: None,
        }
    }

    #[test]
    fn every_intersection_of_three_fields_agrees_with_a_row_scan() {
        // The four possible matches straddle a word boundary. The
        // window itself ends at the largest possible row count.
        let start = u64::MAX - 66;
        for bits in 0..1u16 << 12 {
            let matches = |i: usize, row: u64| {
                let offset = row - start;
                offset >= 62 && bits & (1 << (4 * i + offset as usize - 62)) != 0
            };
            let mut key = key();
            let mut left: Vec<_> = (start..u64::MAX).collect();
            let mut visited = 0;
            let result = key.columns(start..u64::MAX, |i, field, rows, found| {
                assert_eq!(i, visited);
                assert_eq!(field.column, [1, 3, 4][i]);
                assert_eq!(rows, left[0]..left.last().unwrap() + 1);
                visited += 1;
                left.retain(|&at| matches(i, at));
                for at in rows.filter(|&at| matches(i, at)) {
                    found(at)?;
                }
                Ok(())
            });
            let expected: Vec<_> = (start..u64::MAX)
                .filter(|&at| (0..3).all(|i| matches(i, at)))
                .collect();
            if expected.len() > 1 {
                assert_eq!(result.unwrap_err().name, "duplicate-key");
            } else {
                assert_eq!(result.unwrap(), visited);
                assert!(visited == 3 || left.is_empty());
                assert_eq!(key.row, expected.first().copied());
            }
        }
    }

    #[test]
    fn a_second_window_cannot_hide_a_duplicate_or_an_unread_field() {
        let last = 17 + WINDOW;
        for damaged in [false, true] {
            let mut key = key();
            let result = key.columns(17..last + 1, |i, _, rows, found| {
                found(rows.start)?;
                if damaged && i == 2 && rows.start == last {
                    return Err(crate::bad("unread field"));
                }
                Ok(())
            });
            let error = result.unwrap_err();
            if damaged {
                assert!(error.to_string().contains("unread field"));
            } else {
                assert_eq!(error.name, "duplicate-key");
            }
        }
    }
}
