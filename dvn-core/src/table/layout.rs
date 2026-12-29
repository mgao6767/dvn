//! Where the rows and columns of a whole file are, from the start of the file.

mod values;

use super::{
    Shape,
    diff::Value as Full,
    fixed::{Fixed, Run},
};
use crate::{Result, rows};
use std::sync::Arc;
use values::{
    SPSS_DAYS, Value, hex, moment, sas_value, spss_value, stata_value, text, time, trimmed,
    xpt_value,
};

pub(super) use values::{date, named, plain, until_zero};

/// The most that is read of a file to learn its layout.
pub(crate) const HEADER: u64 = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Format {
    Sas,
    /// A SAS transport file, with the numbers of IBM mainframes.
    Xpt,
    Stata,
    /// A Stata file of a version before 113, whose missing values are other ones.
    StataOld,
    /// The same of a version up to 105, with yet another missing value of a double.
    StataEarly,
    Parquet,
    /// What `saveRDS` of R writes.
    Rds,
    /// Lines of text, with tabs between the values or with something else.
    Tsv,
    Csv,
    Ipac,
    /// A sheet of an Excel workbook, which is read as lines of text.
    Excel,
    /// The same of a workbook as Excel wrote it before 2007.
    Xls,
    Xlsb,
    /// An SPSS system file, whose rows are given as its reader lays them out.
    Spss,
    /// A Feather file, whose reader shows its values.
    Feather,
    Npy,
    Npz,
    Fits,
    Nifti,
    Mrc,
    Hdf5,
    Netcdf,
    Mat,
}

impl Format {
    /// Whether rows go by the numbers of their lines.
    pub fn lines(self) -> bool {
        matches!(self, Self::Tsv | Self::Csv)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Sas => "sas",
            Self::Xpt => "xpt",
            Self::Stata | Self::StataOld | Self::StataEarly => "stata",
            Self::Parquet => "parquet",
            Self::Rds => "rds",
            Self::Tsv => "tsv",
            Self::Csv => "csv",
            Self::Ipac => "ipac",
            Self::Excel => "xlsx",
            Self::Xls => "xls",
            Self::Xlsb => "xlsb",
            Self::Spss => "spss",
            Self::Feather => "feather",
            Self::Npy => "npy",
            Self::Npz => "npz",
            Self::Fits => "fits",
            Self::Nifti => "nifti",
            Self::Mrc => "mrc",
            Self::Hdf5 => "hdf5",
            Self::Netcdf => "netcdf",
            Self::Mat => "mat",
        }
    }
}

/// How to show the value of a column.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    /// Text padded with blanks (SAS) or ended by a zero byte (Stata).
    Text,
    /// A double, of which SAS may leave out the lowest bytes.
    Double,
    Float,
    Int,
    /// Days or seconds since 1960, or milliseconds since 1960.
    Date,
    DateTime,
    Millis,
    /// Seconds since midnight.
    Time,
    /// A value that is not in the row itself. Who gives the rows also shows it.
    Decoded,
    /// Bytes to be shown as they are, such as a reference to a long string.
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Column {
    pub name: String,
    pub start: u32,
    pub width: u32,
    pub kind: Kind,
}

/// Rows of a file that lie one after another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    pub first_row: u64,
    pub offset: u64,
    pub rows: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub format: Format,
    /// Bytes of the file.
    pub size: u64,
    pub big_endian: bool,
    pub columns: Vec<Column>,
    /// Bytes of a row, and all rows of the table.
    pub row: u32,
    pub rows: u64,
    /// Where regular pages or rows start, and the number of the first row there.
    pub start: u64,
    pub start_row: u64,
    /// As in `Fixed`. All 0 without pages.
    pub page: u32,
    pub lead: u32,
    pub per_page: u32,
    /// Rows before `start`, as SAS has them on the page that ends its header.
    pub early: Vec<Block>,
    /// How many of `rows` the header of a SAS file counts as deleted. They keep their
    /// places, and a bit behind the rows of their page marks each.
    pub deleted: u64,
    /// The deleted rows once those bits are read, by their numbers among all rows that
    /// have a place, in ascending order. `rows` then counts the others alone, and so does
    /// every number of a row: `deleted` is 0.
    pub gone: Arc<[u64]>,
    /// The columns in the order of their bytes, with a run for every gap between them.
    pub runs: Arc<[Run]>,
}

