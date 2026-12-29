//! Seek and present previously checked records to the table walker.
use super::{CELL, ENDINGS, FAR, Lines, STEP, Sheet, content, number, unquoted};
use crate::table::reader::{Coverage, Decode, Schema};
use crate::{
    Result, bad,
    rows::{self, Text},
    table::{
        diff::{Rows, Value},
        layout::{Column, Format, Kind},
    },
};
use std::{borrow::Cow, ops::Range};

fn cell(value: &[u8], width: usize, into: &mut Vec<u8>) {
    let from = into.len();
    into.resize(from + width, 0);
    let cell = &mut into[from..];
    if value.len() < CELL {
        cell[0] = value.len() as u8;
        cell[1..=value.len()].copy_from_slice(value);
        return;
    }
    cell[0] = FAR;
    cell[1..17].copy_from_slice(&blake3::hash(value).as_bytes()[..16]);
    if let Some(text) = number(value)
        && let Some(space) = cell[17..].get_mut(..text.len())
    {
        space.copy_from_slice(text)
    }
}

/// One version for the walker.
pub(super) struct Side<'a, T> {
    sheet: &'a Sheet,
    lines: Lines<T>,
    columns: Vec<Column>,
    /// The row that comes next, and its line.
    next: (u64, u64),
    /// The row that was asked for last, its line, and its bytes.
    held: Option<(u64, u64)>,
    row: Vec<u8>,
    /// Where its values are in it.
    fields: Vec<Range<usize>>,
    pub(super) notes: Vec<String>,
}
impl<'a, T: Text> Side<'a, T> {
    pub(super) fn new(sheet: &'a Sheet, text: T) -> Self {
        let mut start = 0;
        let columns = sheet.names.iter().zip(&sheet.widths).map(|(name, &width)| {
            let column = Column {
                name: name.clone(),
                start,
                width: width as u32,
                kind: Kind::Decoded,
            };
            start += column.width;
            column
        });
        Self {
            sheet,
            lines: Lines::new(text, sheet.size, sheet.table_id),
            columns: columns.collect(),
            next: (u64::MAX, 0),
            held: None,
            row: Vec::new(),
            fields: Vec::new(),
            notes: Vec::new(),
        }
    }
    /// Stand before a row.
    fn seek(&mut self, row: u64) -> Result<()> {
        let far = row.checked_sub(self.next.0).is_none_or(|n| n > STEP);
        if far {
            let step = row / STEP;
            let place = self.sheet.places.get(step as usize);
            let &(at, line) = place.ok_or_else(|| bad("there is no such row"))?;
            self.lines.seek(at);
            self.next = (step * STEP, line)
        }
        while self.next.0 < row {
            self.take()?;
        }
        Ok(())
    }
    /// The next row and its line.
    fn take(&mut self) -> Result<(Range<usize>, u64)> {
        loop {
            let Ok(Some(row)) = self.lines.next()? else {
                return Err(bad("a row cannot be read again"));
            };
            let bytes = &self.lines.buffer[row.clone()];
            let line = self.next.1;
            self.next.1 += memchr::memchr_iter(b'\n', bytes).count() as u64;
            if self.columns.len() == 1 || !content(bytes).is_empty() {
                self.next.0 += 1;
                return Ok((row, line));
            }
        }
    }
    /// Hold a row, and tell its line.
    fn hold(&mut self, row: u64) -> Result<u64> {
        if let Some((held, line)) = self.held
            && held == row
        {
            return Ok(line);
        }
        self.seek(row)?;
        let (range, line) = self.take()?;
        self.row.clear();
        self.row
            .extend_from_slice(content(&self.lines.buffer[range]));
        let mut start = 0;
        let all = self.sheet.fields(&self.row).map(|field| {
            let place = start..start + field.len();
            start = place.end + 1;
            place
        });
        self.fields = all.collect();
        self.held = Some((row, line));
        Ok(line)
    }
    /// A value as it is in the file, with its quotes. Those of a sheet of a workbook are
    /// not in the workbook, and are left out.
    fn field(&mut self, row: u64, column: usize) -> Result<Cow<'_, [u8]>> {
        self.hold(row)?;
        let place = self.fields.get(column).cloned();
        let field = place.map(|place| &self.row[place]);
        let field = field.ok_or_else(|| bad("a row cannot be read again"))?;
        Ok(match self.sheet.book {
            Some(_) => unquoted(field),
            None => Cow::Borrowed(field),
        })
    }
}
impl<T: Text> Schema for Side<'_, T> {
    fn columns(&self) -> &[Column] {
        &self.columns
    }
    fn width(&self) -> usize {
        self.columns
            .last()
            .map_or(0, |c| (c.start + c.width) as usize)
            + usize::from(self.sheet.verbatim)
    }
    fn count(&self) -> u64 {
        self.sheet.count
    }
    fn coding(&self) -> (Format, bool) {
        match (self.sheet.book, self.sheet.comma) {
            (Some(format), _) => (format, false),
            (None, b'\t') => (Format::Tsv, false),
            (None, _) => (Format::Csv, false),
        }
    }
    /// Text has no types.
    fn holds(&self, _: usize) -> &'static str {
        ""
    }
    fn line_breaks(&self) -> bool {
        self.sheet.verbatim
    }
    fn named(&self) -> bool {
        self.sheet.named
    }
}

