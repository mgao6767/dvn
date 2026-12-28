//! Where the rows and columns of a whole file are, from the start of the file.
use super::{
    Shape,
    diff::Value as Full,
    fixed::{Fixed, Run},
};
use crate::{Result, rows};
use std::{
    fmt::{Display, LowerExp},
    sync::Arc,
};

/// The most that is read of a file to learn its layout.
pub(crate) const HEADER: u64 = 8 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
#[derive(Clone, Debug, PartialEq, Eq)]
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
fn hex(cell: &[u8]) -> String {
    cell.iter().map(|b| format!("{b:02x}")).collect()
}

enum Value {
    /// With the letter of a special missing value.
    Missing(Option<char>),
    Real(f64),
    Single(f32),
}
/// Days from 14 October 1582 to the first day of 1960.
const SPSS_DAYS: f64 = 137_775.0;
/// SPSS keeps the lowest number there is for a missing value.
fn spss_value(big: bool, cell: &[u8]) -> Option<Value> {
    let v = f64::from_bits(uint(big, cell, 0, 8)?);
    Some(match v == -f64::MAX {
        true => Value::Missing(None),
        false => Value::Real(v),
    })
}
fn sas_value(big: bool, cell: &[u8]) -> Option<Value> {
    if !(2..=8).contains(&cell.len()) {
        return None;
    }
    // What SAS leaves out are the low bytes.
    let bits = uint(big, cell, 0, cell.len())? << (64 - 8 * cell.len());
    let v = f64::from_bits(bits);
    if v.is_nan() {
        // The letter is stored inverted, by some writers as a number and by others in ASCII.
        match !((bits >> 40) as u8) {
            1 | b'.' => return Some(Value::Missing(None)),
            0 | b'_' => return Some(Value::Missing(Some('_'))),
            n @ 2..28 => return Some(Value::Missing(Some((b'A' + n - 2).into()))),
            n @ b'A'..=b'Z' => return Some(Value::Missing(Some(n.into()))),
            _ => {}
        }
    }
    Some(Value::Real(v))
}
/// A number of a SAS transport file: a sign, a power of 16 and a fraction of up to 56 bits,
/// as IBM mainframes hold it. The low bytes may be left out. A missing value is its letter
/// and nothing but zeros.
fn xpt_value(cell: &[u8]) -> Option<Value> {
    if !(2..=8).contains(&cell.len()) {
        return None;
    }
    let (first, rest) = (cell[0], &cell[1..]);
    if rest.iter().all(|b| *b == 0) {
        match first {
            b'.' => return Some(Value::Missing(None)),
            b'_' | b'A'..=b'Z' => return Some(Value::Missing(Some(first.into()))),
            _ => {}
        }
    }
    let fraction = rest.iter().fold(0u64, |n, b| n << 8 | u64::from(*b)) << (8 * (7 - rest.len()));
    // A double holds 53 of the 56 bits. SAS writes no number that needs more.
    let v = fraction as f64 * 2f64.powi(4 * (i32::from(first & 0x7f) - 64) - 56);
    Some(Value::Real(if first & 0x80 == 0 { v } else { -v }))
}
/// Stata keeps the 27 largest numbers of every type for missing values.
/// `age` is 1 for the versions before 113, which have one missing value: the largest number
/// of an integer, and of the others the same as later. It is 2 for those up to 105, where
/// the missing value of a double is 2 to the power of 333, and no number is that large.
fn stata_value(big: bool, kind: &Kind, cell: &[u8], age: u8) -> Option<Value> {
    let old = age != 0;
    let bits = uint(big, cell, 0, cell.len())?;
    if age == 2 && cell.len() == 8 && bits == 0x54c0_0000_0000_0000 {
        return Some(Value::Missing(None));
    }
    let (past, value) = match cell.len() {
        1 => whole(bits as u8 as i8 as i32, if old { 127 } else { 101 }),
        2 => whole(bits as u16 as i16 as i32, if old { 32_767 } else { 32_741 }),
        // Only the type tells an integer from a float, and `Date` does not have it. As
        // integers, floats of 1 and more are over a billion: no day of any calendar.
        4 if *kind == Kind::Float || *kind == Kind::Date && far(bits as u32 as i32) => (
            step(bits, 0x7f00_0000, 11),
            Value::Single(f32::from_bits(bits as u32)),
        ),
        4 => whole(
            bits as u32 as i32,
            if old { i32::MAX } else { 2_147_483_621 },
        ),
        8 => (
            step(bits, 0x7fe0_0000_0000_0000, 40),
            Value::Real(f64::from_bits(bits)),
        ),
        _ => return None,
    };
    Some(match past {
        Some(0) => Value::Missing(None),
        Some(n @ 1..=26) if !old => Value::Missing(Some((b'a' + n as u8 - 1).into())),
        _ => value,
    })
}
/// How far an integer is into the missing values, and the integer.
fn whole(v: i32, missing: i32) -> (Option<u64>, Value) {
    let past = v.checked_sub(missing).and_then(|n| u64::try_from(n).ok());
    (past, Value::Real(v.into()))
}
/// How many steps of `1 << shift` lead from the first missing value to this one.
fn step(bits: u64, missing: u64, shift: u32) -> Option<u64> {
    let past = bits.checked_sub(missing)?;
    (past.trailing_zeros() >= shift).then_some(past >> shift)
}
/// Neither a day nor a missing value of an integer.
fn far(v: i32) -> bool {
    !(-100_000_000..100_000_000).contains(&v) && v < 2_147_483_621
}
/// The shortest text that gives the number back, without long rows of zeros.
pub(super) fn plain(v: impl Display + LowerExp, size: f64) -> String {
    let size = size.abs();
    if size == 0.0 || (1e-5..1e16).contains(&size) {
        format!("{v}")
    } else {
        format!("{v:e}")
    }
}
/// A day counted from 1960. None for what is not a whole day of the years 1 to 9999.
pub(super) fn date(v: f64) -> Option<String> {
    if v.fract() != 0.0 || v.abs() > 4e6 {
        return None;
    }
    // Count from the first of March of year 0, so that a leap day ends its year.
    let day = v as i64 + 715_815;
    let era = day.div_euclid(146_097);
    let day = day.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let (day, month) = (day - (153 * month + 2) / 5 + 1, (month + 2) % 12 + 1);
    let year = year + era * 400 + i64::from(month < 3);
    (1..=9999)
        .contains(&year)
        .then(|| format!("{year:04}-{month:02}-{day:02}"))
}
const DAY: i64 = 86_400_000;
/// Milliseconds counted from 1960.
fn moment(v: f64) -> Option<String> {
    // Beyond this no year has four digits, and all below it fits an integer.
    if v.is_nan() || v.abs() > 4e14 {
        return None;
    }
    let ms = v.round() as i64;
    let day = date(ms.div_euclid(DAY) as f64)?;
    Some(format!("{day} {}", clock(ms.rem_euclid(DAY))))
}
/// Milliseconds since midnight. A length of time may have more than 24 hours.
fn time(v: f64) -> Option<String> {
    (0.0..1e14).contains(&v).then(|| clock(v.round() as i64))
}
fn clock(ms: i64) -> String {
    let (s, ms) = (ms / 1000, ms % 1000);
    let text = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    if ms == 0 {
        text
    } else {
        format!("{text}.{ms:03}")
    }
}
/// The bytes before the first zero byte.
pub(super) fn until_zero(bytes: &[u8]) -> &[u8] {
    bytes.split(|b| *b == 0).next().unwrap_or(bytes)
}
/// Text without what fills it up at its end. Neither format says reliably how its text is
/// encoded: bytes that are not UTF-8 are written like `\xe9`, and so is all that could steer
/// a terminal.
fn text(bytes: &[u8]) -> String {
    rows::show(trimmed(bytes), usize::MAX)
}
/// The name of a column. Names of other bytes are always other names.
pub(super) fn named(bytes: &[u8]) -> String {
    rows::spelled(trimmed(bytes))
}
fn trimmed(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().rposition(|b| !matches!(b, b' ' | 0));
    &bytes[..end.map_or(0, |n| n + 1)]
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
pub(super) mod tests {
    use super::*;

    /// The layout of a file in memory. Checks what is read and that all rows are inside.
    pub fn open(file: &[u8]) -> Option<Layout> {
        let mut total = 0;
        let size = file.len() as u64;
        let layout = Layout::read(size, |out, at| {
            total += out.len() as u64;
            assert!(total <= HEADER, "reads too much");
            let end = at.checked_add(out.len() as u64).unwrap();
            assert!(end <= size, "reads outside the file");
            out.copy_from_slice(&file[at as usize..end as usize]);
            Ok(())
        })?;
        check(&layout);
        Some(layout)
    }
    pub fn check(l: &Layout) {
        let sum: u64 = l
            .runs
            .iter()
            .map(|r| u64::from(r.width) * u64::from(r.count))
            .sum();
        assert_eq!(sum, l.row.into());
        assert!(l.columns.iter().all(|c| c.start + c.width <= l.row));
        assert_eq!(l.early.iter().map(|b| b.rows).sum::<u64>(), l.start_row);
        assert!(l.start_row <= l.rows);
        let step = (l.rows / 50).max(1);
        let ends = [l.rows.saturating_sub(1), l.start_row, l.start_row + 1];
        for row in (0..l.rows).step_by(step as usize).chain(ends) {
            let Some(at) = l.offset_of(row) else {
                assert!(row >= l.rows);
                continue;
            };
            assert!(at + u64::from(l.row) <= l.size);
            assert_eq!(l.row_at(at), row);
            assert_eq!(l.row_at(at + u64::from(l.row) - 1), row);
            assert!(l.row_at(at + u64::from(l.row)) == row + 1);
        }
        assert_eq!(l.offset_of(l.rows), None);
        assert_eq!(l.row_at(u64::MAX), l.rows);
    }
    pub fn put(out: &mut [u8], big: bool, at: usize, value: u64, len: usize) {
        for i in 0..len {
            let shift = if big { len - 1 - i } else { i };
            out[at + i] = (value >> (8 * shift)) as u8;
        }
    }
    /// Damaged copies of a file, which may be refused but nothing worse.
    pub fn damage(file: &[u8], header: usize) {
        for len in (0..file.len()).step_by(13) {
            open(&file[..len]);
        }
        let mut file = file.to_vec();
        for at in 0..header {
            // Long stretches of zeros are padding.
            if at > 400 && file[at.saturating_sub(4)..file.len().min(at + 8)] == [0; 12] {
                continue;
            }
            let old = file[at];
            for new in [0, 0xff, old ^ 1, old ^ 0x80] {
                file[at] = new;
                open(&file);
            }
            file[at] = old;
        }
    }
    pub fn cell<'a>(l: &Layout, file: &'a [u8], row: u64, column: usize) -> &'a [u8] {
        let c = &l.columns[column];
        let at = l.offset_of(row).unwrap() as usize + c.start as usize;
        &file[at..at + c.width as usize]
    }
    fn column(start: u32, width: u32, kind: Kind) -> Column {
        Column {
            name: "x".into(),
            start,
            width,
            kind,
        }
    }
    fn table(format: Format, big_endian: bool) -> Layout {
        Layout {
            format,
            size: 10_000,
            big_endian,
            columns: vec![],
            row: 10,
            rows: 25,
            start: 1000,
            start_row: 3,
            page: 100,
            lead: 20,
            per_page: 7,
            early: vec![Block {
                first_row: 0,
                offset: 500,
                rows: 3,
            }],
            deleted: 0,
            gone: [].into(),
            runs: [Run {
                width: 10,
                count: 1,
            }]
            .into(),
        }
    }
    #[test]
    fn finds_rows_in_pages() {
        let mut l = table(Format::Sas, false);
        check(&l);
        for (offset, row) in [
            (0, 0),
            (509, 0),
            (529, 2),
            (530, 3),
            (999, 3),
            (1000, 3),
            (1029, 3),
            (1030, 4),
            (1089, 9),
            (1090, 10),
            (1110, 10),
            (5000, 25),
        ] {
            assert_eq!(l.row_at(offset), row, "{offset}");
        }
        let block = |first_row, offset, rows| {
            Some(Block {
                first_row,
                offset,
                rows,
            })
        };
        assert_eq!(l.block(1, 9), block(1, 510, 2));
        assert_eq!(l.block(4, 9), block(4, 1030, 6));
        assert_eq!(l.block(4, 2), block(4, 1030, 2));
        assert_eq!(l.block(24, 9), block(24, 1320, 1));
        assert_eq!(l.block(25, 9), None);
        assert_eq!(l.block(4, 0), None);
        // Rows that the file does not have.
        l.size = 1050;
        assert_eq!(l.block(4, 9), block(4, 1030, 2));
        assert_eq!(l.block(6, 9), None);
        // Nothing overflows.
        (l.rows, l.size, l.start) = (u64::MAX, u64::MAX, u64::MAX - 5);
        for row in [3, 4, u64::MAX / 2, u64::MAX - 1] {
            assert_eq!(l.block(row, u64::MAX), None);
        }
        l.page = 0;
        assert_eq!(l.offset_of(u64::MAX - 1), None);
        assert_eq!(l.row_at(u64::MAX), 3);
    }
    #[test]
    fn groups_columns_and_gaps() {
        let columns = [
            column(16, 8, Kind::Double),
            column(8, 8, Kind::Double),
            column(32, 3, Kind::Text),
        ];
        let widths = |columns: &[Column], row| -> Answer<Vec<(u32, u32)>> {
            Ok(runs(columns, row)?
                .iter()
                .map(|r| (r.width, r.count))
                .collect())
        };
        assert_eq!(
            widths(&columns, 40),
            Ok(vec![(8, 1), (8, 2), (8, 1), (3, 1), (5, 1)])
        );
        assert!(widths(&columns, 34).is_err());
        assert!(widths(&[column(0, 4, Kind::Text), column(3, 4, Kind::Text)], 8).is_err());
        assert!(widths(&[column(4, 0, Kind::Text)], 4).is_err());
        let many = |n: u32| -> Vec<Column> {
            (0..n)
                .map(|i| column(i * 3 + i % 2, 1 + i % 2, Kind::Text))
                .collect()
        };
        assert!(widths(&many(1000), 3000).is_ok());
        assert!(widths(&many(4000), 12_000).is_err());
    }
    #[test]
    fn shows_sas_values() {
        for big in [false, true] {
            let l = table(Format::Sas, big);
            let show = |kind: Kind, bits: u64, width: usize| {
                let mut all = [0; 8];
                put(&mut all, big, 0, bits, 8);
                let cell = if big {
                    &all[..width]
                } else {
                    &all[8 - width..]
                };
                l.show(&column(0, width as u32, kind), cell)
            };
            let number = |v: f64, width| show(Kind::Double, v.to_bits(), width);
            assert_eq!(number(12.0, 3), "12");
            assert_eq!(number(-8191.0, 3), "-8191");
            assert_eq!(number(0.1, 8), "0.1");
            assert_eq!(number(0.0, 4), "0");
            assert_eq!(number(1e300, 8), "1e300");
            assert_eq!(number(-2.5e-9, 8), "-2.5e-9");
            assert_eq!(number(123_456_789_012.0, 8), "123456789012");
            assert_eq!(show(Kind::Double, 0xffff_fe00 << 32, 3), ".");
            assert_eq!(show(Kind::Double, 0xffff_fd00 << 32, 8), ".A");
            assert_eq!(show(Kind::Date, 0xffff_e400 << 32, 4), ".Z");
            assert_eq!(show(Kind::Double, 0xffff_ff00 << 32, 8), "._");
            assert_eq!(show(Kind::Double, 0xffff_d100 << 32, 8), ".");
            assert_eq!(show(Kind::Double, 0xffff_be00 << 32, 8), ".A");
            let date = |v: f64| show(Kind::Date, v.to_bits(), 8);
            for (day, text) in [
                (0.0, "1960-01-01"),
                (-1.0, "1959-12-31"),
                (59.0, "1960-02-29"),
                (60.0, "1960-03-01"),
                (3653.0, "1970-01-01"),
                (14_669.0, "2000-02-29"),
                (-21_914.0, "1900-01-01"),
                (-715_509.0, "0001-01-01"),
                (2_936_549.0, "9999-12-31"),
                (2_936_550.0, "2936550"),
                (1.5, "1.5"),
                (1e200, "1e200"),
            ] {
                assert_eq!(date(day), text);
            }
            let at = |kind, v: f64| show(kind, v.to_bits(), 8);
            assert_eq!(at(Kind::DateTime, 86_399.0), "1960-01-01 23:59:59");
            assert_eq!(at(Kind::DateTime, -1.0), "1959-12-31 23:59:59");
            assert_eq!(at(Kind::DateTime, 1.25), "1960-01-01 00:00:01.250");
            assert_eq!(at(Kind::DateTime, 1e300), "1e300");
            assert_eq!(at(Kind::Time, 34_200.0), "09:30:00");
            assert_eq!(at(Kind::Time, 360_000.0), "100:00:00");
            assert_eq!(at(Kind::Time, -1.0), "-1");
        }
    }
    #[test]
    fn shows_stata_values() {
        for big in [false, true] {
            let l = table(Format::Stata, big);
            let show = |kind: Kind, bits: u64, width: usize| {
                let mut cell = vec![0; width];
                put(&mut cell, big, 0, bits, width);
                l.show(&column(0, width as u32, kind), &cell)
            };
            let float = |v: f32| u64::from(v.to_bits());
            assert_eq!(show(Kind::Int, 100, 1), "100");
            assert_eq!(show(Kind::Int, 101, 1), ".");
            assert_eq!(show(Kind::Int, 127, 1), ".z");
            assert_eq!(show(Kind::Int, 0x81, 1), "-127");
            assert_eq!(show(Kind::Int, 32_740, 2), "32740");
            assert_eq!(show(Kind::Int, 32_742, 2), ".a");
            assert_eq!(show(Kind::Int, 0x7fff_ffe4, 4), "2147483620");
            assert_eq!(show(Kind::Int, 0x7fff_ffe5, 4), ".");
            assert_eq!(show(Kind::Float, float(0.1), 4), "0.1");
            assert_eq!(show(Kind::Float, 0x7f00_0000, 4), ".");
            assert_eq!(show(Kind::Float, 0x7f00_0800, 4), ".a");
            assert_eq!(show(Kind::Float, 0x7f00_d000, 4), ".z");
            assert_eq!(show(Kind::Double, 0x7fe0 << 48, 8), ".");
            assert_eq!(show(Kind::Double, 0x7fe0_1a00 << 32, 8), ".z");
            assert_eq!(show(Kind::Double, 2.5f64.to_bits(), 8), "2.5");
            assert_eq!(
                show(Kind::Millis, 86_400_000f64.to_bits(), 8),
                "1960-01-02 00:00:00"
            );
            // Days may be stored in any type.
            assert_eq!(show(Kind::Date, 60, 1), "1960-03-01");
            assert_eq!(show(Kind::Date, 3653, 2), "1970-01-01");
            assert_eq!(show(Kind::Date, 14_669, 4), "2000-02-29");
            assert_eq!(show(Kind::Date, -1i32 as u32 as u64, 4), "1959-12-31");
            assert_eq!(show(Kind::Date, float(14_669.0), 4), "2000-02-29");
            assert_eq!(show(Kind::Date, float(-1.0), 4), "1959-12-31");
            assert_eq!(show(Kind::Date, 0x7fff_ffe5, 4), ".");
            assert_eq!(show(Kind::Date, 0x7f00_0000, 4), ".");
        }
    }
    #[test]
    fn deleted_rows_have_no_number() {
        let plain = table(Format::Sas, false);
        let mut l = plain.clone();
        let gone = [1, 3, 4, 9, 23, 24];
        (l.gone, l.rows) = (gone.into(), plain.rows - gone.len() as u64);
        let kept: Vec<u64> = (0..plain.rows).filter(|n| !gone.contains(n)).collect();
        for (row, &place) in kept.iter().enumerate() {
            let (found, there) = (
                l.block(row as u64, 1).unwrap(),
                plain.block(place, 1).unwrap(),
            );
            assert_eq!(
                (found.first_row, found.offset, found.rows),
                (row as u64, there.offset, 1)
            );
            // A stretch ends before the next deleted row, and where it ends without one.
            let free = gone
                .iter()
                .find(|n| **n > place)
                .map_or(u64::MAX, |n| n - place);
            let most = plain.block(place, 100).unwrap().rows.min(free);
            assert_eq!(l.block(row as u64, 100).unwrap().rows, most);
        }
        assert!(l.block(l.rows, 1).is_none());
        // A place in the file is the row there, or the next one that is not deleted.
        for place in 0..plain.rows {
            let at = plain.block(place, 1).unwrap().offset;
            let before = kept.iter().filter(|n| **n < place).count() as u64;
            assert_eq!(l.row_at(at), before, "{place}");
            assert_eq!(l.row_at(at + 5), before, "{place}");
        }
        assert_eq!(l.row_at(u64::MAX), l.rows);
    }
    #[test]
    fn shows_any_bytes() {
        let l = table(Format::Sas, false);
        let text = |cell: &[u8]| l.show(&column(0, 1, Kind::Text), cell);
        assert_eq!(text(b" ab  \0"), " ab");
        // A program gets the same text, and zeros fill it up like blanks.
        let whole = |l: &Layout, cell: &[u8]| match l.full(&column(0, 1, Kind::Text), cell) {
            Full::Text(text) => text,
            _ => panic!("no text"),
        };
        for format in [Format::Sas, Format::Spss] {
            let l = table(format, false);
            assert_eq!(whole(&l, b" ab \0 \0"), b" ab");
            assert_eq!(whole(&l, b"\0\0\0"), b"");
            assert_eq!(whole(&l, b"a\0b "), b"a\0b");
            let cell = |cell: &[u8]| l.value(&column(0, 1, Kind::Text), cell);
            assert_eq!(cell(b"ab\0\0"), cell(b"ab  "));
            assert_ne!(cell(b"ab\0c"), cell(b"ab c"));
        }
        assert_eq!(text(b"   "), "");
        assert_eq!(text("né ".as_bytes()), "né");
        assert_eq!(text(b"n\xe9e"), "n\\xe9e");
        assert_eq!(text(b"n\xc3\xa9\xc3"), "né\\xc3");
        assert_eq!(text(b"\x1b[2J"), "\\u{1b}[2J");
        assert_eq!(text("a\u{202e}b".as_bytes()), "a\\u{202e}b");
        let kinds = [
            Kind::Text,
            Kind::Double,
            Kind::Float,
            Kind::Int,
            Kind::Date,
            Kind::DateTime,
            Kind::Millis,
            Kind::Time,
            Kind::Other,
        ];
        for format in [Format::Sas, Format::Stata] {
            for big in [false, true] {
                let l = table(format, big);
                for kind in &kinds {
                    for width in 0..=10 {
                        for seed in 0..200u32 {
                            let hash = blake3::hash(&seed.to_le_bytes());
                            let mut cell = hash.as_bytes()[..width].to_vec();
                            if seed < 6 {
                                cell.fill([0, 0x7f, 0x80, 0xff, 0x20, 1][seed as usize]);
                            }
                            l.show(&column(0, width as u32, kind.clone()), &cell);
                        }
                    }
                }
            }
        }
        // Before version 113 the largest number of a type is its one missing value, and
        // what later versions take for `.a` to `.z` are numbers.
        let old = table(Format::StataOld, false);
        let l = table(Format::Stata, false);
        let int = |l: &Layout, v: i32, width: usize| {
            l.show(
                &column(0, width as u32, Kind::Int),
                &v.to_le_bytes()[..width],
            )
        };
        for (width, most, later) in [
            (1, 127, 101),
            (2, 32_767, 32_741),
            (4, i32::MAX, 2_147_483_621),
        ] {
            assert_eq!(
                (int(&old, most, width), int(&l, most, width)),
                (".".into(), ".z".into())
            );
            assert_eq!(int(&old, later, width), later.to_string());
            assert_eq!(int(&l, later, width), ".");
            assert_eq!(int(&old, most - 1, width), (most - 1).to_string());
        }
        let real = |l: &Layout, bits: u64| l.show(&column(0, 8, Kind::Double), &bits.to_le_bytes());
        let float = |l: &Layout, bits: u32| l.show(&column(0, 4, Kind::Float), &bits.to_le_bytes());
        assert_eq!(real(&old, 0x7fe0_0000_0000_0000), ".");
        assert_eq!(float(&old, 0x7f00_0000), ".");
        assert_eq!(real(&l, 0x7fe0_0100_0000_0000), ".a");
        assert_ne!(real(&old, 0x7fe0_0100_0000_0000), ".a");
        assert_ne!(float(&old, 0x7f00_0800), ".a");
        assert_eq!(real(&old, 1.5f64.to_bits()), "1.5");
        let early = table(Format::StataEarly, false);
        let missing = 2f64.powi(333).to_bits();
        assert_eq!(real(&early, missing), ".");
        assert_eq!(real(&early, 0x7fe0_0000_0000_0000), ".");
        assert_eq!(real(&early, missing - 1), "1.7498005798264093e100");
        assert_ne!(real(&old, missing), ".");
        assert_eq!(int(&early, 127, 1), ".");
        assert_eq!(l.show(&column(0, 2, Kind::Text), b"a\0b"), "a");
        assert_eq!(l.show(&column(0, 2, Kind::Other), &[1, 0xab]), "01ab");
    }
    #[test]
    fn values_are_compared_by_what_they_are() {
        let (sas, stata) = (table(Format::Sas, false), table(Format::Stata, false));
        let col = |width: usize, kind| column(0, width as u32, kind);
        let text = |l: &Layout, cell: &[u8]| l.value(&col(cell.len(), Kind::Text), cell);
        assert_eq!(text(&sas, b"n\xe9 "), text(&sas, b"n\xe9     "));
        assert_ne!(text(&sas, b"n\xe9 "), text(&sas, b"n\xe8 "));
        assert_eq!(text(&stata, b"n\xe9\0x"), text(&stata, b"n\xe9"));
        assert_ne!(text(&stata, b"n \0"), text(&stata, b"n\0\0"));
        // Numbers of another type and width, and a zero with a sign.
        let number = |l: &Layout, kind, cell: &[u8]| l.value(&col(cell.len(), kind), cell);
        let double = |v: f64| number(&stata, Kind::Double, &v.to_le_bytes());
        assert_eq!(double(5.0), number(&stata, Kind::Int, &[5]));
        assert_eq!(double(5.0), number(&stata, Kind::Date, &[5, 0]));
        assert_eq!(
            double(5.0),
            number(&sas, Kind::DateTime, &5f64.to_le_bytes())
        );
        assert_eq!(double(0.0), double(-0.0));
        assert_ne!(
            double(0.1),
            number(&stata, Kind::Float, &0.1f32.to_le_bytes())
        );
        assert_ne!(double(1.0), double(1.0 + f64::EPSILON));
        // Two times that read the same, and what is said instead.
        let (a, b) = (1000f64.to_le_bytes(), 1000.25f64.to_le_bytes());
        let time = col(8, Kind::Millis);
        assert_eq!(stata.show(&time, &a), stata.show(&time, &b));
        assert_ne!(stata.value(&time, &a), stata.value(&time, &b));
        assert_eq!(stata.exact(&time, &b), "1000.25");
        assert_eq!(stata.exact(&col(3, Kind::Text), b"n \0"), "\"n \"");
        assert_eq!(named(b"n\xe9 "), "n\\xe9");
        assert_ne!(named(b"n\xe9"), named(b"n\\xe9"));
        assert_ne!(named(b"n\xe9"), named(b"n\xe8"));
    }
    #[test]
    fn refuses_other_files() {
        for file in [
            &b""[..],
            b"<",
            b"<stata_dta>",
            &[0; 5000],
            &[114, 1, 1, 0, 0, 9],
        ] {
            assert!(open(file).is_none());
        }
        assert!(Layout::read(1 << 40, |_, _| Err(crate::bad("no"))).is_none());
    }
    /// Counts the tables below the directory in DVN_TABLES that are accepted, and looks at
    /// pages of a sample of them. Prints counts only.
    #[test]
    #[ignore = "needs a directory of tables"]
    fn survey() {
        use std::{
            collections::BTreeMap,
            fs::File,
            io::{Read, Seek, SeekFrom},
        };
        let root = std::env::var_os("DVN_TABLES").expect("DVN_TABLES names a directory");
        let (mut open, mut files) = (vec![std::path::PathBuf::from(root)], vec![]);
        while let Some(dir) = open.pop() {
            for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path();
                let end = path
                    .extension()
                    .map(|e| e.to_ascii_lowercase().to_string_lossy().into_owned());
                match end.as_deref() {
                    _ if entry.file_type().is_ok_and(|t| t.is_dir()) => open.push(path),
                    Some("sas7bdat" | "dta") => files.push(path),
                    _ => {}
                }
            }
        }
        // In an order that is the same every time and unlike that of the names.
        files.sort_by_key(|p| *blake3::hash(p.to_string_lossy().as_bytes()).as_bytes());
        let mut counts = BTreeMap::<String, u64>::new();
        let (mut sampled, mut good, mut most, mut bytes) = (0, 0, 0, 0);
        for path in files {
            let mut file = File::open(path).unwrap();
            let size = file.metadata().unwrap().len();
            let (mut reads, mut total) = (0, 0);
            let mut read = |out: &mut [u8], at: u64| {
                reads += 1;
                total += out.len() as u64;
                file.seek(SeekFrom::Start(at))?;
                Ok(file.read_exact(out)?)
            };
            let mut head = Head::new(size, &mut read);
            let answer = match crate::table::sas::layout(&mut head) {
                Err("not a SAS file") => crate::table::stata::layout(&mut head),
                answer => answer,
            };
            most = most.max(reads);
            bytes = bytes.max(total);
            let l = match answer {
                Err(why) => {
                    *counts.entry(format!("refused: {why}")).or_default() += 1;
                    continue;
                }
                Ok(l) => l,
            };
            check(&l);
            *counts
                .entry(format!("accepted {:?}", l.format))
                .or_default() += 1;
            let rest = l.rows - l.start_row;
            if l.format != Format::Sas || rest == 0 || sampled == 100 {
                continue;
            }
            sampled += 1;
            let per_page = u64::from(l.per_page);
            let last = (rest - 1) / per_page;
            good += u64::from([0, last / 2, last].into_iter().all(|page| {
                let mut d = vec![0; l.page as usize];
                file.seek(SeekFrom::Start(l.start + page * u64::from(l.page)))
                    .unwrap();
                file.read_exact(&mut d).unwrap();
                let short = |at| uint(l.big_endian, &d, l.lead as usize - at, 2).unwrap();
                let want = per_page.min(rest - page * per_page);
                short(8) & 0xf00 == 0x100 && short(6) == want && short(4) == 0
            }));
        }
        println!("{counts:#?}\npages as expected in {good} of {sampled}");
        println!("at most {most} reads and {bytes} bytes for a file");
    }
}