impl Layout {
    /// Learn the layout of a file of `size` bytes. `read` fills a buffer from an offset
    /// and is asked for no more than `HEADER` bytes in all. None if this is no such file,
    /// or one whose rows are not where arithmetic finds them, as in compressed SAS files.
    pub fn read(size: u64, read: impl FnMut(&mut [u8], u64) -> Result<()>) -> Option<Self> {
        Self::open(size, read).ok()
    }
    /// The same, with the reason if there is none.
    pub fn open(
        size: u64,
        mut read: impl FnMut(&mut [u8], u64) -> Result<()>,
    ) -> std::result::Result<Self, &'static str> {
        let mut head = Head::new(size, &mut read);
        // The first bytes tell them apart, so at most one of them reads on.
        let found = match super::sas::layout(&mut head) {
            Err("not a SAS file") => match super::stata::layout(&mut head) {
                Err("not a Stata file") => super::xpt::layout(&mut head),
                found => found,
            },
            found => found,
        }?;
        match found.splits() {
            true => Ok(found),
            false => Err("columns of an unusual shape"),
        }
    }
    /// Whether its shapes follow the rules that a reader holds them to.
    fn splits(&self) -> bool {
        let mut shape = Vec::new();
        self.row > 0
            && self.shape(self.start, 0).is_some_and(|found| {
                found.write(&mut shape);
                Shape::read(&mut crate::format::Reader(&shape)).is_ok()
            })
    }
    /// The shape of a chunk of `len` bytes that starts at this offset. None if less than
    /// half of it are regular rows. What stands before them is split as if it were rows,
    /// which does no harm, and in a small file the first chunk holds much of the table.
    pub fn shape(&self, offset: u64, len: usize) -> Option<Shape> {
        let every = u64::from(if self.page == 0 { self.row } else { self.page });
        let past = match offset.checked_sub(self.start) {
            Some(past) => past,
            None => {
                let before = self.start - offset;
                if before > len as u64 / 2 {
                    return None;
                }
                before.next_multiple_of(every) - before
            }
        };
        Some(Shape::Fixed(Fixed {
            page: self.page,
            lead: self.lead,
            rows: self.per_page,
            row: self.row,
            at: (past % every) as u32,
            runs: self.runs.clone(),
        }))
    }
    /// A place where rows start in this file and in `old`, and how many old bytes hold as
    /// many rows as how many here.
    pub fn beside(&self, old: &Self) -> ((u64, u64), crate::map::Ratio) {
        // Bytes that hold this many rows, with what pages add to them.
        let per = |layout: &Self| match layout.page {
            0 => (u64::from(layout.row), 1),
            page => (u64::from(page), u64::from(layout.per_page)),
        };
        let ((old_bytes, old_rows), (bytes, rows)) = (per(old), per(self));
        // Both files start with regular rows that may have different numbers.
        let ratio = (old_bytes * rows, bytes * old_rows);
        let skipped = i128::from(self.start_row) - i128::from(old.start_row);
        let ahead = skipped * i128::from(old_bytes) / i128::from(old_rows.max(1));
        let at = u64::try_from(i128::from(old.start) + ahead);
        let ratio = match ratio {
            (0, _) | (_, 0) => (1, 1),
            ratio => ratio,
        };
        ((self.start, at.unwrap_or(old.start)), ratio)
    }
    /// The row that holds this offset or, between rows and in a deleted one, the next one.
    /// Not beyond `rows`.
    pub fn row_at(&self, offset: u64) -> u64 {
        let place = self.place_at(offset);
        place - self.gone.partition_point(|gone| *gone < place) as u64
    }
    /// The same among all rows that have a place, deleted or not.
    fn place_at(&self, offset: u64) -> u64 {
        let all = self.rows + self.gone.len() as u64;
        let row = u64::from(self.row.max(1));
        let Some(past) = offset.checked_sub(self.start) else {
            for b in &self.early {
                let past = offset.saturating_sub(b.offset) / row;
                if past < b.rows {
                    return (b.first_row + past).min(all);
                }
            }
            return self.start_row.min(all);
        };
        let past = if self.page == 0 {
            past / row
        } else {
            let (page, at) = (past / u64::from(self.page), past % u64::from(self.page));
            let before = at.saturating_sub(self.lead.into()) / row;
            let per_page = u64::from(self.per_page);
            page.saturating_mul(per_page)
                .saturating_add(before.min(per_page))
        };
        self.start_row.saturating_add(past).min(all)
    }
    /// Where a row starts. None if there is no such row.
    #[cfg(test)]
    pub fn offset_of(&self, row: u64) -> Option<u64> {
        self.block(row, 1).map(|b| b.offset)
    }
    /// The rows from this one on that lie one after another, at most `most` of them. None
    /// if there is no such row in the file.
    pub fn block(&self, row: u64, most: u64) -> Option<Block> {
        let left = self.rows.checked_sub(row)?;
        let width = u64::from(self.row);
        // Deleted rows before this one move its place, and the next one ends the stretch.
        // As many rows as its number stand before a deleted row that is not deleted.
        let before = |n: usize| self.gone[n] - n as u64 <= row;
        let (mut ahead, mut end) = (0, self.gone.len());
        while ahead < end {
            let middle = ahead + (end - ahead) / 2;
            match before(middle) {
                true => ahead = middle + 1,
                false => end = middle,
            }
        }
        let place = row.checked_add(ahead as u64)?;
        let free = self.gone.get(ahead).map_or(u64::MAX, |gone| gone - place);
        let (offset, together) = match place.checked_sub(self.start_row) {
            None => {
                let b = self
                    .early
                    .iter()
                    .find(|b| place >= b.first_row && place - b.first_row < b.rows)?;
                let past = place - b.first_row;
                (
                    b.offset.checked_add(past.checked_mul(width)?)?,
                    b.rows - past,
                )
            }
            Some(past) if self.page == 0 => {
                (self.start.checked_add(past.checked_mul(width)?)?, left)
            }
            Some(past) => {
                let per_page = u64::from(self.per_page);
                let page = past.checked_div(per_page)?;
                let at = past % per_page;
                let offset = page
                    .checked_mul(self.page.into())?
                    .checked_add(u64::from(self.lead) + at * width)?
                    .checked_add(self.start)?;
                (offset, per_page - at)
            }
        };
        let fit = self.size.checked_sub(offset)?.checked_div(width)?;
        let rows = most.min(left).min(together).min(fit).min(free);
        (rows > 0).then_some(Block {
            first_row: row,
            offset,
            rows,
        })
    }
    /// A value as text for a person. `cell` has the width of the column.
    pub fn show(&self, column: &Column, cell: &[u8]) -> String {
        if column.kind == Kind::Text {
            return text(self.unpadded(cell));
        }
        let v = match self.decoded(column, cell) {
            None => return hex(cell),
            Some(Value::Missing(None)) => return ".".into(),
            Some(Value::Missing(Some(c))) => return format!(".{c}"),
            Some(Value::Single(v)) if column.kind == Kind::Float => return plain(v, v.into()),
            Some(Value::Single(v)) => v.into(),
            Some(Value::Real(v)) => v,
        };
        // SPSS counts seconds from 14 October 1582, also for a day.
        let v = match (self.format, &column.kind) {
            (Format::Spss, Kind::Date) if v % 86_400.0 == 0.0 => v / 86_400.0 - SPSS_DAYS,
            (Format::Spss, Kind::Date) => return plain(v, v),
            (Format::Spss, Kind::DateTime) => v - SPSS_DAYS * 86_400.0,
            _ => v,
        };
        match column.kind {
            Kind::Date => date(v),
            Kind::DateTime => moment(v * 1000.0),
            Kind::Millis => moment(v),
            Kind::Time => time(v * 1000.0),
            _ => None,
        }
        .unwrap_or_else(|| plain(v, v))
    }
    /// The value for a program: all of it, exactly.
    pub fn full(&self, column: &Column, cell: &[u8]) -> Full {
        match column.kind {
            Kind::Text => return Full::Text(self.unpadded(cell).to_vec()),
            Kind::Other => return Full::NotRead("long string"),
            _ => {}
        }
        // A clock shows milliseconds. A time that has more to it is given as its number.
        let short = |v: f64| (v * 1000.0).round() / 1000.0 == v;
        let v = match self.decoded(column, cell) {
            Some(Value::Missing(None)) => return Full::Missing,
            Some(Value::Real(v)) => v,
            Some(Value::Single(v)) => v.into(),
            _ => return Full::Text(self.show(column, cell).into_bytes()),
        };
        let clear = match column.kind {
            Kind::DateTime | Kind::Time => short(v),
            Kind::Millis => v.fract() == 0.0,
            _ => !v.is_nan(),
        };
        let text = match clear {
            true => self.show(column, cell),
            false => self.exact(column, cell),
        };
        Full::Text(text.into_bytes())
    }
    /// The bytes of a text without what fills up its width.
    pub(super) fn unpadded<'a>(&self, cell: &'a [u8]) -> &'a [u8] {
        match self.format {
            Format::Parquet
            | Format::Rds
            | Format::Tsv
            | Format::Csv
            | Format::Ipac
            | Format::Excel
            | Format::Xls
            | Format::Xlsb
            | Format::Feather
            | Format::Npy
            | Format::Npz
            | Format::Fits
            | Format::Nifti
            | Format::Mrc
            | Format::Hdf5
            | Format::Netcdf
            | Format::Mat => cell,
            Format::Stata | Format::StataOld | Format::StataEarly => until_zero(cell),
            // Blanks fill up a text. Some programs write zeros instead, and SAS, SPSS and
            // the libraries that read their files take both for the same.
            Format::Sas | Format::Xpt | Format::Spss => trimmed(cell),
        }
    }
    /// A number. None for anything else.
    fn decoded(&self, column: &Column, cell: &[u8]) -> Option<Value> {
        match (&column.kind, self.format) {
            (Kind::Text | Kind::Other | Kind::Decoded, _) => None,
            (_, Format::Sas) => sas_value(self.big_endian, cell),
            (_, Format::Xpt) => xpt_value(cell),
            (kind, Format::Stata) => stata_value(self.big_endian, kind, cell, 0),
            (kind, Format::StataOld) => stata_value(self.big_endian, kind, cell, 1),
            (kind, Format::StataEarly) => stata_value(self.big_endian, kind, cell, 2),
            (_, Format::Spss) => spss_value(self.big_endian, cell),
            _ => None,
        }
    }
    /// A number to measure how far it is from another one.
    pub fn number(&self, column: &Column, cell: &[u8]) -> Option<f64> {
        match self.decoded(column, cell)? {
            Value::Missing(_) => None,
            Value::Single(v) => Some(v.into()),
            Value::Real(v) => Some(v),
        }
    }
    /// Bytes that are equal for equal values, whatever the width, the type or the order of
    /// bytes of their columns.
    pub fn value(&self, column: &Column, cell: &[u8]) -> Vec<u8> {
        let tagged = |tag: u8, bytes: &[u8]| [&[tag], bytes].concat();
        if column.kind == Kind::Text {
            return tagged(b't', self.unpadded(cell));
        }
        let v = match self.decoded(column, cell) {
            None => return tagged(b'?', cell),
            Some(Value::Missing(c)) => return tagged(b'.', &[c.map_or(0, |c| c as u8)]),
            Some(Value::Single(v)) => v.into(),
            Some(Value::Real(v)) => v,
        };
        // There are two zeros.
        tagged(
            b'n',
            &if v == 0.0 { 0.0 } else { v }.to_bits().to_le_bytes(),
        )
    }
    /// A value in full, for one that reads like another value: text with the blanks at its
    /// end, and a date or a short number as the number that it is.
    pub fn exact(&self, column: &Column, cell: &[u8]) -> String {
        if column.kind == Kind::Text {
            return format!("\"{}\"", rows::spelled(self.unpadded(cell)));
        }
        let v = match self.decoded(column, cell) {
            Some(Value::Single(v)) => v.into(),
            Some(Value::Real(v)) => v,
            _ => return self.show(column, cell),
        };
        match v.is_nan() {
            true => hex(cell),
            false => plain(v, v),
        }
    }
}

