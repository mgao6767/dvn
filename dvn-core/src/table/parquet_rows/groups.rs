//! Reuse a row group when its key columns, including dictionaries, are
//! unchanged. Any prefix of the key can rule out a whole group.
use super::{
    super::lookup::{Blocks, Key},
    Footer, Rows,
};
use crate::{Result, format::Id, rows::Text};
use blake3::Hasher;

/// The same bytes can have different meanings under different schemas.
/// Include the whole path for nested values and the exact spelling sought.
fn schema(footer: &Footer<'_>, key: &Key<'_>) -> Id {
    fn bytes(hash: &mut Hasher, value: &[u8]) {
        hash.update(&value.len().to_le_bytes());
        hash.update(value);
    }
    let mut hash = Hasher::new();
    for field in &key.fields {
        bytes(&mut hash, field.text);
        let path = &footer.columns[field.column];
        hash.update(&path.len().to_le_bytes());
        for node in path {
            bytes(&mut hash, node.name);
            bytes(&mut hash, node.logical);
            for number in node.says {
                hash.update(&[u8::from(number.is_some())]);
                if let Some(n) = number {
                    hash.update(&n.to_le_bytes());
                }
            }
        }
    }
    hash.finalize().into()
}

/// Keep only the two common cases, even for a very wide key.
struct Group {
    first: Id,
    all: Id,
    encoded: Option<Encoded>,
}

/// Exact column bytes can survive a change to another column in
/// the same piece. A partial key may only establish an absence.
struct Encoded {
    first: Id,
    all: Option<Id>,
}

impl<T: Text> Rows<'_, '_, T> {
    /// The first page header must be read anyway. Never fetch another
    /// piece for a later column that the key search might not need.
    fn encoded(&mut self, schema: &Id, group: usize, key: &Key<'_>) -> Result<Option<Encoded>> {
        let first = self.footer.chunk(group, key.fields[0].column);
        let start = first.at.start;
        let len = first.at.end - start;
        if len == 0 {
            return Ok(None);
        }
        let left = self.text.piece(start).2;
        if left < len {
            return Ok(None);
        }
        let part = self.text.after(start, start + left)?;
        let mut hash = Hasher::new();
        hash.update(b"columns");
        hash.update(schema);
        hash.update(&self.footer.groups[group].to_le_bytes());
        let add = |hash: &mut Hasher, column| {
            let chunk = self.footer.chunk(group, column);
            let from = usize::try_from(chunk.at.start.checked_sub(start)?).ok()?;
            let to = usize::try_from(chunk.at.end.checked_sub(start)?).ok()?;
            let bytes = part.get(from..to).filter(|b| !b.is_empty())?;
            hash.update(&chunk.codec.to_le_bytes());
            hash.update(&(bytes.len() as u64).to_le_bytes());
            hash.update(bytes);
            Some(())
        };
        if add(&mut hash, key.fields[0].column).is_none() {
            return Ok(None);
        }
        let first = hash.finalize().into();
        let all = if key.fields.len() > 1
            && key.fields[1..]
                .iter()
                .all(|f| add(&mut hash, f.column).is_some())
        {
            Some(hash.finalize().into())
        } else {
            None
        };
        Ok(Some(Encoded { first, all }))
    }

    /// Boundaries within each piece matter. The position in the file
    /// does not, so a group moved as a unit can keep its answer.
    fn column_id(&self, hash: &mut Hasher, group: usize, column: usize) -> Result<()> {
        let chunk = self.footer.chunk(group, column);
        hash.update(&chunk.codec.to_le_bytes());
        hash.update(&(chunk.at.end - chunk.at.start).to_le_bytes());
        let mut at = chunk.at.start;
        while at < chunk.at.end {
            crate::watch::check()?;
            let (piece, offset, left) = self.text.piece(at);
            if left == 0 {
                return Err(crate::bad("empty piece in a Parquet column"));
            }
            hash.update(&piece);
            hash.update(&offset.to_le_bytes());
            hash.update(&left.to_le_bytes());
            at += left.min(chunk.at.end - at);
        }
        Ok(())
    }

    fn pieces(&self, group: usize, schema: &Id) -> Hasher {
        let mut hash = Hasher::new();
        hash.update(b"pieces");
        hash.update(schema);
        hash.update(&self.footer.groups[group].to_le_bytes());
        hash
    }

    /// Apply a known answer immediately. On a miss return the names
    /// under which the completed search can be remembered.
    fn check_group(
        &mut self,
        group: usize,
        schema: &Id,
        key: &mut Key<'_>,
        blocks: &mut Blocks,
    ) -> Result<Option<Group>> {
        let start = self.starts[group];
        let column = key.fields[0].column;
        let mut hash = self.pieces(group, schema);
        self.column_id(&mut hash, group, column)?;
        let first = hash.finalize().into();
        if blocks.reuse_group(&first, start, key)? {
            return Ok(None);
        }
        let mut all = first;
        for i in 1..key.fields.len() {
            self.column_id(&mut hash, group, key.fields[i].column)?;
            all = hash.finalize().into();
            if blocks.reuse_group(&all, start, key)? {
                return Ok(None);
            }
        }
        let encoded = self.encoded(schema, group, key)?;
        if let Some(bytes) = &encoded {
            if blocks.reuse_group(&bytes.first, start, key)? {
                blocks.remember_group(first, start, key);
                return Ok(None);
            }
            if let Some(id) = &bytes.all
                && blocks.reuse_group(id, start, key)?
            {
                blocks.remember_group(all, start, key);
                return Ok(None);
            }
        }
        Ok(Some(Group {
            first,
            all,
            encoded,
        }))
    }

    pub fn locate<'a>(
        &mut self,
        key: &mut Key<'_>,
        blocks: &mut Blocks,
        column: impl Fn(usize, u64) -> Result<(usize, &'a str)>,
    ) -> Result<()> {
        let search = |table: &mut Self, key: &mut Key<'_>, rows| {
            key.columns(rows, |_, field, rows, found| {
                let place = column(field.column, rows.start)?;
                table.matching(place, field, rows, found)
            })
        };
        if key.fields.is_empty() || !blocks.begin_groups() {
            return search(self, key, 0..self.footer.rows).map(|_| ());
        }
        let schema = schema(self.footer, key);
        for group in 0..self.footer.groups.len() {
            let rows = self.starts[group]..self.starts[group + 1];
            if rows.is_empty() {
                continue;
            }
            let Some(ids) = self.check_group(group, &schema, key, blocks)? else {
                continue;
            };
            // If even one window needed a later field, a change to it
            // could introduce a match or a duplicate.
            let start = rows.start;
            let used = search(self, key, rows)?;
            let id = if used == 1 {
                ids.first
            } else if used == key.fields.len() {
                ids.all
            } else {
                // Only a miss can stop between the first and last fields.
                // Revisit the manifest, without rereading the column data
                // or keeping a digest for every possible stopping point.
                let mut hash = self.pieces(group, &schema);
                for field in &key.fields[..used] {
                    self.column_id(&mut hash, group, field.column)?;
                }
                hash.finalize().into()
            };
            blocks.remember_group(id, start, key);
            if let Some(bytes) = ids.encoded {
                if used == 1 {
                    blocks.remember_group(bytes.first, start, key);
                } else if let Some(all) = bytes.all {
                    blocks.remember_group(all, start, key);
                }
            }
        }
        Ok(())
    }
}
