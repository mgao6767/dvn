//! Resolve a key and the columns to show in each revision. Only the
//! position of the matching row can be reused. Read its values here.
mod blocks;
mod columns;
mod key;

use super::{
    diff::place,
    reader::{Decode, Rows, Schema},
};
use crate::Value;
use crate::{Error, Result, bad, report};
use std::collections::BTreeMap;

pub(crate) use blocks::Blocks;
pub(crate) use key::{Field, Key};

fn cell<'a>(rows: &(impl Schema + ?Sized), row: &'a [u8], column: usize) -> Result<&'a [u8]> {
    row.get(place(&rows.columns()[column]))
        .ok_or_else(|| bad("a cell cannot be read"))
}
pub fn unread(name: &str, row: u64, reason: &str) -> Error {
    Error::invalid(format!("cannot read {name} in row {}: {reason}", row + 1))
}
fn value(rows: &mut (impl Decode + ?Sized), row: u64, column: usize, cell: &[u8]) -> Result<Value> {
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
    pub blocks: &'a mut Blocks,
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
    fn prepare(&self, rows: &(impl Schema + ?Sized)) -> Result<(Key<'a>, BTreeMap<String, usize>)> {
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
        self.resolve(&names)
    }

    /// A sequential reader can validate and match in one pass. Keep
    /// the selected values until EOF so that a later error or duplicate
    /// cannot leave a partial answer.
    pub(in crate::table) fn scan<T: Decode>(
        &mut self,
        rows: &mut T,
        mut next: impl FnMut(&mut T, &mut Vec<u8>) -> Result<bool>,
    ) -> Result<()> {
        let (mut key, mut selected) = self.prepare(rows)?;
        let mut found = None;
        let mut row = Vec::new();
        let mut at = 0;
        while next(rows, &mut row)? {
            if key.matches(rows, at, &row)? {
                key.found(at)?;
                found = Some(observation(rows, at, &row, std::mem::take(&mut selected))?);
            }
            at += 1;
        }
        self.found = found;
        Ok(())
    }

    pub fn find(&mut self, rows: &mut dyn Rows) -> Result<()> {
        let (mut key, selected) = self.prepare(rows)?;
        if !self.columns.is_empty() {
            let mut needed: Vec<_> = key.fields.iter().map(|f| f.column).collect();
            needed.extend(selected.values().copied());
            rows.project(&needed);
        }
        rows.locate(&mut key, self.blocks)?;
        let mut found = None;
        if let Some(at) = key.row {
            let mut row = Vec::new();
            if !rows.read(at..at + 1, &mut row)? || row.len() != rows.width() {
                return Err(bad("a row cannot be read"));
            }
            found = Some(observation(rows, at, &row, selected)?);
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

fn observation(
    rows: &mut (impl Decode + ?Sized),
    at: u64,
    row: &[u8],
    selected: BTreeMap<String, usize>,
) -> Result<BTreeMap<String, Value>> {
    let mut values = BTreeMap::new();
    for (name, n) in selected {
        let cell = cell(rows, row, n)?;
        values.insert(name, value(rows, at, n, cell)?);
    }
    Ok(values)
}