/// Why a file has no layout, as `diff` says it.
pub(super) type Answer<T> = std::result::Result<T, &'static str>;

/// This reason is no last word: `packed` reads such files.
pub(super) const COMPRESSED: &str = "compressed";
pub(super) const CUT: &str = "its header points outside the file or is too long";

/// The most columns of a table that is taken apart.
pub(super) const COLUMNS: usize = 65_536;

/// The most runs of a shape.
const RUNS: usize = 4096;

/// An unsigned number of `len` bytes, at most 8.
pub(super) fn uint(big: bool, bytes: &[u8], at: usize, len: usize) -> Option<u64> {
    let bytes = bytes.get(at..at.checked_add(len)?)?;
    let add = |n: u64, b: &u8| n << 8 | u64::from(*b);
    Some(if big {
        bytes.iter().fold(0, add)
    } else {
        bytes.iter().rev().fold(0, add)
    })
}

/// The runs of a row, with one for every gap between columns.
pub(super) fn runs(columns: &[Column], row: u32) -> Answer<Arc<[Run]>> {
    if columns.iter().any(|c| c.width == 0) {
        return Err("column without bytes");
    }
    let mut order: Vec<(u32, u32)> = columns.iter().map(|c| (c.start, c.width)).collect();
    order.sort_unstable();
    let mut runs: Vec<Run> = Vec::new();
    let mut end = 0u32;
    // Whether the last run is of columns, which a gap of the same width must not join.
    let mut open = false;
    for (start, width) in order.into_iter().chain([(row, 0)]) {
        let gap = start.checked_sub(end).ok_or("columns overlap")?;
        if gap != 0 {
            runs.push(Run {
                width: gap,
                count: 1,
            });
            open = false;
        }
        end = start.checked_add(width).ok_or(CUT)?;
        match runs.last_mut() {
            // The end of the row.
            _ if width == 0 => {}
            Some(run) if open && run.width == width => run.count += 1,
            _ => {
                runs.push(Run { width, count: 1 });
                open = true;
            }
        }
        if runs.len() > RUNS {
            return Err("too many runs of columns");
        }
    }
    Ok(runs.into())
}

