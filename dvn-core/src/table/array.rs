//! Dense arrays. Each row runs along the fastest axis, so even a slice
//! near the end of a large volume takes one contiguous read. A vector
//! has one observation per row. The other axes stay in storage order.
use super::{
    diff::{self, Answer, Number, Plan, Rows, Value},
    layout::{COLUMNS, Column, Format, HEADER, Kind, plain, uint},
};
use crate::{
    Result,
    report::Report,
    rows::{self, Text},
};
use std::ops::Range;

mod fits;
mod mrc;
mod nifti;
mod numpy;

const SIZE: &str = "the array size does not agree with the file";
const BAD: &str = "the array header cannot be read";
const TYPE: &str = "the array is not of a supported numeric type";
const SCALE: &str = "scaled image values cannot be read";

pub(crate) fn starts(head: &[u8]) -> Option<Format> {
    if head.starts_with(b"\x93NUMPY") {
        Some(Format::Npy)
    } else if head.starts_with(b"SIMPLE  = ")
        && head.get(10..30).is_some_and(|v| v.trim_ascii() == b"T")
    {
        Some(Format::Fits)
    } else if head.get(344..348) == Some(b"n+1\0") {
        Some(Format::Nifti)
    } else if head.get(208..212) == Some(b"MAP ") && head.get(214..216) == Some(b"\0\0") {
        Some(Format::Mrc)
    } else {
        None
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Type {
    Signed,
    Unsigned,
    Float,
    Bool,
}
struct Grid {
    shape: Vec<u64>,
    first: bool,
    big: bool,
    kind: Type,
    bytes: usize,
    /// FITS can store an unsigned integer with the sign bit inverted.
    biased: bool,
}
pub(crate) struct Array<T> {
    text: T,
    format: Format,
    grid: Grid,
    header: Vec<u8>,
    columns: Vec<Column>,
    count: u64,
    notes: Vec<String>,
}

/// Read the header only. Bound its length before trusting any offset.
pub(crate) fn open<T: Text>(format: Format, size: u64, mut text: T) -> Result<Answer<Array<T>>> {
    let mut head = Vec::new();
    let mut end = match format {
        Format::Npy => 12,
        Format::Fits => 2880,
        Format::Nifti => 352,
        Format::Mrc => 1024,
        _ => return Ok(Err(BAD)),
    };
    loop {
        if end > size {
            return Ok(Err(SIZE));
        }
        if end > HEADER {
            return Ok(Err("the array header exceeds 8 MiB"));
        }
        let start = head.len();
        while (head.len() as u64) < end {
            let part = text.after(head.len() as u64, end)?;
            if part.is_empty() {
                return Ok(Err(SIZE));
            }
            head.extend_from_slice(part);
        }
        if format == Format::Fits {
            if head[start..]
                .as_chunks::<80>()
                .0
                .iter()
                .any(|c| &c[..8] == b"END     ")
            {
                break;
            }
            end += 2880;
        } else if start == 0 {
            let offset = match format {
                Format::Npy => numpy::offset(&head),
                Format::Mrc => mrc::offset(&head),
                _ => nifti::offset(&head),
            };
            end = match offset {
                Ok(n) => n,
                Err(why) => return Ok(Err(why)),
            };
            if end < head.len() as u64 {
                return Ok(Err(BAD));
            }
        } else {
            break;
        }
    }
    let grid = match format {
        Format::Npy => numpy::read(&head),
        Format::Fits => fits::read(&head),
        Format::Mrc => mrc::read(&head),
        _ => nifti::read(&head),
    };
    let grid = match grid {
        Ok(grid) => grid,
        Err(why) => return Ok(Err(why)),
    };
    let mut bytes = grid.bytes as u64;
    for &axis in &grid.shape {
        let Some(n) = bytes.checked_mul(axis) else {
            return Ok(Err(SIZE));
        };
        bytes = n;
    }
    let padding = if format == Format::Fits {
        (2880 - bytes % 2880) % 2880
    } else {
        0
    };
    if bytes.checked_add(padding) != Some(size - end) {
        return Ok(Err(SIZE));
    }
    if padding != 0 {
        let mut tail = Vec::new();
        rows::read(&mut text, size - padding..size, &mut tail)?;
        if tail.iter().any(|&v| v != 0) {
            return Ok(Err("unexpected data after the FITS image"));
        }
    }
    let cols = match grid.shape.as_slice() {
        [] | [_] => 1,
        shape if grid.first => shape[0],
        shape => shape[shape.len() - 1],
    };
    if cols == 0 || cols > COLUMNS as u64 {
        return Ok(Err("the length of the array row is not supported"));
    }
    let count = bytes / grid.bytes as u64 / cols;
    let columns = (0..cols as usize)
        .map(|i| Column {
            name: (i + 1).to_string(),
            start: (i * grid.bytes) as u32,
            width: grid.bytes as u32,
            kind: match grid.kind {
                Type::Float if grid.bytes == 4 => Kind::Float,
                Type::Float => Kind::Double,
                Type::Bool => Kind::Decoded,
                _ => Kind::Int,
            },
        })
        .collect();
    Ok(Ok(Array {
        text,
        format,
        grid,
        header: head,
        columns,
        count,
        notes: Vec::new(),
    }))
}

impl<T> Array<T> {
    pub(crate) fn note(&self) -> String {
        let axes: Vec<_> = self.grid.shape.iter().map(u64::to_string).collect();
        let shape = axes.join(" x ");
        let kind = match self.grid.kind {
            Type::Signed => "int",
            Type::Unsigned => "uint",
            Type::Float => "float",
            Type::Bool => "bool",
        };
        let bits = self.grid.bytes * 8;
        match axes.len() {
            0 => format!("{kind}{bits} scalar"),
            1 => format!("{kind}{bits} vector of length {shape}"),
            n => {
                let axis = if self.grid.first { 1 } else { n };
                format!("{kind}{bits} array, shape {shape}, columns along axis {axis}")
            }
        }
    }
    fn number(&self, cell: &[u8]) -> Number {
        let n = uint(self.grid.big, cell, 0, cell.len()).unwrap();
        let shift = 64 - 8 * cell.len();
        match self.grid.kind {
            Type::Signed => Number::Whole(((n << shift) as i64 >> shift).into()),
            Type::Unsigned if self.grid.biased => Number::Whole((n ^ (1 << (63 - shift))).into()),
            Type::Unsigned | Type::Bool => Number::Whole(n.into()),
            Type::Float if cell.len() == 4 => Number::Real(f32::from_bits(n as u32).into()),
            Type::Float => Number::Real(f64::from_bits(n)),
        }
    }
    fn written_value(&self, cell: &[u8]) -> String {
        match self.number(cell) {
            Number::Whole(n) if self.grid.kind == Type::Bool => (n != 0).to_string(),
            Number::Whole(n) => n.to_string(),
            Number::Real(v) if cell.len() == 4 => plain(v as f32, v),
            Number::Real(v) => plain(v, v),
        }
    }
}

impl<T: Text> Rows for Array<T> {
    fn columns(&self) -> &[Column] {
        &self.columns
    }
    fn width(&self) -> usize {
        self.columns.len() * self.grid.bytes
    }
    fn count(&self) -> u64 {
        self.count
    }
    fn coding(&self) -> (Format, bool) {
        (self.format, self.grid.big)
    }
    fn named(&self) -> bool {
        false
    }
    fn holds(&self, _: usize) -> &'static str {
        if self.grid.kind == Type::Bool {
            "boolean"
        } else {
            "number"
        }
    }
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        if rows.start > rows.end || rows.end > self.count {
            return Ok(false);
        }
        let at = |i| self.header.len() as u64 + i * self.width() as u64;
        let range = at(rows.start)..at(rows.end);
        rows::read(&mut self.text, range, into)?;
        Ok(true)
    }
    fn value(&self, _: usize, cell: &[u8]) -> Vec<u8> {
        self.written_value(cell).into_bytes()
    }
    fn amount(&self, _: usize, cell: &[u8]) -> Option<Number> {
        Some(self.number(cell))
    }
    fn show(&mut self, _: u64, _: usize, cell: &[u8]) -> Result<String> {
        Ok(self.written_value(cell))
    }
    fn exact(&mut self, _: u64, _: usize, cell: &[u8]) -> Result<String> {
        Ok(self.written_value(cell))
    }
    fn full(&mut self, _: u64, _: usize, cell: &[u8]) -> Result<Value> {
        Ok(Value::Text(self.written_value(cell).into_bytes()))
    }
    fn offset(&mut self, _: u64) -> Result<Option<u64>> {
        Ok(None)
    }
    fn notes(&self, _: u64) -> Option<Vec<String>> {
        Some(self.notes.clone())
    }
}

