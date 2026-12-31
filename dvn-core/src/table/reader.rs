//! Shared contracts for reading tables. Schema inspection and cell decoding
//! can be used without reading another row or choosing a comparison.
use super::layout::{Column, Format, Kind};
use crate::{Error, Result, Value, report};
use std::{borrow::Cow, ops::Range};

/// Open an independent view of the old version, or the new one if true.
pub(crate) type Opens<'a, T> = dyn Fn(bool) -> Result<T> + Sync + 'a;

/// What was asked for, or the reason why there is none.
pub(crate) type Answer<T> = std::result::Result<T, &'static str>;

/// Why reading ends: a reason to tell about this file, or an error of the disk.
pub(super) enum Stop {
    Why(&'static str),
    Fail(Error),
}
impl Stop {
    /// A reader that already accepted the layout must deliver the values.
    pub(super) fn damaged(self) -> Error {
        match self {
            Self::Why(why) => crate::bad(why),
            Self::Fail(error) => error,
        }
    }
}
impl From<Error> for Stop {
    fn from(e: Error) -> Self {
        Self::Fail(e)
    }
}
pub(super) type Step<T> = std::result::Result<T, Stop>;
/// Tell the reasons from the errors.
pub(super) fn answer<T>(step: Step<T>) -> Result<Answer<T>> {
    match step {
        Ok(found) => Ok(Ok(found)),
        Err(Stop::Why(why)) => Ok(Err(why)),
        Err(Stop::Fail(e)) => Err(e),
    }
}

/// Keep the literal text "null" distinct from a missing cell.
pub(super) const NULL: &str = "null";

pub(super) fn nullable_text(bytes: &[u8], exact: bool) -> String {
    if exact {
        return format!("\"{}\"", crate::rows::spelled(bytes));
    }
    match crate::rows::show(bytes, usize::MAX) {
        text if text == NULL => format!("\"{text}\""),
        text => text,
    }
}

/// A number that is compared with a tolerance.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Number {
    Whole(i128),
    Real(f64),
}

/// The column layout and meaning of the bytes in a row.
pub(crate) trait Schema {
    fn columns(&self) -> &[Column];
    /// Bytes of a row. Every column is within them.
    fn width(&self) -> usize;
    /// Rows of the whole table.
    fn count(&self) -> u64;
    /// The format and whether numbers are big-endian. Where this, the kind and the width of
    /// a column agree in two versions, equal bytes are equal values unless they are references.
    fn coding(&self) -> (Format, bool);
    /// Whether the cell refers to a value elsewhere in this version alone.
    fn indirect(&self, _column: usize) -> bool {
        false
    }
    /// Whether different codes in the same layout can mean the same value.
    fn aliases(&self, _column: usize) -> bool {
        false
    }
    /// What kind of values a column holds, for a program. Empty if nobody knows.
    fn holds(&self, column: usize) -> &'static str {
        match self.columns()[column].kind {
            Kind::Text => "text",
            Kind::Double | Kind::Float | Kind::Int => "number",
            Kind::Date => "date",
            Kind::DateTime | Kind::Millis => "datetime",
            Kind::Time => "time",
            Kind::Decoded | Kind::Other => "other",
        }
    }
    /// Whether to compare the line break after the cells of a text record.
    fn line_breaks(&self) -> bool {
        false
    }
    /// Whether a column holds numbers of 32 bits, which are written with fewer digits than
    /// the same numbers have in 64 bits.
    fn narrow(&self, column: usize) -> bool {
        self.columns()[column].kind == Kind::Float
    }
    /// Whether the columns have names of their own. A sheet or a text without a row of
    /// names has only their numbers.
    fn named(&self) -> bool {
        true
    }
}

