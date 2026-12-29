//! Hash the key and shared values once per row, in reader order.
use super::super::{
    Columns, Crew, Pair, Rows, Tables, Window,
    partition::{STRIDE, batches},
};
use super::{BATCH, Row, Runs, number};
use crate::Result;
use std::ops::Range;

fn half(hash: blake3::Hash) -> [u64; 2] {
    let part = |n: usize| {
        let bytes = hash.as_bytes()[8 * n..].first_chunk();
        u64::from_le_bytes(bytes.copied().unwrap_or_default())
    };
    [part(0), part(1)]
}

pub(super) struct Scan<'a> {
    pub keys: &'a [usize],
    pub most: usize,
}

fn cell<'a>(row: &'a [u8], pair: &Pair, new: bool) -> (usize, &'a [u8]) {
    if new {
        (pair.new, &row[pair.now.clone()])
    } else {
        (pair.old, &row[pair.was.clone()])
    }
}

fn value(hash: &mut blake3::Hasher, bytes: &[u8]) {
    hash.update(&(bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

impl Scan<'_> {
    fn key(
        &self,
        side: &mut dyn Rows,
        columns: &Columns,
        new: bool,
        at: u64,
        row: &[u8],
        hash: &mut blake3::Hasher,
    ) -> Result<[u64; 2]> {
        // A single field needs no separators. Composite and numeric
        // keys still require lengths and the numeric type marker.
        if !columns.numbers
            && let [k] = self.keys
        {
            let (column, cell) = cell(row, &columns.shared[*k], new);
            return Ok(half(blake3::hash(&side.value(column, cell))));
        }
        hash.reset();
        for &k in self.keys {
            let (column, cell) = cell(row, &columns.shared[k], new);
            if columns.numbers {
                // The prefix separates a canonical number from arbitrary text.
                if let Some(number) = side.written(at, column, cell)?.as_deref().and_then(number) {
                    hash.update(&[1]);
                    value(hash, &number);
                    continue;
                }
                hash.update(&[0]);
            }
            value(hash, &side.value(column, cell));
        }
        Ok(half(hash.finalize()))
    }

    fn mark(
        &self,
        tables: &mut Tables<'_>,
        rows: Range<u64>,
        new: bool,
        mut emit: impl FnMut(Row) -> Result<()>,
    ) -> Result<bool> {
        let columns = tables.columns;
        let side = if new {
            &mut *tables.new
        } else {
            &mut *tables.old
        };
        let mut window = Window::new(side.width());
        let mut hash = blake3::Hasher::new();
        for next in batches(rows, self.most as u64) {
            crate::watch::check()?;
            if !side.read(next.clone(), &mut window.bytes)? {
                return Ok(false);
            }
            for (at, row) in next.zip(window.iter()) {
                let key = self.key(side, columns, new, at, row, &mut hash)?;
                hash.reset();
                for &(x, y, n) in &columns.spans {
                    let start = if new { y } else { x };
                    hash.update(&row[start..start + n]);
                }
                for &k in &columns.loose {
                    let (column, bytes) = cell(row, &columns.shared[k], new);
                    value(&mut hash, &side.value(column, bytes));
                }
                emit(Row {
                    key,
                    new,
                    at: at as u32,
                    values: half(hash.finalize()),
                })?;
            }
        }
        Ok(true)
    }
}

impl Tables<'_> {
    /// Workers return one bounded batch at a time.
    pub(super) fn marks(
        &mut self,
        new: bool,
        scan: &Scan<'_>,
        crew: Option<&Crew<'_>>,
        notes: &mut Runs<Row>,
    ) -> Result<bool> {
        let most = scan.most;
        let count = if new {
            self.new.count()
        } else {
            self.old.count()
        };
        let mut sound = true;
        match crew {
            None => return scan.mark(self, 0..count, new, |row| notes.push(row)),
            Some(crew) => {
                let columns = self.columns;
                let width = self.old.width().max(self.new.width());
                let stride = (STRIDE / width).clamp(1, BATCH) as u64;
                crate::parallel::ordered(
                    crew.limits,
                    |rows: &Range<u64>| {
                        let len = (rows.end - rows.start) as usize;
                        crew.side_cost(rows, new) + len.min(most) * width + len * size_of::<Row>()
                    },
                    |rows| {
                        let mut some = Vec::with_capacity((rows.end - rows.start) as usize);
                        let sound = (crew.run)(&mut |old, new_side| {
                            let mut tables = Tables {
                                old,
                                new: new_side,
                                columns,
                            };
                            scan.mark(&mut tables, rows.clone(), new, |row| {
                                some.push(row);
                                Ok(())
                            })
                        })?;
                        Ok((sound, some))
                    },
                    |(good, some)| {
                        sound &= good;
                        for note in some {
                            notes.push(note)?;
                        }
                        Ok(())
                    },
                    |push| batches(0..count, stride).try_for_each(push),
                )?
            }
        }
        Ok(sound)
    }
}
