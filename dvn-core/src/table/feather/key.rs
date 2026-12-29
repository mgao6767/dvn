//! Search the key fields directly in each Arrow batch. Keep the final
//! batch for display when it may contain the row we want.
use super::{super::lookup::Key, DAMAGED, Kind, Rows, Side, Text, answer, each};
use crate::{Result, bad};

impl<T: Text> Side<T> {
    pub(super) fn search(&mut self, key: &mut Key<'_>) -> Result<()> {
        let columns: Vec<_> = key.fields.iter().map(|f| f.column).collect();
        let mut kinds = Vec::with_capacity(columns.len());
        for &column in &columns {
            let field = &self.fields[column];
            if field.kind == Kind::Other {
                return key.scan(self);
            }
            let position = self
                .projection
                .binary_search(&column)
                .map_err(|_| bad(DAMAGED))?;
            kinds.push((position, field.kind, field.says == "Float32"));
        }

        let requested = self.projection.clone();
        if self.parts.len() > 1 {
            self.project(&columns);
        }
        let result = self.batches(key, &kinds, &requested);
        if self.projection != requested {
            self.project(&requested);
        }
        result
    }

    fn batches(
        &mut self,
        key: &mut Key<'_>,
        kinds: &[(usize, Kind, bool)],
        requested: &[usize],
    ) -> Result<()> {
        let last = self.parts.last().map_or(0, |p| p.first);
        let mut row = 0;
        while row < self.rows {
            crate::watch::check()?;
            // No later batch will displace this one. Changing the
            // projection after the search would read it twice.
            let keep = row == last && key.row.is_none();
            if keep && self.projection != requested {
                self.project(requested);
            }
            let (batch, at) = answer(self.find(row, false))?.map_err(bad)?;
            let end = row + (batch.num_rows() - at) as u64;
            key.columns(row..end, |i, field, range, found| {
                let (position, kind, single) = kinds[i];
                let column = if keep { position } else { i };
                let offset = |n| at + (n - row) as usize;
                let rows = offset(range.start)..offset(range.end);
                let mut current = range.start;
                let mut result = Ok(());
                let valid = each(batch.column(column).as_ref(), rows, &mut |item| {
                    if result.is_ok() && item.matches(&field, kind, single) {
                        result = found(current);
                    }
                    current += 1;
                });
                if !valid || current != range.end {
                    return Err(bad(DAMAGED));
                }
                result
            })?;
            row = end;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::{lookup::Field, test_data::Mem};
    use arrow_array::{ArrayRef, Int32Array, RecordBatch};
    use arrow_ipc::writer::FileWriter;
    use std::sync::Arc;

    #[test]
    fn a_match_in_the_last_batch_does_not_read_it_twice() {
        let batch = |id| {
            let column = |v| Arc::new(Int32Array::from(vec![v])) as ArrayRef;
            RecordBatch::try_from_iter([
                ("amount", column(id + 10)),
                ("extra", column(0)),
                ("id", column(id)),
            ])
            .unwrap()
        };
        for count in [1, 4] {
            let mut bytes = Vec::new();
            let mut writer = FileWriter::try_new(&mut bytes, &batch(0).schema()).unwrap();
            for id in 0..count {
                writer.write(&batch(id)).unwrap();
            }
            writer.finish().unwrap();
            drop(writer);
            let size = bytes.len() as u64;
            let mut side = answer(Side::open(size, Mem(bytes, 0), 1 << 25))
                .unwrap()
                .unwrap();
            side.project(&[0, 2]);
            let last = (count - 1).to_string();
            let mut key = Key {
                fields: vec![Field::new(2, last.as_bytes())],
                row: None,
            };
            side.search(&mut key).unwrap();
            let at = key.row.unwrap();
            assert_eq!(at, (count - 1) as u64);
            let read = side.text.1;
            let mut row = Vec::new();
            assert!(side.read(at..at + 1, &mut row).unwrap());
            assert_eq!(side.text.1, read);
            assert_eq!(side.projection, [0, 2]);
        }
    }
}
