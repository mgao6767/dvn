//! Map physical cells to columns. A very long text occupies several
//! consecutive variables, but contributes a single column to a row.
use super::{
    super::{super::layout::Column, DAMAGED, EMPTY, LONG, MOST, SEGMENT, held},
    Dictionary, Step, Stop, Var,
};
use crate::rows;
use std::collections::BTreeMap;

fn trimmed(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().rposition(|b| !matches!(b, b' ' | 0));
    &bytes[..end.map_or(0, |n| n + 1)]
}

/// `NAME=VALUE` entries between tabs, as the later records of a dictionary list them.
fn pairs(text: &[u8]) -> impl Iterator<Item = (&[u8], &[u8])> {
    text.split(|b| *b == b'\t').filter_map(|entry| {
        let entry = trimmed(entry);
        let start = entry.iter().position(|b| *b != 0).unwrap_or(entry.len());
        let entry = &entry[start..];
        let at = entry.iter().position(|b| *b == b'=')?;
        Some((&entry[..at], &entry[at + 1..]))
    })
}

struct Field<'a> {
    name: &'a [u8],
    parts: usize,
    width: usize,
}

#[derive(Default)]
pub(super) struct Row {
    pub(super) columns: Vec<Column>,
    pub(super) pieces: Vec<(usize, usize, usize)>,
    pub(super) width: usize,
}

impl Row {
    fn add(&mut self, cell: usize, len: usize) {
        self.pieces.push((cell * 8, self.width, len));
        self.width += len;
    }
}

impl Dictionary {
    fn fields(&self) -> Step<Vec<Field<'_>>> {
        let vars = &self.vars;
        let ends = vars.iter().skip(1).map(|v| v.cell).chain([self.cells]);
        let mut fields = Vec::with_capacity(vars.len());
        let mut by_name = BTreeMap::new();
        for (var, end) in vars.iter().zip(ends) {
            if var.width.max(1).div_ceil(8) != end - var.cell {
                return Err(Stop::Why(DAMAGED));
            }
            let name = trimmed(&var.short);
            // An extension always refers to the first variable of that name.
            if !self.names.is_empty() || !self.long.is_empty() {
                by_name.entry(name).or_insert(fields.len());
            }
            fields.push(Field {
                name,
                parts: 1,
                width: var.width,
            });
        }
        for (name, len) in pairs(&self.long) {
            let len = std::str::from_utf8(len)
                .ok()
                .and_then(|n| n.parse::<usize>().ok());
            let first = by_name.get(name).copied();
            let (Some(len), Some(first)) = (len, first) else {
                return Err(Stop::Why(DAMAGED));
            };
            let count = len.div_ceil(SEGMENT);
            let segments = vars.get(first..first + count).unwrap_or(&[]);
            let fits = |(n, v): (usize, &Var)| v.width > 0 && v.width >= held(len, n);
            if len == 0 || segments.is_empty() || !segments.iter().enumerate().all(fits) {
                return Err(Stop::Why(DAMAGED));
            }
            (fields[first].parts, fields[first].width) = (count, len)
        }
        for (short, name) in pairs(&self.names) {
            if let Some(&i) = by_name.get(short) {
                fields[i].name = name
            }
        }
        Ok(fields)
    }

    pub(super) fn row(&self) -> Step<Row> {
        let fields = self.fields()?;
        if fields.is_empty() {
            return Err(Stop::Why(EMPTY));
        }
        let mut row = Row::default();
        let mut n = 0;
        while n < fields.len() {
            let field = &fields[n];
            let var = &self.vars[n];
            let start = row.width;
            if field.parts == 1 {
                // A number occupies one cell.
                row.add(var.cell, if field.width == 0 { 8 } else { field.width })
            } else {
                for (k, segment) in self.vars[n..n + field.parts].iter().enumerate() {
                    match held(field.width, k) {
                        0 => break,
                        part => row.add(segment.cell, part),
                    }
                }
            }
            if row.width as u64 > MOST {
                return Err(Stop::Why(LONG));
            }
            row.columns.push(Column {
                name: rows::spelled(field.name),
                start: start as u32,
                width: (row.width - start) as u32,
                kind: var.kind.clone(),
            });
            n += field.parts
        }
        Ok(row)
    }
}
