//! Four aligned IPAC header lines describe fixed-width ASCII records.
//! Decode missing values before comparing cells, even when the same
//! bytes meant something else in an earlier version.
mod header;
mod records;
#[cfg(test)]
mod tests;

use super::{
    diff::{self, Plan, Value},
    layout::{Column, Format, Kind},
    reader::{Coverage, Decode, Number, Rows, Schema},
};
use crate::{
    Result,
    report::Report,
    rows::{self, Text},
};
pub(crate) use header::{Header, header};
use records::{Records, invalid};
use std::{borrow::Cow, ops::Range};

struct Field {
    range: Range<usize>,
    null: Vec<u8>,
}

const TEXT: u8 = 1;
const NUMBER: u8 = 2;

impl Header {
    fn encode(&self, row: &[u8], line: u64, into: &mut Vec<u8>) -> Result<()> {
        if !self.aligned(row) {
            return Err(invalid(line, "the fields do not fit the header"));
        }
        for (field, column) in self.fields.iter().zip(&self.columns) {
            let value = row[field.range.clone()].trim_ascii();
            let end = into.len() + column.width as usize;
            if value != field.null {
                // The alignment check admits only printable ASCII.
                let s = str::from_utf8(value).unwrap();
                match column.kind {
                    Kind::Text => {
                        into.push(TEXT);
                        into.extend(value);
                    }
                    Kind::Int => {
                        let n = s
                            .parse::<i64>()
                            .map_err(|_| invalid(line, "invalid integer"))?;
                        into.push(NUMBER);
                        into.extend(n.to_string().as_bytes());
                    }
                    _ => {
                        s.parse::<f64>()
                            .map_err(|_| invalid(line, "invalid number"))?;
                        // Keep the written decimal. Rounding it to a double
                        // here can hide a change in the last digits.
                        into.push(NUMBER);
                        into.extend(value);
                    }
                }
            }
            into.resize(end, 0);
        }
        Ok(())
    }
}

fn value(cell: &[u8]) -> &[u8] {
    &cell[..memchr::memchr(0, cell).unwrap_or(cell.len())]
}

impl<T> Schema for Records<'_, T> {
    fn columns(&self) -> &[Column] {
        &self.header.columns
    }
    fn width(&self) -> usize {
        self.header.width
    }
    fn count(&self) -> u64 {
        self.count
    }
    fn coding(&self) -> (Format, bool) {
        (Format::Ipac, false)
    }
}

impl<T> Decode for Records<'_, T> {
    fn value<'a>(&self, _: usize, cell: &'a [u8]) -> Cow<'a, [u8]> {
        Cow::Borrowed(value(cell))
    }
    fn matches(&self, field: &super::lookup::Field<'_>, cell: &[u8]) -> Option<bool> {
        // A missing cell has no tag. Empty text has a tag and no bytes.
        Some(value(cell).get(1..) == Some(field.text))
    }
    fn decimal<'a>(&self, cell: &'a [u8]) -> Option<&'a [u8]> {
        value(cell).strip_prefix(&[NUMBER])
    }
    fn amount(&self, _: usize, cell: &[u8]) -> Option<Number> {
        let s = str::from_utf8(self.decimal(cell)?).ok()?;
        s.parse()
            .map(Number::Whole)
            .ok()
            .or_else(|| s.parse().map(Number::Real).ok())
    }
    fn show(&mut self, _: u64, _: usize, cell: &[u8]) -> Result<String> {
        Ok(match value(cell) {
            [] => "null".into(),
            [_, text @ ..] => rows::show(text, usize::MAX),
        })
    }
    fn exact(&mut self, _: u64, _: usize, cell: &[u8]) -> Result<String> {
        Ok(match value(cell) {
            [] => "null".into(),
            [TEXT, text @ ..] => format!("{:?}", String::from_utf8_lossy(text)),
            [_, text @ ..] => rows::spelled(text),
        })
    }
    fn full(&mut self, _: u64, _: usize, cell: &[u8]) -> Result<Value> {
        Ok(match value(cell) {
            [] => Value::Missing,
            [_, text @ ..] => Value::Text(text.to_vec()),
        })
    }
}

impl<T> Coverage for Records<'_, T> {
    fn complete(&self) -> bool {
        self.complete
    }
    fn notes(&self, _: u64) -> Option<Vec<String>> {
        Some(self.notes.clone())
    }
}

impl<T: Text> Rows for Records<'_, T> {
    fn total(&self) -> Option<u64> {
        self.complete.then_some(self.count)
    }
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        self.read_rows(rows, into)
    }
    fn offset(&mut self, _: u64) -> Result<Option<u64>> {
        Ok(None)
    }
}

pub(crate) fn describe<T: Text>(
    headers: (&Header, &Header),
    sizes: (u64, u64),
    open: &dyn Fn(bool) -> Result<T>,
    memory: usize,
    report: &mut Report<'_>,
) -> Result<std::result::Result<(), String>> {
    let mut old = headers.0.open(open(false)?, sizes.0, u64::MAX)?;
    let mut new = headers.1.open(open(true)?, sizes.1, u64::MAX)?;
    if headers.0.units != headers.1.units {
        new.notes.push("the IPAC units differ".into());
    }
    let plan = Plan {
        parts: vec![(0..old.count, 0..new.count)],
        outside: (false, false),
        numbers: &mut diff::counted,
    };
    Ok(diff::compare(&mut old, &mut new, plan, memory, None, report)?.map_err(String::from))
}
