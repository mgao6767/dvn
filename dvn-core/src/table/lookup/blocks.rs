//! Reuse key lookups across revisions of a table.
//! Positions are relative to a block. Each occurrence of the block in a
//! file counts, including a second copy of a block containing the key.
mod cache;

use super::Key;
use crate::{
    Result,
    format::Id,
    rows::Text,
    table::{
        diff::Version,
        layout::{Format, Kind, Layout},
    },
};
use cache::{Budget, Cache};

/// Which bytes to compare, how to interpret them and what to look for.
/// The columns being displayed may change without affecting this test.
#[derive(Hash, PartialEq, Eq)]
struct Shape {
    format: Format,
    big_endian: bool,
    width: u32,
    fields: Vec<(u32, u32, Kind, Vec<u8>)>,
}

impl Shape {
    fn bytes(&self) -> usize {
        size_of_val(self.fields.as_slice())
            + self.fields.iter().map(|field| field.3.len()).sum::<usize>()
    }

    fn new(layout: &Layout, key: &Key<'_>) -> Self {
        let fields = key.fields.iter().map(|field| {
            let col = &layout.columns[field.column];
            (col.start, col.width, col.kind.clone(), field.text.to_vec())
        });
        Self {
            format: layout.format,
            big_endian: layout.big_endian,
            width: layout.row,
            fields: fields.collect(),
        }
    }
}

/// Complete rows starting at this offset in a piece. Include the length
/// so a wrong manifest length cannot reuse a known answer.
#[derive(Hash, PartialEq, Eq)]
struct Block {
    shape: usize,
    piece: Id,
    length: u64,
    offset: u64,
    rows: u64,
}

#[derive(Clone, Copy)]
struct Answer {
    /// A short name for the starting block in the table of crossing rows.
    id: usize,
    /// None means we checked all the complete rows and found no match.
    row: Option<u64>,
}

/// The last row can continue into a different piece in another revision.
/// Only that row needs checking again when the next piece changes.
#[derive(Hash, PartialEq, Eq)]
struct Tail {
    block: usize,
    piece: Id,
    length: u64,
}

pub(crate) struct Blocks {
    shapes: Cache<Shape, usize>,
    hits: Cache<Block, Answer>,
    tails: Cache<Tail, bool>,
    groups: Cache<Id, Option<u64>>,
    budget: Budget,
    next: usize,
}

impl Blocks {
    pub fn new(room: usize) -> Self {
        Self {
            shapes: Cache::new(Shape::bytes),
            hits: Cache::new(|_| 0),
            tails: Cache::new(|_| 0),
            groups: Cache::new(|_| 0),
            budget: Budget::new(room),
            next: 0,
        }
    }

    /// A layout or block may disappear while other numbers remain in
    /// use. Never give its number to a different layout or block.
    fn number(&mut self) -> Option<usize> {
        self.next = self.next.checked_add(1)?;
        Some(self.next)
    }

    fn advance(&mut self) {
        if self.budget.advance() {
            self.tails.expire(&mut self.budget);
            self.hits.expire(&mut self.budget);
            self.shapes.expire(&mut self.budget);
            self.groups.expire(&mut self.budget);
        }
    }

    /// With no room for even one answer, search the whole table as usual.
    pub(in crate::table) fn begin_groups(&mut self) -> bool {
        self.advance();
        self.groups.available(&self.budget)
    }

    /// Count each occurrence of a group, even when it has moved.
    pub(in crate::table) fn reuse_group(
        &mut self,
        id: &Id,
        start: u64,
        key: &mut Key<'_>,
    ) -> Result<bool> {
        let Some(row) = self.groups.get(id, &self.budget) else {
            return Ok(false);
        };
        if let Some(row) = row {
            key.found(start + row)?;
        }
        Ok(true)
    }

    /// A match before this group belongs to a previous group.
    pub(in crate::table) fn remember_group(&mut self, id: Id, start: u64, key: &Key<'_>) {
        let row = key.row.and_then(|row| row.checked_sub(start));
        self.groups.insert(id, row, &mut self.budget);
    }

    fn shape(&mut self, shape: Shape) -> Option<usize> {
        if let Some(id) = self.shapes.get(&shape, &self.budget) {
            return Some(id);
        }
        let id = self.number()?;
        self.shapes
            .insert(shape, id, &mut self.budget)
            .then_some(id)
    }

    /// Return the block number for the row that may follow these rows.
    fn complete(
        &mut self,
        rows: &mut Version<'_, impl Text>,
        key: &mut Key<'_>,
        start: u64,
        block: Block,
        bytes: &mut Vec<u8>,
    ) -> Result<Option<usize>> {
        if let Some(answer) = self.hits.get(&block, &self.budget) {
            if let Some(row) = answer.row {
                key.found(start + row)?;
            }
            return Ok(Some(answer.id));
        }
        key.scan_rows(rows, start..start + block.rows, bytes)?;
        let Some(id) = self.number() else {
            return Ok(None);
        };
        let row = key.row.and_then(|row| row.checked_sub(start));
        let saved = self
            .hits
            .insert(block, Answer { id, row }, &mut self.budget);
        Ok(saved.then_some(id))
    }

    fn crossing(
        &mut self,
        rows: &mut Version<'_, impl Text>,
        key: &mut Key<'_>,
        row: u64,
        tail: Tail,
        bytes: &mut Vec<u8>,
    ) -> Result<()> {
        if let Some(found) = self.tails.get(&tail, &self.budget) {
            if found {
                key.found(row)?;
            }
        } else {
            key.scan_rows(rows, row..row + 1, bytes)?;
            self.tails
                .insert(tail, key.row == Some(row), &mut self.budget);
        }
        Ok(())
    }

    pub(in crate::table) fn locate(
        &mut self,
        rows: &mut Version<'_, impl Text>,
        layout: &Layout,
        key: &mut Key<'_>,
    ) -> Result<()> {
        self.advance();
        let Some(shape) = self.shape(Shape::new(layout, key)) else {
            return key.scan(rows);
        };
        let mut bytes = Vec::new();
        let width = u64::from(layout.row);
        let mut start = 0;
        while start < layout.rows {
            crate::watch::check()?;
            let at = layout.start + start * width;
            let (piece, offset, left) = rows.piece(at);
            let block = Block {
                shape,
                piece,
                length: offset + left,
                offset,
                rows: (left / width).min(layout.rows - start),
            };
            let end = start + block.rows;
            let id = self.complete(rows, key, start, block, &mut bytes)?;
            start = end;
            if end < layout.rows && !left.is_multiple_of(width) {
                let (piece, _, length) = rows.piece(at + left);
                if let Some(block) = id
                    && width - left % width <= length
                {
                    let tail = Tail {
                        block,
                        piece,
                        length,
                    };
                    self.crossing(rows, key, end, tail, &mut bytes)?;
                } else {
                    // A third piece contributes to this row, or the cache is full.
                    key.scan_rows(rows, end..end + 1, &mut bytes)?;
                }
                start += 1;
            }
        }
        Ok(())
    }
}