/// Compare or display a cell. Borrow the encoded bytes when they already
/// represent the comparable value. A reader can decode a value on demand.
pub(crate) trait Decode: Schema {
    /// Bytes that are equal for equal values, whatever the coding, kind and width.
    fn value<'a>(&self, column: usize, cell: &'a [u8]) -> Cow<'a, [u8]>;
    /// The number in a cell of a column that holds numbers. None if it is missing.
    fn amount(&self, _column: usize, _cell: &[u8]) -> Option<Number> {
        None
    }
    /// A decimal as written, for which conversion to a double can lose digits.
    fn decimal<'a>(&self, _cell: &'a [u8]) -> Option<&'a [u8]> {
        None
    }
    /// A cell of this row as text for a person.
    fn show(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String>;
    /// The same in full, for a value that reads like another one.
    fn exact(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String>;
    /// The value for a program: all of it, exactly.
    fn full(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Value>;
    /// An exact comparison without formatting. None uses the full value.
    fn matches(&self, _field: &super::lookup::Field<'_>, _cell: &[u8]) -> Option<bool> {
        None
    }
    /// The value as it is written out, without what only the format puts around it, for a
    /// key that is read as a number. Nothing if it is missing or was not read.
    fn written(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Option<Vec<u8>>> {
        Ok(match self.full(row, column, cell)? {
            Value::Text(text) => Some(text),
            _ => None,
        })
    }
}

/// What the reader could account for, including data it could not decode.
pub(crate) trait Coverage {
    /// Whether a page that was compared marks rows as deleted.
    fn marked(&self) -> bool {
        false
    }
    /// Whether all parts of the file that hold data are represented.
    fn complete(&self) -> bool {
        true
    }
    /// What to say below the table about all that is not in it, given how many rows differ.
    /// None if it is what a table of fixed rows needs.
    fn notes(&self, _rows: u64) -> Option<Vec<String>> {
        None
    }
    /// Columns that could not be read where they were shown, and why.
    fn unread(&self) -> Vec<(String, &'static str)> {
        Vec::new()
    }
}

/// One version of a table, as rows that take equally many bytes each. The walker compares
/// those bytes and never asks where they come from.
///
/// A source may count only the rows that can differ: the walker sees row numbers from 0 on
/// that have no gaps, reads only the rows of `Plan::parts`, and gets the numbers for a
/// person from the plan. What a cell shows need not be in its bytes: a source may put a hash
/// there and look up the text by the row.
pub(crate) trait Rows: Decode + Coverage {
    /// The full count may be unknown when a preview stops at its last requested row.
    fn total(&self) -> Option<u64> {
        Some(self.count())
    }
    /// Only these columns will be asked for. Their numbers stay the same.
    fn project(&mut self, _columns: &[usize]) {}
    /// Find the unique row. A source can scan its own representation
    /// instead of making a cell for every field of every row.
    fn locate(
        &mut self,
        key: &mut super::lookup::Key<'_>,
        _: &mut super::lookup::Blocks,
    ) -> Result<()> {
        key.scan(self)
    }
    /// In a sparse grid, the implicit value and how many consecutive
    /// positions have no stored entry, from this row on.
    fn sparse(&self, _row: u64) -> Option<(&'static str, u64)> {
        None
    }
    /// If a column holds the names of groups, visit each distinct name
    /// and its rows in order, without expanding the groups.
    fn groups(&self, _column: usize, _visit: &mut dyn FnMut(&str, Range<u64>)) {}
    /// Replace what is in `into` by whole rows, one after another. False if they are not
    /// where they should be or their bytes make no sense.
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool>;
    /// A more specific explanation when `read` returned false.
    fn read_error(&self) -> Option<&'static str> {
        None
    }
    /// Where a row starts in the file. Only asked if the plan has no numbers.
    fn offset(&mut self, row: u64) -> Result<Option<u64>>;
    /// The number of the line on which a row starts, if the format has lines.
    fn line(&mut self, _row: u64) -> Result<Option<u64>> {
        Ok(None)
    }
    /// How many rows are listed at a time.
    fn batch(&self) -> usize {
        report::BATCH
    }
    /// Get ready to show these rows, which ascend, in these columns, in full or for a
    /// person. False if they cannot be read.
    fn ahead(&mut self, _rows: &[u64], _columns: &[usize], _full: bool) -> Result<bool> {
        Ok(true)
    }
}
