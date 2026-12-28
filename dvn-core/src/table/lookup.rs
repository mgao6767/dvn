//! Look up a unique key. A key compares exact spellings, even when a
//! reader can compare the stored numbers directly.
use super::{
    diff::{Rows, Value, place},
    layout::{Column, Kind, Layout},
};
use crate::{Error, Result, bad, report};
use std::collections::BTreeMap;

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
            Kind::Text => Some(layout.unpadded(cell) == self.text),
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
        let width = rows.width();
        let batch = rows.batch().min((1 << 20) / width.max(1)).max(1) as u64;
        let mut bytes = Vec::new();
        let mut start = 0;
        while start < rows.count() {
            crate::watch::check()?;
            let end = rows.count().min(start.saturating_add(batch));
            if !rows.read(start..end, &mut bytes)? || bytes.len() != (end - start) as usize * width
            {
                return Err(bad("a row cannot be read"));
            }
            'row: for at in start..end {
                let row = &bytes[(at - start) as usize * width..][..width];
                for field in &self.fields {
                    let col = field.column;
                    let cell = cell(rows, row, col)?;
                    let hit = match rows.matches(field, cell) {
                        Some(hit) => hit,
                        None => {
                            matches!(value(rows, at, col, cell)?, Value::Text(v) if v == field.text)
                        }
                    };
                    if !hit {
                        continue 'row;
                    }
                }
                self.found(at)?;
            }
            start = end;
        }
        Ok(())
    }
}
fn cell<'a>(rows: &(impl Rows + ?Sized), row: &'a [u8], column: usize) -> Result<&'a [u8]> {
    row.get(place(&rows.columns()[column]))
        .ok_or_else(|| bad("a cell cannot be read"))
}
pub fn unread(name: &str, row: u64, reason: &str) -> Error {
    Error::invalid(format!("cannot read {name} in row {}: {reason}", row + 1))
}
fn value(rows: &mut (impl Rows + ?Sized), row: u64, column: usize, cell: &[u8]) -> Result<Value> {
    if rows.holds(column).is_empty() {
        // Delimited text without quotes, just as for a table ID.
        return Ok(rows
            .written(row, column, cell)?
            .map_or(Value::Missing, Value::Text));
    }
    match rows.full(row, column, cell)? {
        Value::NotRead(reason) => {
            let name = if rows.named() {
                rows.columns()[column].name.clone()
            } else {
                (column + 1).to_string()
            };
            Err(unread(&name, row, reason))
        }
        v => Ok(v),
    }
}

/// What to look for in one file. Resolve the names again for each
/// version since the order of the columns may have changed.
pub(crate) struct Query<'a> {
    pub path: &'a str,
    pub key: &'a BTreeMap<String, String>,
    pub columns: &'a [String],
    pub found: Option<BTreeMap<String, Value>>,
}
impl<'a> Query<'a> {
    pub fn resolve(&self, names: &[String]) -> Result<(Key<'a>, BTreeMap<String, usize>)> {
        let column = |name: &str| match &report::named(name, names)[..] {
            [n] => Ok(*n),
            [] => Err(report::unknown(name, self.path, names)),
            _ => Err(Error::invalid(format!(
                "more than one column is called {name}"
            ))),
        };
        let mut keys = BTreeMap::new();
        for (name, wanted) in self.key {
            if keys.insert(column(name)?, wanted.as_bytes()).is_some() {
                return Err(Error::invalid(format!("the key names {name} twice")));
            }
        }
        let mut selected = BTreeMap::new();
        if self.columns.is_empty() {
            for (n, name) in names.iter().enumerate() {
                if !keys.contains_key(&n) && selected.insert(name.clone(), n).is_some() {
                    return Err(Error::invalid(format!(
                        "more than one column is called {name}"
                    )));
                }
            }
        } else {
            for name in self.columns {
                selected.insert(name.clone(), column(name)?);
            }
        }
        let key = Key {
            fields: keys.into_iter().map(|(n, v)| Field::new(n, v)).collect(),
            row: None,
        };
        Ok((key, selected))
    }
    pub fn find(&mut self, rows: &mut dyn Rows) -> Result<()> {
        let names: Vec<_> = rows
            .columns()
            .iter()
            .enumerate()
            .map(|(n, c)| {
                if rows.named() {
                    c.name.clone()
                } else {
                    (n + 1).to_string()
                }
            })
            .collect();
        let (mut key, selected) = self.resolve(&names)?;
        if !self.columns.is_empty() {
            let mut needed: Vec<_> = key.fields.iter().map(|f| f.column).collect();
            needed.extend(selected.values().copied());
            rows.project(&needed);
        }
        rows.locate(&mut key)?;
        let mut found = None;
        if let Some(at) = key.row {
            let mut row = Vec::new();
            if !rows.read(at..at + 1, &mut row)? || row.len() != rows.width() {
                return Err(bad("a row cannot be read"));
            }
            let mut values = BTreeMap::new();
            for (name, n) in selected {
                let cell = cell(rows, &row, n)?;
                values.insert(name, value(rows, at, n, cell)?);
            }
            found = Some(values);
        }
        if rows.marked() || !rows.complete() {
            return Err(Error::invalid(
                "the table has deleted rows or datasets that cannot be read",
            ));
        }
        self.found = found;
        Ok(())
    }
}