/// The start of a file, read piece by piece as far as it is needed.
pub(super) struct Head<'a> {
    pub size: u64,
    read: &'a mut dyn FnMut(&mut [u8], u64) -> Result<()>,
    bytes: Vec<u8>,
    /// Bytes that may still be read.
    left: u64,
}

/// What the start of a file leaves of `HEADER` for looks at other places.
const PEEKS: u64 = 1024;

impl<'a> Head<'a> {
    pub fn new(size: u64, read: &'a mut dyn FnMut(&mut [u8], u64) -> Result<()>) -> Self {
        Self {
            size,
            read,
            bytes: Vec::new(),
            left: HEADER,
        }
    }
    /// The first `end` bytes of the file at least.
    pub fn upto(&mut self, end: u64) -> Answer<&[u8]> {
        let had = self.bytes.len();
        if end > had as u64 {
            let most = self.size.min(HEADER - PEEKS);
            if end > most {
                return Err(CUT);
            }
            // Few reads for a long header, and a small one for a file of another format.
            let step = [4 << 10, 256 << 10, 1 << 20, 4 << 20, HEADER]
                .into_iter()
                .find(|n| *n >= end)
                .unwrap_or(HEADER);
            self.bytes.resize(step.min(most) as usize, 0);
            if (self.read)(&mut self.bytes[had..], had as u64).is_err() {
                self.bytes.truncate(had);
                return Err("file cannot be read");
            }
            self.left -= (self.bytes.len() - had) as u64;
        }
        Ok(&self.bytes)
    }
    /// A piece from behind the start.
    pub fn piece(&mut self, at: u64, len: usize) -> Answer<Vec<u8>> {
        let end = at.checked_add(len as u64).ok_or(CUT)?;
        if end > self.size {
            return Err(CUT);
        }
        self.left = self.left.checked_sub(len as u64).ok_or(CUT)?;
        let mut out = vec![0; len];
        (self.read)(&mut out, at).map_err(|_| "file cannot be read")?;
        Ok(out)
    }
    /// A few bytes from anywhere.
    pub fn peek<const N: usize>(&mut self, at: u64) -> Answer<[u8; N]> {
        let end = at.checked_add(N as u64).ok_or(CUT)?;
        let mut out = [0; N];
        if end <= self.bytes.len() as u64 {
            out.copy_from_slice(&self.bytes[at as usize..end as usize]);
            return Ok(out);
        }
        if end > self.size {
            return Err(CUT);
        }
        self.left = self.left.checked_sub(N as u64).ok_or(CUT)?;
        (self.read)(&mut out, at).map_err(|_| "file cannot be read")?;
        Ok(out)
    }
}

#[cfg(test)]
pub(super) mod tests;
