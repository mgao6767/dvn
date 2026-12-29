//! Read listed rows of the old version in file order, then show them
//! in the order of the matching rows of the new version.
use super::super::{Column, Format, Number, Rows, Value, columns::plain, compare::ROWS, place};
use super::{BATCH, changes::gather};
use crate::Result;
use crate::table::reader::{Coverage, Decode, Schema};
use std::borrow::Cow;
use std::{collections::BTreeMap, ops::Range};

/// An old version whose rows are shown in the order of the new one. Some formats can only
/// go forward, so what will be shown is read before that, in the order of the file.
pub(super) struct Ahead<'a> {
    rows: &'a mut dyn Rows,
    bytes: BTreeMap<u64, Vec<u8>>,
    shown: BTreeMap<(u64, usize), String>,
    full: BTreeMap<(u64, usize), Value>,
    lines: BTreeMap<u64, u64>,
}
impl<'a> Ahead<'a> {
    pub(super) fn new(rows: &'a mut dyn Rows) -> Self {
        Self {
            rows,
            bytes: BTreeMap::new(),
            shown: BTreeMap::new(),
            full: BTreeMap::new(),
            lines: BTreeMap::new(),
        }
    }
}

impl Schema for Ahead<'_> {
    fn columns(&self) -> &[Column] {
        self.rows.columns()
    }
    fn width(&self) -> usize {
        self.rows.width()
    }
    fn count(&self) -> u64 {
        self.rows.count()
    }
    fn coding(&self) -> (Format, bool) {
        self.rows.coding()
    }
    fn holds(&self, column: usize) -> &'static str {
        self.rows.holds(column)
    }
    fn narrow(&self, column: usize) -> bool {
        self.rows.narrow(column)
    }
    fn named(&self) -> bool {
        self.rows.named()
    }
}

impl Decode for Ahead<'_> {
    fn value<'a>(&self, column: usize, cell: &'a [u8]) -> Cow<'a, [u8]> {
        self.rows.value(column, cell)
    }
    fn amount(&self, column: usize, cell: &[u8]) -> Option<Number> {
        self.rows.amount(column, cell)
    }
    fn decimal<'a>(&self, cell: &'a [u8]) -> Option<&'a [u8]> {
        self.rows.decimal(cell)
    }
    fn show(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        match self.shown.get(&(row, column)) {
            Some(text) => Ok(text.clone()),
            None => self.rows.show(row, column, cell),
        }
    }
    fn exact(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        self.rows.exact(row, column, cell)
    }
    fn full(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Value> {
        match self.full.get(&(row, column)) {
            Some(value) => Ok(value.clone()),
            None => self.rows.full(row, column, cell),
        }
    }
    fn written(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Option<Vec<u8>>> {
        self.rows.written(row, column, cell)
    }
}

impl Coverage for Ahead<'_> {
    fn marked(&self) -> bool {
        self.rows.marked()
    }
    fn notes(&self, rows: u64) -> Option<Vec<String>> {
        self.rows.notes(rows)
    }
    fn unread(&self) -> Vec<(String, &'static str)> {
        self.rows.unread()
    }
}

impl Rows for Ahead<'_> {
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        match self.bytes.get(&rows.start) {
            Some(row) if rows.end == rows.start + 1 => {
                into.clone_from(row);
                Ok(true)
            }
            _ => self.rows.read(rows, into),
        }
    }
    fn offset(&mut self, row: u64) -> Result<Option<u64>> {
        self.rows.offset(row)
    }
    fn line(&mut self, row: u64) -> Result<Option<u64>> {
        match self.lines.get(&row) {
            Some(line) => Ok(Some(*line)),
            None => self.rows.line(row),
        }
    }
    fn batch(&self) -> usize {
        let cells = (1 << 18) / self.columns().len().max(1);
        cells
            .min((16 << 20) / self.width().max(1))
            .clamp(1, BATCH)
            .min(self.rows.batch())
    }
    fn ahead(&mut self, rows: &[u64], columns: &[usize], full: bool) -> Result<bool> {
        (self.shown, self.full, self.lines) = Default::default();
        let mut bytes = BTreeMap::new();
        let sound = gather(self.rows, rows, ROWS, |n, row| {
            bytes.insert(rows[n], row.to_vec());
        })?;
        for (&row, cells) in &bytes {
            if let Some(line) = self.rows.line(row)? {
                self.lines.insert(row, line);
            }
            for &column in columns {
                let cell = &cells[place(&self.rows.columns()[column])];
                if full {
                    let value = self.rows.full(row, column, cell)?;
                    self.full.insert((row, column), value);
                } else {
                    let text = plain(self.rows, row, column, cell)?;
                    self.shown.insert((row, column), text);
                }
            }
        }
        self.bytes = bytes;
        Ok(sound)
    }
}
