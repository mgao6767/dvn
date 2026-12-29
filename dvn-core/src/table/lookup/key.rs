//! Match an exact spelling and reject a second occurrence of the key.
use super::{cell, value};
use crate::{
    Error, Result, bad,
    table::{
        diff::{Rows, Value},
        layout::{Column, Kind, Layout},
    },
};
use std::ops::Range;

#[derive(Clone, Copy)]
pub(crate) struct Field<'a> {
    pub column: usize,
    pub text: &'a [u8],
    pub integer: Option<i128>,
}
impl<'a> Field<'a> {
    pub fn new(column: usize, text: &'a [u8]) -> Self {
        // A leading zero, a plus sign and -0 all matter.
        let integer = std::str::from_utf8(text)
            .ok()
            .and_then(|s| s.parse::<i128>().ok())
            .filter(|n| n.to_string().as_bytes() == text);
        Self {
            column,
            text,
            integer,
        }
    }
    /// Whole numbers written in decimal without an exponent. Keep
    /// negative zero, fractions and larger doubles with the formatter.
    pub fn whole(&self, v: f64) -> Option<bool> {
        if v.abs() <= (1u64 << 53) as f64 && v.fract() == 0.0 && v.to_bits() != (-0.0f64).to_bits()
        {
            Some(self.integer == Some(v as i128))
        } else {
            None
        }
    }
    /// Padded strings and integer IDs in a fixed layout. Decoding still
    /// belongs to the format, including byte order and missing values.
    pub fn fixed(&self, layout: &Layout, column: &Column, cell: &[u8]) -> Option<bool> {
        match column.kind {
            // Padding only shortens the right end. Most identifiers
            // differ before it, so avoid looking for it in every row.
            Kind::Text => Some(cell.starts_with(self.text) && layout.unpadded(cell) == self.text),
            Kind::Int | Kind::Double => self.whole(layout.number(column, cell)?),
            _ => None,
        }
    }
}

pub(crate) struct Key<'a> {
    /// In file order, each column once.
    pub fields: Vec<Field<'a>>,
    pub row: Option<u64>,
}
impl Key<'_> {
    pub fn found(&mut self, row: u64) -> Result<()> {
        if self.row.replace(row).is_some() {
            return Err(Error::invalid("more than one row has this key").named("duplicate-key"));
        }
        Ok(())
    }
    pub fn scan(&mut self, rows: &mut (impl Rows + ?Sized)) -> Result<()> {
        self.scan_rows(rows, 0..rows.count(), &mut Vec::new())
    }
    pub(super) fn scan_rows(
        &mut self,
        rows: &mut (impl Rows + ?Sized),
        range: Range<u64>,
        bytes: &mut Vec<u8>,
    ) -> Result<()> {
        let width = rows.width();
        let batch = rows.batch().min((1 << 20) / width.max(1)).max(1) as u64;
        let mut start = range.start;
        while start < range.end {
            crate::watch::check()?;
            let end = range.end.min(start.saturating_add(batch));
            if width == 0
                || !rows.read(start..end, bytes)?
                || bytes.len() != (end - start) as usize * width
            {
                return Err(bad("a row cannot be read"));
            }
            for (at, row) in (start..end).zip(bytes.chunks_exact(width)) {
                if self.matches(rows, at, row)? {
                    self.found(at)?;
                }
            }
            start = end;
        }
        Ok(())
    }
    pub(super) fn matches(
        &self,
        rows: &mut (impl super::Decode + ?Sized),
        at: u64,
        row: &[u8],
    ) -> Result<bool> {
        for field in &self.fields {
            let col = field.column;
            let cell = cell(rows, row, col)?;
            let hit = match rows.matches(field, cell) {
                Some(hit) => hit,
                None => matches!(value(rows, at, col, cell)?, Value::Text(v) if v == field.text),
            };
            if !hit {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
