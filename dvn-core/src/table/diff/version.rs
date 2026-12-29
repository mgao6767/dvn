use super::{
    super::{
        layout::{Column, Format, Kind, Layout, uint},
        stata::Long,
    },
    Number, Rows, Version,
    columns::place,
};
use crate::table::reader::{Coverage, Decode, Schema};
use crate::{Result, Value, report, rows::Text};
use std::borrow::Cow;
use std::ops::Range;

impl<'a, T: Text> Version<'a, T> {
    pub(super) fn new(layout: &'a Layout, text: &'a mut T) -> Self {
        Self {
            layout,
            text,
            marked: false,
            long: None,
        }
    }
    pub fn open(layout: &'a Layout, text: &'a mut T) -> Result<Self> {
        let mut version = Self::new(layout, text);
        version.long = Long::read(layout, version.text)?.map(Box::new);
        Ok(version)
    }
    fn cell<'b>(&'b self, column: usize, cell: &'b [u8]) -> &'b [u8] {
        if self.layout.columns[column].kind == Kind::Other
            && let Some(long) = &self.long
        {
            // Every reference was checked when the row was read.
            return long.get(cell).expect("a checked Stata reference");
        }
        cell
    }
    pub(in crate::table) fn piece(&self, at: u64) -> (crate::format::Id, u64, u64) {
        self.text.piece(at)
    }
    /// Whether every cell is within its row, and all rows are within the file.
    pub fn sound(&self) -> bool {
        let t = self.layout;
        let ends = |c: &Column| u64::from(c.start) + u64::from(c.width);
        let widths: u64 = t.columns.iter().map(|c| u64::from(c.width)).sum();
        t.rows != 0
            && t.row != 0
            && !t.columns.is_empty()
            && widths <= u64::from(t.row)
            && t.columns.iter().all(|c| ends(c) <= u64::from(t.row))
            && t.rows
                .checked_mul(u64::from(t.row))
                .is_some_and(|n| n <= t.size)
    }
    /// Note whether the page of this row marks rows as deleted. SAS leaves such rows where
    /// they are and sets a bit in the type of the page.
    fn marks(&mut self, row: u64) -> Result<()> {
        let t = self.layout;
        let page = match row.checked_sub(t.start_row) {
            Some(past) => past
                .checked_div(t.per_page.into())
                .and_then(|n| n.checked_mul(t.page.into())?.checked_add(t.start)),
            // The rows before the regular pages are on the page before those.
            None => t.start.checked_sub(t.page.into()),
        };
        let kind = page.and_then(|page| (page + u64::from(t.lead)).checked_sub(8));
        let Some(kind) = kind else {
            return Ok(());
        };
        if self.marked || t.format != Format::Sas || t.page == 0 || kind + 2 > t.size {
            return Ok(());
        }
        // Deleted rows that are known are left out, and nothing has to be said of them.
        if !t.gone.is_empty() {
            return Ok(());
        }
        let mut bytes = Vec::with_capacity(2);
        while bytes.len() < 2 {
            let part = self.text.after(kind + bytes.len() as u64, kind + 2)?;
            if part.is_empty() {
                return Ok(());
            }
            bytes.extend_from_slice(part)
        }
        self.marked = uint(t.big_endian, &bytes, 0, 2).is_some_and(|kind| kind & 0x80 != 0);
        Ok(())
    }
    /// The same for the pages at both ends of a stretch. The mark of such a page may have
    /// changed while its rows are outside the stretch.
    pub(super) fn edges(&mut self, bytes: &Range<u64>) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        for at in [bytes.start, bytes.end - 1] {
            // Behind the rows of a page, where SAS notes which are deleted, this is the
            // first row of the next page. The one before it is on the page itself.
            let row = self.layout.row_at(at);
            self.marks(row.saturating_sub(1))?;
            if row < self.layout.rows {
                self.marks(row)?
            }
        }
        Ok(())
    }
    /// Where the first row starts and where the last one ends.
    pub(super) fn rows(&self) -> Option<Range<u64>> {
        let first = self.layout.block(0, 1)?.offset;
        let last = self.layout.block(self.layout.rows - 1, 1)?.offset;
        Some(first..last + u64::from(self.layout.row))
    }
}