pub(crate) fn describe<T: Text>(
    format: Format,
    sizes: (u64, u64),
    source: &dyn Fn(bool) -> Result<T>,
    memory: usize,
    report: &mut Report<'_>,
) -> Result<Answer<()>> {
    let mut old = match open(format, sizes.0, source(false)?)? {
        Ok(a) => a,
        Err(why) => return Ok(Err(why)),
    };
    let mut new = match open(format, sizes.1, source(true)?)? {
        Ok(a) => a,
        Err(why) => return Ok(Err(why)),
    };
    let (a, b) = (&old.grid, &new.grid);
    if a.shape != b.shape
        || a.first != b.first && a.shape.len() > 1
        || format == Format::Mrc && mrc::axes(&old.header) != mrc::axes(&new.header)
    {
        return Ok(Err("the arrays have a different shape or axis order"));
    }
    if (a.kind, a.bytes, a.biased) != (b.kind, b.bytes, b.biased) {
        return Ok(Err("the arrays have different element types"));
    }
    if let Err(why) = diff::filled(&old, &new) {
        return Ok(Err(why));
    }
    new.notes.push(new.note());
    if old.header != new.header {
        new.notes.push(
            match format {
                Format::Npy => "the array header differs",
                _ => "the image header differs. Check that the coordinates still agree",
            }
            .into(),
        );
    }
    let plan = Plan {
        parts: vec![(0..old.count(), 0..new.count())],
        outside: (false, false),
        numbers: &mut diff::counted,
    };
    diff::compare(&mut old, &mut new, plan, memory, None, report)
}