impl<T: Text> Decode for Side<'_, T> {
    fn value<'a>(&self, _: usize, cell: &'a [u8]) -> Cow<'a, [u8]> {
        Cow::Borrowed(&cell[..CELL])
    }
    fn decimal<'a>(&self, cell: &'a [u8]) -> Option<&'a [u8]> {
        match cell[0] {
            FAR => number(cell[17..].split(|&b| b == 0).next()?),
            n => number(&cell[1..=usize::from(n)]),
        }
    }
    fn show(&mut self, row: u64, column: usize, _: &[u8]) -> Result<String> {
        Ok(rows::show(&self.field(row, column)?, usize::MAX))
    }
    fn exact(&mut self, row: u64, column: usize, _: &[u8]) -> Result<String> {
        Ok(rows::spelled(&self.field(row, column)?))
    }
    fn full(&mut self, row: u64, column: usize, _: &[u8]) -> Result<Value> {
        Ok(Value::Text(self.field(row, column)?.into_owned()))
    }
    /// Without its quotes. A short value is in the cell, and a long one is read again.
    fn written(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(Some(match cell {
            [n, rest @ ..] if *n != FAR && !self.sheet.verbatim => rest[..usize::from(*n)].to_vec(),
            _ => unquoted(&self.field(row, column)?).into_owned(),
        }))
    }
}

impl<T: Text> Coverage for Side<'_, T> {
    fn notes(&self, rows: u64) -> Option<Vec<String>> {
        let mut notes = self.notes.clone();
        if rows != 0 {
            notes.truncate(notes.len().saturating_sub(1))
        }
        Some(notes)
    }
}

impl<T: Text> Rows for Side<'_, T> {
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        if rows.is_empty() {
            return Ok(true);
        }
        self.seek(rows.start)?;
        for _ in rows {
            let (row, _) = self.take()?;
            let from = into.len();
            let row = &self.lines.buffer[row];
            let body = content(row);
            for (i, field) in self.sheet.fields(body).enumerate() {
                if self.sheet.verbatim {
                    cell(field, CELL, into)
                } else {
                    let width = self
                        .sheet
                        .widths
                        .get(i)
                        .ok_or_else(|| bad("a row cannot be read again"))?;
                    cell(&unquoted(field), *width, into)
                }
            }
            if self.sheet.verbatim {
                let end = &row[body.len()..];
                let index = ENDINGS.iter().position(|&e| e == end);
                into.push(index.ok_or_else(|| bad("a line break cannot be read again"))? as u8)
            }
            if into.len() - from != self.width() {
                return Err(bad("a row cannot be read again"));
            }
        }
        Ok(true)
    }
    fn offset(&mut self, _: u64) -> Result<Option<u64>> {
        Ok(None)
    }
    fn line(&mut self, row: u64) -> Result<Option<u64>> {
        self.hold(row).map(Some)
    }
}