impl<T: Text> Schema for Version<'_, T> {
    fn columns(&self) -> &[Column] {
        match &self.long {
            Some(long) => &long.columns,
            None => &self.layout.columns,
        }
    }
    fn width(&self) -> usize {
        self.layout.row as usize
    }
    fn count(&self) -> u64 {
        self.layout.rows
    }
    fn coding(&self) -> (Format, bool) {
        (self.layout.format, self.layout.big_endian)
    }
    fn indirect(&self, column: usize) -> bool {
        self.long.is_some() && self.layout.columns[column].kind == Kind::Other
    }
}

impl<T: Text> Decode for Version<'_, T> {
    fn value<'a>(&self, column: usize, cell: &'a [u8]) -> Cow<'a, [u8]> {
        self.layout
            .value(&self.columns()[column], self.cell(column, cell))
            .into()
    }
    fn amount(&self, column: usize, cell: &[u8]) -> Option<Number> {
        let number = self.layout.number(&self.layout.columns[column], cell);
        number.map(Number::Real)
    }
    fn show(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<String> {
        Ok(self
            .layout
            .show(&self.columns()[column], self.cell(column, cell)))
    }
    fn exact(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<String> {
        Ok(self
            .layout
            .exact(&self.columns()[column], self.cell(column, cell)))
    }
    fn full(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<Value> {
        Ok(self
            .layout
            .full(&self.columns()[column], self.cell(column, cell)))
    }
    fn matches(&self, field: &super::super::lookup::Field<'_>, cell: &[u8]) -> Option<bool> {
        let n = field.column;
        field.fixed(self.layout, &self.columns()[n], self.cell(n, cell))
    }
}

impl<T: Text> Coverage for Version<'_, T> {
    fn marked(&self) -> bool {
        // The header knows of deleted rows before a page with some is read.
        self.marked || self.layout.deleted != 0
    }
}

impl<T: Text> Rows for Version<'_, T> {
    fn locate(
        &mut self,
        key: &mut super::super::lookup::Key<'_>,
        blocks: &mut super::super::lookup::Blocks,
    ) -> Result<()> {
        // Only contiguous rows whose meaning is entirely in the row.
        // Page deletion flags and out-of-line strings need the full reader.
        let t = self.layout;
        if t.page != 0
            || t.start_row != 0
            || t.deleted != 0
            || !t.gone.is_empty()
            || self.long.is_some()
            || t.columns.iter().any(|col| col.kind == Kind::Other)
            || t.row == 0
            || t.rows > t.size.saturating_sub(t.start) / u64::from(t.row)
        {
            return key.scan(self);
        }
        blocks.locate(self, t, key)
    }
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        let mut row = rows.start;
        while row < rows.end {
            let Some(block) = self.layout.block(row, rows.end - row) else {
                return Ok(false);
            };
            let n = block.rows.min(rows.end - row);
            let end = n
                .checked_mul(u64::from(self.layout.row))
                .and_then(|bytes| block.offset.checked_add(bytes))
                .filter(|&end| n != 0 && end <= self.layout.size);
            let Some(end) = end else {
                return Ok(false);
            };
            self.marks(row)?;
            let mut at = block.offset;
            while at < end {
                let part = self.text.after(at, end)?;
                if part.is_empty() {
                    return Ok(false);
                }
                into.extend_from_slice(part);
                at += part.len() as u64;
            }
            row += n;
        }
        if let Some(long) = &self.long {
            for column in self.layout.columns.iter().filter(|c| c.kind == Kind::Other) {
                let mut cells = into.chunks_exact(self.width());
                if cells.any(|row| long.get(&row[place(column)]).is_none()) {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
    fn offset(&mut self, row: u64) -> Result<Option<u64>> {
        Ok(self.layout.block(row, 1).map(|block| block.offset))
    }
    fn batch(&self) -> usize {
        self.long
            .as_ref()
            .map_or(report::BATCH, |long| long.batch.min(report::BATCH))
    }
}
