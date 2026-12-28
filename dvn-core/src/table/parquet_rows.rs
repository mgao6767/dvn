//! The rows of a Parquet file, decoded where they are asked for.
//!
//! The `parquet` crate decodes the values. This module finds the pages and unpacks them
//! itself, for two reasons. The bytes come from the store a piece at a time, and a page
//! states how much memory it wants: what it says is checked against `LIMIT`, and against
//! the bytes that are there, before anything is allocated or given to the crate.
//!
//! A nested column has a value for each member or list element. Its levels put those
//! values back into rows.
mod nested;
use super::{
    diff::{Answer, Number},
    layout::{date, plain},
    parquet::{Fields, Footer, Node, STRUCT, read},
};
use crate::{
    Result,
    rows::{Text, show, spelled},
};
use bytes::Bytes;
use nested::{Batch, Shape};
use num_bigint::BigInt;
use parquet::{
    basic::{Encoding, Repetition, Type as Physical},
    column::{
        page::{Page, PageMetadata, PageReader},
        reader::{ColumnReader, ColumnReaderImpl, get_column_reader},
    },
    data_type::{ByteArray, DataType, FixedLenByteArray, Int96},
    errors::Result as Decoded,
    schema::types::{ColumnDescPtr, ColumnDescriptor, ColumnPath, Type},
};
use std::{
    collections::VecDeque,
    io::Read,
    ops::Range,
    sync::{Arc, Mutex, PoisonError},
};
use zstd_safe::DCtx;

/// Largest page that is read, stored and unpacked. A dictionary counts with what its values
/// take in memory. Most writers aim at 1 MiB.
pub(super) const LIMIT: u64 = 16 << 20;
/// The same where several threads read. What is larger is left to one reader.
pub(super) const SMALL: u64 = 4 << 20;
/// Most that a reader of one column takes in memory under `SMALL`: a dictionary with what
/// is noted about it, a page as it is stored and unpacked, its lengths, and some values.
pub(super) const READER: usize = 24 << 20;
/// Longest header of a page. It may hold the smallest and the largest value.
const HEAD: u64 = 1 << 20;
/// Most rows of one row group for each byte that a column takes there.
const DENSE: u64 = 1 << 20;
/// Most values decoded at a time, and the bytes they may take.
const STEP: usize = 4096;
const SPARE: usize = 4 << 20;
/// Most text that a page may unpack to where values repeat the start of others.
const REPEATED: usize = 1 << 30;
/// Rows of one window when a column is compared.
pub(super) const WINDOW: u64 = 1 << 14;
/// Most stretches of rows that are told apart.
const STRETCHES: usize = 1 << 16;

pub(super) const NESTED: &str = "lists and structures are not compared";
pub(super) const DAMAGED: &str = "a page is damaged, or stored in a way that dvn does not know";
pub(super) const LARGE: &str = "a page is larger than 16 MiB";
const PACKED: &str = "it is compressed in a way that dvn does not know";

/// What the values of a column are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Bool,
    Int,
    Unsigned,
    Half,
    Single,
    Double,
    /// A whole number and how many of its digits are decimals. A long one is stored as bytes.
    Decimal {
        scale: usize,
        long: bool,
    },
    /// Days since 1970.
    Date,
    /// Time since midnight, in units of so many nanoseconds.
    Time(i64),
    /// Time since 1970, and whether it is in UTC rather than local.
    Stamp(i64, bool),
    /// The same as a day and nanoseconds.
    OldStamp,
    Interval,
    Uuid,
    Text,
    Bytes,
}
impl Kind {
    /// What the leaf holds. An annotation that does not fit the
    /// stored type is ignored.
    fn of(node: &Node<'_>) -> Option<Self> {
        let [stored, length, repetition, converted, scale, _] = node.says;
        if !matches!(repetition, None | Some(0..=2)) {
            return None;
        }
        let long = matches!(stored?, 6 | 7);
        let decimal = |scale: Option<i64>| {
            let scale = usize::try_from(scale.unwrap_or(0)).ok()?;
            (scale <= 1000).then_some(Self::Decimal { scale, long })
        };
        const UNITS: [i64; 3] = [1_000_000, 1000, 1];
        let logical = logical(node.logical).and_then(|(id, says)| match (id, stored?) {
            (1 | 4 | 12, 6) => Some(Self::Text),
            (5, 1 | 2 | 6 | 7) => decimal(says[0]),
            (6, 1) => Some(Self::Date),
            (7, 1 | 2) => Some(Self::Time(*UNITS.get(says[1]? as usize)?)),
            (8, 2) => Some(Self::Stamp(*UNITS.get(says[1]? as usize)?, says[0]? != 0)),
            (10, 1 | 2) if says[1] == Some(0) => Some(Self::Unsigned),
            (14, 7) if length == Some(16) => Some(Self::Uuid),
            (15, 7) if length == Some(2) => Some(Self::Half),
            _ => None,
        });
        let converted = || match (converted?, stored?) {
            (0 | 4 | 19, 6) => Some(Self::Text),
            (5, 1 | 2 | 6 | 7) => decimal(scale),
            (6, 1) => Some(Self::Date),
            (7, 1) => Some(Self::Time(UNITS[0])),
            (8, 2) => Some(Self::Time(UNITS[1])),
            (9, 2) => Some(Self::Stamp(UNITS[0], true)),
            (10, 2) => Some(Self::Stamp(UNITS[1], true)),
            (11..=14, 1 | 2) => Some(Self::Unsigned),
            (21, 7) if length == Some(12) => Some(Self::Interval),
            _ => None,
        };
        logical.or_else(converted).or(match stored? {
            0 => Some(Self::Bool),
            1 | 2 => Some(Self::Int),
            3 => Some(Self::OldStamp),
            4 => Some(Self::Single),
            5 => Some(Self::Double),
            6 | 7 => Some(Self::Bytes),
            _ => None,
        })
    }
    /// Whether a value takes more than eight bytes, so that its hash stands for it.
    fn wide(self) -> bool {
        match self {
            Self::Decimal { long, .. } => long,
            Self::OldStamp | Self::Interval | Self::Uuid | Self::Text | Self::Bytes => true,
            _ => false,
        }
    }
    /// Whether equal values of both kinds give the same cell without being converted.
    fn alike(self, other: Self) -> bool {
        let raw = |k| matches!(k, Self::Uuid | Self::Text | Self::Bytes);
        let real = |k| matches!(k, Self::Half | Self::Single | Self::Double);
        match (self, other) {
            // The type tells whether the zone changed. The time that is noted did not.
            (Self::Stamp(a, _), Self::Stamp(b, _)) => a == b,
            _ => self == other || raw(self) && raw(other) || real(self) && real(other),
        }
    }
}
/// The numbers and truth values in a structure of the footer or of a page, by the number of
/// their field less one.
fn numbers(r: &mut Fields<'_>, kind: u8) -> Option<[Option<i64>; 8]> {
    let mut found = [None; 8];
    if kind != STRUCT {
        return None;
    }
    let mut last = 0;
    while let Some((id, kind)) = r.field(&mut last)? {
        let value = match kind {
            1 | 2 => Some(i64::from(kind == 1)),
            3 => Some(i64::from(r.take(1)?[0] as i8)),
            4..=6 => Some(r.int(kind)?),
            _ => {
                r.skip(kind)?;
                None
            }
        };
        if let Some(slot) = usize::try_from(id - 1).ok().and_then(|n| found.get_mut(n)) {
            *slot = value
        }
    }
    Some(found)
}
/// The number of a logical type and what it says. For times the second number is the unit:
/// 0 for milliseconds, then micro- and nanoseconds.
fn logical(bytes: &[u8]) -> Option<(i64, [Option<i64>; 8])> {
    let mut r = Fields { bytes, at: 0 };
    let (id, kind) = r.field(&mut 0)??;
    if !matches!(id, 7 | 8) {
        return Some((id, numbers(&mut r, kind)?));
    }
    let mut says = [None; 8];
    let mut last = 0;
    while let Some((field, kind)) = r.field(&mut last)? {
        match (field, kind) {
            (1, 1 | 2) => says[0] = Some(i64::from(kind == 1)),
            (2, STRUCT) => {
                let mut last = 0;
                let (unit, kind) = r.field(&mut last)??;
                says[1] = Some(unit - 1);
                r.skip(kind)?;
                if r.field(&mut last)?.is_some() {
                    return None;
                }
            }
            _ => {
                r.skip(kind)?;
            }
        }
    }
    Some((id, says))
}

/// A value as it was stored.
#[derive(Clone, Copy)]
enum Raw<'a> {
    Bool(bool),
    Short(i32),
    Long(i64),
    Old(&'a Int96),
    Single(f32),
    Double(f64),
    Bytes(&'a [u8]),
}
impl Raw<'_> {
    fn bytes(&self) -> &[u8] {
        match self {
            Self::Bytes(bytes) => bytes,
            _ => &[],
        }
    }
    fn whole(&self, kind: Kind) -> i128 {
        match (*self, kind) {
            (Self::Short(v), Kind::Unsigned) => (v as u32).into(),
            (Self::Long(v), Kind::Unsigned) => (v as u64).into(),
            (Self::Short(v), _) => v.into(),
            (Self::Long(v), _) => v.into(),
            (Self::Bool(v), _) => v.into(),
            _ => 0,
        }
    }
    fn real(&self) -> f64 {
        match *self {
            Self::Single(v) => v.into(),
            Self::Double(v) => v,
            Self::Bytes(&[low, high]) => half(u16::from_le_bytes([low, high])),
            _ => 0.0,
        }
    }
    /// Nanoseconds.
    fn time(&self, kind: Kind) -> i128 {
        match (*self, kind) {
            (Self::Old(v), _) => {
                let [low, high, day] = [v.data()[0], v.data()[1], v.data()[2]];
                // The day is that of the Julian calendar.
                let time = i64::from(high) << 32 | i64::from(low);
                (i128::from(day as i32) - 2_440_588) * i128::from(DAY) + i128::from(time)
            }
            (_, Kind::Time(unit) | Kind::Stamp(unit, _)) => self.whole(kind) * i128::from(unit),
            _ => 0,
        }
    }
    /// Eight bytes that are equal for equal values of a kind that is not wide. There are two
    /// zeros and many ways to store what is no number.
    fn short(&self, kind: Kind) -> [u8; 8] {
        match kind {
            Kind::Half | Kind::Single | Kind::Double => match self.real() {
                v if v.is_nan() => f64::NAN,
                0.0 => 0.0,
                v => v,
            }
            .to_le_bytes(),
            _ => (self.whole(kind) as u64).to_le_bytes(),
        }
    }
    /// The same for any other value.
    fn hash(&self, kind: Kind, loose: bool) -> [u8; 32] {
        let bytes = self.bytes();
        *match kind {
            _ if loose => blake3::hash(&self.loose(kind)),
            Kind::OldStamp => blake3::hash(&self.loose(kind)),
            Kind::Decimal { .. } => blake3::hash(minimal(bytes)),
            _ => blake3::hash(bytes),
        }
        .as_bytes()
    }
    /// Bytes that are equal for equal values, whatever the type of their column. A number
    /// is written out in full. It never equals a text or a date.
    fn loose(&self, kind: Kind) -> Vec<u8> {
        let tagged = |tag: u8, bytes: &[u8]| [&[tag], bytes].concat();
        match kind {
            Kind::Bool => tagged(b'b', &[u8::from(self.whole(kind) != 0)]),
            Kind::Date => tagged(b'd', &self.whole(kind).to_le_bytes()),
            Kind::Time(_) => tagged(b'c', &self.time(kind).to_le_bytes()),
            Kind::Stamp(..) | Kind::OldStamp => tagged(b's', &self.time(kind).to_le_bytes()),
            Kind::Interval => tagged(b'i', self.bytes()),
            Kind::Uuid | Kind::Text | Kind::Bytes => tagged(b't', self.bytes()),
            _ => tagged(b'n', self.number(kind).as_bytes()),
        }
    }
    /// About how large a number is. Equal ones give the same bits.
    fn size(&self, kind: Kind) -> f64 {
        let size = match kind {
            Kind::Int | Kind::Unsigned => self.whole(kind) as f64,
            Kind::Half | Kind::Single | Kind::Double => self.real(),
            _ => self.number(kind).parse().unwrap_or(f64::NAN),
        };
        match size {
            v if v.is_nan() => f64::NAN,
            0.0 => 0.0,
            v => v,
        }
    }
    /// A number with all its decimals and no zeros after them.
    fn number(&self, kind: Kind) -> String {
        let text = match kind {
            Kind::Half | Kind::Single | Kind::Double => {
                let v = self.real();
                if v == 0.0 || !v.is_finite() {
                    return if v == 0.0 { "0".into() } else { v.to_string() };
                }
                let exponent = (v.to_bits() >> 52 & 0x7ff).max(1) as usize;
                format!("{v:.*}", 1075usize.saturating_sub(exponent).min(1074))
            }
            Kind::Decimal { scale, .. } => self.decimal(kind, scale),
            _ => return self.whole(kind).to_string(),
        };
        match text.contains('.') {
            true => text.trim_end_matches('0').trim_end_matches('.').into(),
            false => text,
        }
    }
    fn decimal(&self, kind: Kind, scale: usize) -> String {
        let digits = match self {
            Self::Bytes(bytes) => match minimal(bytes) {
                // No type has so many digits, and writing them out would take long.
                bytes if bytes.len() > 1024 => return hex(bytes),
                bytes => BigInt::from_signed_bytes_be(bytes).to_string(),
            },
            _ => self.whole(kind).to_string(),
        };
        if scale == 0 {
            return digits;
        }
        let (sign, digits) = match digits.strip_prefix('-') {
            Some(digits) => ("-", digits),
            None => ("", &digits[..]),
        };
        let digits = format!("{digits:0>0$}", scale + 1);
        let (whole, part) = digits.split_at(digits.len() - scale);
        format!("{sign}{whole}.{part}")
    }
    /// The value for a person. `exact` is for one that reads like another value.
    fn show(&self, kind: Kind, exact: bool) -> String {
        let real = matches!(kind, Kind::Half | Kind::Single | Kind::Double);
        match kind {
            _ if real && exact => self.number(kind),
            Kind::Bool => (self.whole(kind) != 0).to_string(),
            Kind::Single => match *self {
                Self::Single(v) => plain(v, v.into()),
                _ => plain(self.real(), self.real()),
            },
            Kind::Half | Kind::Double => plain(self.real(), self.real()),
            Kind::Decimal { scale, .. } => self.decimal(kind, scale),
            Kind::Date => {
                let day = self.whole(kind);
                day_of(day).unwrap_or_else(|| format!("{day} days"))
            }
            Kind::Time(_) => clock(self.time(kind)),
            Kind::Stamp(..) | Kind::OldStamp => {
                let time = self.time(kind);
                let zone = if matches!(kind, Kind::Stamp(_, true)) {
                    "Z"
                } else {
                    ""
                };
                match day_of(time.div_euclid(DAY.into())) {
                    Some(day) => {
                        format!("{day} {}{zone}", clock(time.rem_euclid(DAY.into())))
                    }
                    None => format!("{time} ns"),
                }
            }
            Kind::Interval => {
                let (parts, _) = self.bytes().as_chunks::<4>();
                let part = |n: usize| parts.get(n).map_or(0, |p| u32::from_le_bytes(*p));
                format!("{} months {} days {} ms", part(0), part(1), part(2))
            }
            Kind::Uuid => {
                let hex = hex(self.bytes());
                match hex.len() {
                    32 => [
                        &hex[..8],
                        &hex[8..12],
                        &hex[12..16],
                        &hex[16..20],
                        &hex[20..],
                    ]
                    .join("-"),
                    _ => hex,
                }
            }
            Kind::Text | Kind::Bytes if exact => format!("\"{}\"", spelled(self.bytes())),
            Kind::Text | Kind::Bytes => match show(self.bytes(), usize::MAX) {
                // A null reads like this.
                text if text == NULL => format!("\"{text}\""),
                text => text,
            },
            Kind::Int | Kind::Unsigned => self.whole(kind).to_string(),
        }
    }
}
/// What stands for a null.
pub(super) const NULL: &str = "null";
/// Nanoseconds.
const DAY: i64 = 86_400_000_000_000;
pub(super) fn day_of(day: i128) -> Option<String> {
    // The other formats count from 1960.
    let day = i32::try_from(day).ok()?;
    date(f64::from(day) + 3653.0)
}
pub(super) fn clock(time: i128) -> String {
    const SECOND: i128 = 1_000_000_000;
    if time < 0 {
        return format!("{time} ns");
    }
    let (s, part) = (time / SECOND, time % SECOND);
    let text = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    match part {
        0 => text,
        _ => format!("{text}.{part:09}").trim_end_matches('0').into(),
    }
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn half(bits: u16) -> f64 {
    let (exponent, part) = (i32::from(bits >> 10 & 31), f64::from(bits & 1023));
    let size = match exponent {
        0 => part * 2f64.powi(-24),
        31 if part == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (part + 1024.0) * 2f64.powi(exponent - 25),
    };
    if bits >> 15 == 0 { size } else { -size }
}
/// A number of several bytes without those that only repeat its sign.
fn minimal(mut bytes: &[u8]) -> &[u8] {
    while let [first, next, ..] = bytes
        && *first == if next >> 7 == 0 { 0 } else { 0xff }
    {
        bytes = &bytes[1..]
    }
    if bytes.is_empty() { &[0] } else { bytes }
}

/// A column to be read, and how its values become cells.
#[derive(Clone)]
pub(crate) struct Cells {
    /// Its place in the footer.
    column: usize,
    kind: Kind,
    /// Whether the other version has another type, so that values are converted first.
    loose: bool,
    /// Whether its values are only shown. Then it takes no part in a row.
    shown: bool,
    /// Whether cells of numbers tell how large they are.
    pub near: bool,
    optional: bool,
    shape: Option<Shape>,
    stored: Physical,
    /// Length of a value, if its type sets one.
    length: usize,
    say: ColumnDescPtr,
}
/// Say to the crate what a column holds.
fn say(stored: Physical, length: usize, definition: i16, repetition: i16) -> Answer<ColumnDescPtr> {
    let leaf = Type::primitive_type_builder("", stored)
        .with_length(length as i32)
        .with_repetition(match (definition, repetition) {
            (0, _) => Repetition::REQUIRED,
            (_, 0) => Repetition::OPTIONAL,
            _ => Repetition::REPEATED,
        })
        .build()
        .map_err(|_| DAMAGED)?;
    let path = ColumnPath::new(Vec::new());
    let say = ColumnDescriptor::new(Arc::new(leaf), definition, repetition, path);
    Ok(Arc::new(say))
}
impl Cells {
    /// A null byte, which is 0 for a null, and the value or its hash.
    pub fn width(&self) -> usize {
        match self.shape.is_some() || self.loose || self.kind.wide() {
            _ if self.shown => 0,
            true => 33,
            false => 9,
        }
    }
    /// The number in a cell.
    pub fn number(&self, cell: &[u8]) -> Option<Number> {
        if !self.near || self.holds() != "number" || cell.first() != Some(&1) {
            return None;
        }
        let eight: [u8; 8] = *cell.last_chunk()?;
        Some(match self.kind {
            Kind::Int if self.width() == 9 => Number::Whole(i64::from_le_bytes(eight).into()),
            Kind::Unsigned if self.width() == 9 => Number::Whole(u64::from_le_bytes(eight).into()),
            _ => Number::Real(f64::from_le_bytes(eight)),
        })
    }
    /// Whether it holds numbers of 32 bits.
    pub fn narrow(&self) -> bool {
        self.shape.is_none() && self.kind == Kind::Single
    }
    /// What kind of values it holds, for a program.
    pub fn holds(&self) -> &'static str {
        if self.shape.is_some() {
            return "nested";
        }
        match self.kind {
            Kind::Bool => "boolean",
            Kind::Int | Kind::Unsigned | Kind::Half | Kind::Single | Kind::Double => "number",
            Kind::Decimal { .. } => "number",
            Kind::Date => "date",
            Kind::Time(_) => "time",
            Kind::Stamp(..) | Kind::OldStamp => "datetime",
            Kind::Interval => "interval",
            Kind::Uuid => "uuid",
            Kind::Text => "text",
            Kind::Bytes => "bytes",
        }
    }
    /// A column of one version whose values are only shown.
    pub fn shown(footer: &Footer<'_>, column: usize) -> Answer<Self> {
        let mut cells = Self::of(footer, column)?;
        cells.shown = true;
        Ok(cells)
    }
    fn of(footer: &Footer<'_>, column: usize) -> Answer<Self> {
        let path = &footer.columns[column];
        let node = path.last().ok_or(DAMAGED)?;
        let kind = Kind::of(node).ok_or(NESTED)?;
        let shape = Shape::of(path)?;
        let definition = path
            .iter()
            .filter(|n| matches!(n.says[2], Some(1 | 2)))
            .count() as i16;
        let repeated = path.iter().any(|n| n.says[2] == Some(2));
        let [stored, length, ..] = node.says;
        let (stored, length) = match stored {
            Some(0) => (Physical::BOOLEAN, 0),
            Some(1) => (Physical::INT32, 4),
            Some(2) => (Physical::INT64, 8),
            Some(3) => (Physical::INT96, 12),
            Some(4) => (Physical::FLOAT, 4),
            Some(5) => (Physical::DOUBLE, 8),
            Some(6) => (Physical::BYTE_ARRAY, 0),
            Some(7) => match length.and_then(|n| u64::try_from(n).ok()) {
                Some(n @ 1..=LIMIT) => (Physical::FIXED_LEN_BYTE_ARRAY, n as usize),
                _ => return Err(DAMAGED),
            },
            _ => return Err(DAMAGED),
        };
        Ok(Self {
            column,
            kind,
            loose: false,
            shown: false,
            near: false,
            optional: definition != 0,
            shape,
            stored,
            length,
            say: say(stored, length, definition, repeated.into())?,
        })
    }
    /// The same column of two versions, by its places. Equal values of both give equal
    /// cells, and other values give others.
    pub fn both(old: (&Footer<'_>, usize), new: (&Footer<'_>, usize)) -> Answer<(Self, Self)> {
        let (mut a, mut b) = (Self::of(old.0, old.1)?, Self::of(new.0, new.1)?);
        let loose = !a.kind.alike(b.kind) || a.shape != b.shape;
        (a.loose, b.loose) = (loose, loose);
        Ok((a, b))
    }
}

/// What a page says about itself.
#[derive(Clone)]
struct Head {
    kind: i64,
    /// Bytes it takes unpacked and in the file.
    size: u64,
    stored: u64,
    values: u64,
    encoding: i64,
    /// In the second version of pages: nulls, and the bytes that tell where they are, which
    /// are never compressed. Those that tell about lists come first.
    second: Option<(u64, u64, u64)>,
    levels: (i64, i64),
    rows: Option<u64>,
    packed: bool,
}
impl Head {
    fn read(r: &mut Fields<'_>) -> Option<Self> {
        let mut top = [None; 3];
        let mut says = None;
        let mut last = 0;
        while let Some((id, kind)) = r.field(&mut last)? {
            match id {
                1..=3 => top[id as usize - 1] = Some(r.int(kind)?),
                5 | 7 | 8 => says = Some((id, numbers(r, kind)?)),
                _ => {
                    r.skip(kind)?;
                }
            }
        }
        let [kind, size, stored] = top;
        let size_of = |n: Option<i64>| n.and_then(|n| u64::try_from(n).ok());
        let mut head = Self {
            kind: kind?,
            size: size_of(size)?,
            stored: size_of(stored)?,
            values: 0,
            encoding: 0,
            second: None,
            rows: None,
            levels: (3, 3),
            packed: true,
        };
        match (head.kind, says) {
            (0, Some((5, says))) => {
                head.values = size_of(says[0])?;
                head.encoding = says[1]?;
                head.levels = (says[2]?, says[3]?)
            }
            (2, Some((7, says))) => {
                head.values = size_of(says[0])?;
                head.encoding = says[1]?
            }
            (3, Some((8, says))) => {
                head.values = size_of(says[0])?;
                head.rows = Some(size_of(says[2]).filter(|&rows| rows <= head.values)?);
                head.encoding = says[3]?;
                head.second = Some((size_of(says[1])?, size_of(says[4])?, size_of(says[5])?));
                head.packed = says[6] != Some(0)
            }
            (0 | 2 | 3, _) => return None,
            _ => {}
        }
        (head.values <= i32::MAX as u64).then_some(head)
    }
    /// Check the unpacked bytes of a page of values, as far as the crate would take their
    /// word. Returns how many values may be decoded at a time and, when the
    /// length implies it, the count of non-null values to check after decoding.
    fn check(
        &self,
        c: &Cells,
        bytes: &Bytes,
        dictionary: bool,
        limit: u64,
    ) -> Answer<(usize, Option<usize>)> {
        let nulls = self.second.map_or(0, |s| s.0);
        let most = self.values.checked_sub(nulls).ok_or(DAMAGED)?;
        let repeated = c.say.max_rep_level() > 0;
        let mut from = 0;
        match self.second {
            Some((_, defined, rep)) => {
                if (!repeated && rep != 0) || (!c.optional && defined != 0) {
                    return Err(DAMAGED);
                }
                from = usize::try_from(defined.checked_add(rep).ok_or(DAMAGED)?)
                    .map_err(|_| DAMAGED)?;
            }
            None if c.optional && self.levels.0 != 3 || repeated && self.levels.1 != 3 => {
                return Err(DAMAGED);
            }
            None => {
                for _ in 0..usize::from(c.optional) + usize::from(repeated) {
                    let n = bytes
                        .get(from..)
                        .and_then(|b| b.first_chunk())
                        .ok_or(DAMAGED)?;
                    from = (from + 4)
                        .checked_add(u32::from_le_bytes(*n) as usize)
                        .ok_or(DAMAGED)?;
                }
            }
        }
        let values = bytes.get(from..).ok_or(DAMAGED)?;
        let part = |from: usize| bytes.slice_ref(&values[from..]);
        let counted = |bytes: &[u8]| {
            let (count, end) = differences(bytes).ok_or(DAMAGED)?;
            let exact = !c.optional || self.second.is_some();
            match count > most || exact && count != most {
                true => Err(DAMAGED),
                // Two lengths of each value are held in memory.
                false if count > limit / 16 => Err(LARGE),
                false => Ok((count, end)),
            }
        };
        let text = matches!(
            c.stored,
            Physical::BYTE_ARRAY | Physical::FIXED_LEN_BYTE_ARRAY
        );
        let mut expected = None;
        let mut longest = c.length.max(1);
        match (self.encoding, c.stored) {
            (0, _) => {}
            (2 | 8, Physical::BOOLEAN) => return Err(DAMAGED),
            (2 | 8, _) if dictionary => {}
            (3, Physical::BOOLEAN) => {}
            (5, Physical::INT32 | Physical::INT64) => {
                counted(values)?;
            }
            (6, _) if text => {
                let (count, end) = counted(values)?;
                lengths(None, part(0), count, values.len() - end)?;
            }
            (7, _) if text => {
                let (count, end) = counted(values)?;
                let (others, last) = counted(&values[end..])?;
                if others != count {
                    return Err(DAMAGED);
                }
                let room = values.len() - end - last;
                longest = lengths(Some(part(0)), part(end), count, room)?.max(1)
            }
            (9, _) if c.length != 0 && values.len().is_multiple_of(c.length) => {
                let count = (values.len() / c.length) as u64;
                expected = Some(count as usize);
                if count > most || (!c.optional || self.second.is_some()) && count != most {
                    return Err(DAMAGED);
                }
            }
            _ => return Err(DAMAGED),
        }
        Ok(((SPARE / longest).clamp(1, STEP), expected))
    }
}
/// How many numbers a list of packed differences holds, and where it ends.
fn differences(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut r = Fields { bytes, at: 0 };
    let (block, parts, count) = (r.number()?, r.number()?, r.number()?);
    r.number()?;
    let each = block.checked_div(parts).filter(|&n| n != 0)?;
    let mut left = count.saturating_sub(1);
    while left != 0 {
        r.number()?;
        for &width in r.take(parts)? {
            // What the rest of the last block says has no meaning.
            if left != 0 {
                r.take(each.checked_mul(width.into())? / 8)?;
                left = left.saturating_sub(each)
            }
        }
    }
    Some((count, r.at))
}
/// Check the lengths of so many texts, which the crate would believe. `fronts` says how much
/// each text repeats of the one before, and `rests` how much follows in `room` bytes.
/// Returns the longest one.
fn lengths(fronts: Option<Bytes>, rests: Bytes, count: u64, mut room: usize) -> Answer<usize> {
    let say = say(Physical::INT32, 4, 0, 0)?;
    let list = |bytes| {
        let feed = Feed::default();
        feed.with(|pages| {
            pages.push_back(Page::DataPage {
                buf: bytes,
                num_values: count as u32,
                encoding: Encoding::DELTA_BINARY_PACKED,
                def_level_encoding: Encoding::RLE,
                rep_level_encoding: Encoding::RLE,
                statistics: None,
            })
        });
        (get_column_reader(say.clone(), Box::new(feed)), Vec::new())
    };
    let (mut fronts, mut rests) = (fronts.map(list), list(rests));
    let mut levels = Vec::new();
    let mut next = |(from, into): &mut (ColumnReader, Vec<i32>), n: usize| {
        let mut values = Values::Short(std::mem::take(into));
        let read = guarded(|| values.read(from, n, &mut levels, None))?;
        match values {
            Values::Short(values) if read.0 == n && values.len() == n => *into = values,
            _ => return Err(DAMAGED),
        }
        Ok(())
    };
    let (mut last, mut longest) = (0, 0);
    let mut left = count as usize;
    while left != 0 {
        let n = left.min(STEP);
        next(&mut rests, n)?;
        if let Some(fronts) = &mut fronts {
            next(fronts, n)?
        }
        for (k, &rest) in rests.1.iter().enumerate() {
            let front = fronts.as_ref().map_or(0, |fronts| fronts.1[k]);
            let (Ok(front), Ok(rest)) = (usize::try_from(front), usize::try_from(rest)) else {
                return Err(DAMAGED);
            };
            if front > last || rest > room {
                return Err(DAMAGED);
            }
            room -= rest;
            last = front + rest;
            longest = longest.max(last)
        }
        left -= n
    }
    Ok(longest)
}
fn encoding(n: i64) -> Answer<Encoding> {
    Ok(match n {
        0 => Encoding::PLAIN,
        2 => Encoding::PLAIN_DICTIONARY,
        3 => Encoding::RLE,
        5 => Encoding::DELTA_BINARY_PACKED,
        6 => Encoding::DELTA_LENGTH_BYTE_ARRAY,
        7 => Encoding::DELTA_BYTE_ARRAY,
        8 => Encoding::RLE_DICTIONARY,
        9 => Encoding::BYTE_STREAM_SPLIT,
        _ => return Err(DAMAGED),
    })
}

/// Unpack a page into exactly the bytes that it should fill.
fn unpack(
    codec: i64,
    bytes: &[u8],
    out: &mut [u8],
    zstd: &mut Option<DCtx<'static>>,
) -> Answer<()> {
    let filled = match codec {
        1 => snap::raw::Decoder::new().decompress(bytes, out).ok(),
        2 => {
            let mut unpacked = flate2::read::MultiGzDecoder::new(bytes);
            let whole = unpacked.read_exact(out).is_ok();
            // Nothing may follow, and the checksum at the end is read with this.
            (whole && matches!(unpacked.read(&mut [0]), Ok(0))).then_some(out.len())
        }
        4 => {
            use brotli_decompressor::{
                BrotliDecompressStream, BrotliResult, BrotliState, StandardAlloc,
            };
            // Only the standard window. A stream must occupy the whole page and
            // fit the output buffer the header allowed it.
            let mut state =
                BrotliState::new_strict(StandardAlloc {}, StandardAlloc {}, StandardAlloc {});
            let (mut left, mut written) = (bytes.len(), 0);
            let result = BrotliDecompressStream(
                &mut left,
                &mut 0,
                bytes,
                &mut out.len(),
                &mut written,
                out,
                &mut 0,
                &mut state,
            );
            (left == 0 && matches!(result, BrotliResult::ResultSuccess)).then_some(written)
        }
        5 => framed(bytes, out).or_else(|| lz4_flex::block::decompress_into(bytes, out).ok()),
        6 => {
            if zstd.is_none() {
                *zstd = DCtx::try_create()
            }
            zstd.as_mut().and_then(|z| z.decompress(out, bytes).ok())
        }
        7 => lz4_flex::block::decompress_into(bytes, out).ok(),
        _ => return Err(PACKED),
    };
    match filled == Some(out.len()) {
        true => Ok(()),
        false => Err(DAMAGED),
    }
}
/// The older of two ways to store LZ4, that of Hadoop: blocks behind their two lengths.
fn framed(mut bytes: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut done = 0;
    while let Some((head, rest)) = bytes.split_first_chunk::<8>() {
        let [a, b, c, d, lengths @ ..] = *head;
        let size = u32::from_be_bytes([a, b, c, d]) as usize;
        let (block, rest) = rest.split_at_checked(u32::from_be_bytes(lengths) as usize)?;
        let into = out.get_mut(done..)?.get_mut(..size)?;
        if lz4_flex::block::decompress_into(block, into).ok()? != size {
            return None;
        }
        done += size;
        bytes = rest
    }
    bytes.is_empty().then_some(done)
}

/// Pages on their way to the crate, which wants to own where they come from.
#[derive(Clone, Default)]
struct Feed(Arc<Mutex<VecDeque<Page>>>);
impl Feed {
    fn with<R>(&self, f: impl FnOnce(&mut VecDeque<Page>) -> R) -> R {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}
impl Iterator for Feed {
    type Item = Decoded<Page>;
    fn next(&mut self) -> Option<Self::Item> {
        self.get_next_page().transpose()
    }
}
impl PageReader for Feed {
    fn get_next_page(&mut self) -> Decoded<Option<Page>> {
        Ok(self.with(VecDeque::pop_front))
    }
    fn peek_next_page(&mut self) -> Decoded<Option<PageMetadata>> {
        Ok(self.with(|pages| {
            pages.front().map(|page| PageMetadata {
                num_rows: None,
                num_levels: page.is_data_page().then_some(page.num_values() as usize),
                is_dict: page.is_dictionary_page(),
            })
        }))
    }
    fn skip_next_page(&mut self) -> Decoded<()> {
        self.with(VecDeque::pop_front);
        Ok(())
    }
}
/// Run the crate, which may panic at what it reads.
fn guarded<R>(f: impl FnOnce() -> Decoded<R>) -> Answer<R> {
    match super::contained(f) {
        Some(Ok(value)) => Ok(value),
        _ => Err(DAMAGED),
    }
}

/// Decoded values of one type.
enum Values {
    Bool(Vec<bool>),
    Short(Vec<i32>),
    Long(Vec<i64>),
    Old(Vec<Int96>),
    Single(Vec<f32>),
    Double(Vec<f64>),
    Bytes(Vec<ByteArray>),
    Fixed(Vec<FixedLenByteArray>),
}
impl Values {
    fn new(stored: Physical) -> Self {
        match stored {
            Physical::BOOLEAN => Self::Bool(Vec::new()),
            Physical::INT32 => Self::Short(Vec::new()),
            Physical::INT64 => Self::Long(Vec::new()),
            Physical::INT96 => Self::Old(Vec::new()),
            Physical::FLOAT => Self::Single(Vec::new()),
            Physical::DOUBLE => Self::Double(Vec::new()),
            Physical::BYTE_ARRAY => Self::Bytes(Vec::new()),
            Physical::FIXED_LEN_BYTE_ARRAY => Self::Fixed(Vec::new()),
        }
    }
    /// Decode the next rows. Returns how many there were and how many are not null.
    fn read(
        &mut self,
        from: &mut ColumnReader,
        rows: usize,
        levels: &mut Vec<i16>,
        repeats: Option<&mut Vec<i16>>,
    ) -> Decoded<(usize, usize)> {
        fn typed<T: DataType>(
            from: &mut ColumnReaderImpl<T>,
            rows: usize,
            levels: &mut Vec<i16>,
            repeats: Option<&mut Vec<i16>>,
            into: &mut Vec<T::T>,
        ) -> Decoded<(usize, usize)> {
            into.clear();
            levels.clear();
            let (rows, values, _) = from.read_records(rows, Some(levels), repeats, into)?;
            Ok((rows, values))
        }
        use ColumnReader as R;
        match (from, self) {
            (R::BoolColumnReader(r), Self::Bool(v)) => typed(r, rows, levels, repeats, v),
            (R::Int32ColumnReader(r), Self::Short(v)) => typed(r, rows, levels, repeats, v),
            (R::Int64ColumnReader(r), Self::Long(v)) => typed(r, rows, levels, repeats, v),
            (R::Int96ColumnReader(r), Self::Old(v)) => typed(r, rows, levels, repeats, v),
            (R::FloatColumnReader(r), Self::Single(v)) => typed(r, rows, levels, repeats, v),
            (R::DoubleColumnReader(r), Self::Double(v)) => typed(r, rows, levels, repeats, v),
            (R::ByteArrayColumnReader(r), Self::Bytes(v)) => typed(r, rows, levels, repeats, v),
            (R::FixedLenByteArrayColumnReader(r), Self::Fixed(v)) => {
                typed(r, rows, levels, repeats, v)
            }
            _ => Ok((0, 0)),
        }
    }
    /// Bytes of all values, and whether each has the length that its type sets.
    fn bytes(&self, length: usize) -> (usize, bool) {
        match self {
            Self::Bytes(v) => (v.iter().map(|v| v.len()).sum(), true),
            Self::Fixed(v) => (v.len() * length, v.iter().all(|v| v.len() == length)),
            _ => (0, true),
        }
    }
    /// Go through the rows that are not null.
    fn each(&self, levels: &[i16], mut f: impl FnMut(usize, Raw<'_>)) {
        fn rows<'a, V>(
            values: &'a [V],
            levels: &[i16],
            raw: impl Fn(&'a V) -> Raw<'a>,
            f: &mut impl FnMut(usize, Raw<'_>),
        ) {
            if levels.is_empty() || values.len() == levels.len() {
                values.iter().enumerate().for_each(|(n, v)| f(n, raw(v)));
                return;
            }
            let defined = levels.iter().enumerate().filter(|(_, l)| **l == 1);
            defined.zip(values).for_each(|((n, _), v)| f(n, raw(v)))
        }
        match self {
            Self::Bool(v) => rows(v, levels, |v| Raw::Bool(*v), &mut f),
            Self::Short(v) => rows(v, levels, |v| Raw::Short(*v), &mut f),
            Self::Long(v) => rows(v, levels, |v| Raw::Long(*v), &mut f),
            Self::Old(v) => rows(v, levels, Raw::Old, &mut f),
            Self::Single(v) => rows(v, levels, |v| Raw::Single(*v), &mut f),
            Self::Double(v) => rows(v, levels, |v| Raw::Double(*v), &mut f),
            Self::Bytes(v) => rows(v, levels, |v| Raw::Bytes(v.data()), &mut f),
            Self::Fixed(v) => rows(v, levels, |v| Raw::Bytes(v.data()), &mut f),
        }
    }
}

/// The dictionary of a column in one row group. Its values are hashed once, and found again
/// by where they are: each one starts at least four bytes after the one before.
struct Dictionary {
    page: Page,
    from: usize,
    slots: Vec<u32>,
    hashes: Vec<[u8; 32]>,
    size: usize,
}
impl Dictionary {
    fn new(c: &Cells, bytes: Bytes, count: u32) -> Self {
        let hashed = match c.stored {
            Physical::BYTE_ARRAY => true,
            Physical::FIXED_LEN_BYTE_ARRAY => c.length >= 4,
            _ => false,
        };
        let slots = if hashed { bytes.len() / 4 + 1 } else { 0 };
        Self {
            from: bytes.as_ptr() as usize,
            slots: vec![0; slots],
            hashes: Vec::new(),
            size: bytes.len() + 4 * slots + (32 + 32 * usize::from(hashed)) * count as usize,
            page: Page::DictionaryPage {
                buf: bytes,
                num_values: count,
                encoding: Encoding::PLAIN,
                is_sorted: false,
            },
        }
    }
    fn hash(&mut self, bytes: &[u8], hash: impl FnOnce() -> [u8; 32]) -> [u8; 32] {
        let slot = (bytes.as_ptr() as usize).wrapping_sub(self.from) / 4;
        match self.slots.get_mut(slot) {
            None => hash(),
            Some(0) => {
                let hash = hash();
                self.hashes.push(hash);
                self.slots[slot] = self.hashes.len() as u32;
                hash
            }
            Some(n) => self.hashes[*n as usize - 1],
        }
    }
}
/// A page that is being decoded.
struct Open {
    reader: ColumnReader,
    feed: Feed,
    page: Page,
    dictionary: Option<Dictionary>,
    rows: Range<u64>,
    /// The next row that the reader gives.
    row: u64,
    step: usize,
    /// Values so far, or None once some were skipped.
    seen: Option<usize>,
    /// Values that the page must hold, if its length tells.
    count: Option<usize>,
    text: usize,
}
impl Open {
    fn size(&self) -> usize {
        self.page.buffer().len() + self.dictionary.as_ref().map_or(0, |d| d.size)
    }
    /// Start the page again.
    fn restart(&mut self, c: &Cells) {
        self.feed = Feed::default();
        self.reader = get_column_reader(c.say.clone(), Box::new(self.feed.clone()));
        let dictionary = self.dictionary.iter().map(|d| d.page.clone());
        self.feed
            .with(|pages| pages.extend(dictionary.chain([self.page.clone()])));
        self.begin()
    }
    fn begin(&mut self) {
        (self.row, self.seen, self.text) = (self.rows.start, Some(0), 0)
    }
    fn skip(&mut self, c: &Cells, row: u64) -> Answer<()> {
        if row < self.row {
            self.restart(c)
        }
        while self.row < row {
            let n = (row - self.row).min(self.step as u64) as usize;
            let reader = &mut self.reader;
            let skipped = guarded(|| match reader {
                ColumnReader::BoolColumnReader(r) => r.skip_records(n),
                ColumnReader::Int32ColumnReader(r) => r.skip_records(n),
                ColumnReader::Int64ColumnReader(r) => r.skip_records(n),
                ColumnReader::Int96ColumnReader(r) => r.skip_records(n),
                ColumnReader::FloatColumnReader(r) => r.skip_records(n),
                ColumnReader::DoubleColumnReader(r) => r.skip_records(n),
                ColumnReader::ByteArrayColumnReader(r) => r.skip_records(n),
                ColumnReader::FixedLenByteArrayColumnReader(r) => r.skip_records(n),
            })?;
            if skipped != n {
                return Err(DAMAGED);
            }
            self.seen = None;
            self.row += n as u64
        }
        Ok(())
    }
    fn read(
        &mut self,
        c: &Cells,
        rows: usize,
        values: &mut Values,
        levels: &mut Vec<i16>,
    ) -> Answer<usize> {
        let rows = (self.rows.end - self.row).min(rows.min(self.step) as u64) as usize;
        let reader = &mut self.reader;
        let (read, count) = guarded(|| values.read(reader, rows, levels, None))?;
        let (bytes, sound) = values.bytes(c.length);
        self.text += bytes;
        if read != rows || !sound {
            return Err(DAMAGED);
        }
        if self.text > REPEATED {
            return Err(LARGE);
        }
        self.row += rows as u64;
        self.seen = self.seen.map(|seen| seen + count);
        // Where the bytes of all values are interleaved, a missing one shifts the others.
        if self.row == self.rows.end
            && let (Some(seen), Some(count)) = (self.seen, self.count)
            && seen != count
        {
            return Err(DAMAGED);
        }
        Ok(rows)
    }
}
/// Where the reading of one column is.
struct Place {
    group: usize,
    /// Where the next page starts, and where the column ends in this row group.
    at: u64,
    end: u64,
    /// The rows of the page that was reached, and that page with where its values start.
    rows: Range<u64>,
    page: Option<(Head, u64)>,
    dictionary: Option<(Head, u64)>,
    open: Option<Open>,
    batch: Option<Batch>,
}

/// The rows of one version. Each is a run of cells of fixed widths, so that two rows with
/// equal bytes have equal values.
pub(super) struct Rows<'a, 'f, T> {
    footer: &'a Footer<'f>,
    text: T,
    columns: Vec<Cells>,
    /// The first row of each row group, and the number of rows.
    starts: Vec<u64>,
    places: Vec<Option<Place>>,
    /// Bytes of unpacked pages that are kept for the next rows, and how many may be.
    held: usize,
    most: usize,
    /// Largest page that is read.
    limit: u64,
    levels: Vec<i16>,
    zstd: Option<DCtx<'static>>,
}
impl<'a, 'f, T: Text> Rows<'a, 'f, T> {
    /// Bytes of a row.
    pub fn width(&self) -> usize {
        self.columns.iter().map(Cells::width).sum()
    }
    /// A value for a person, or None if it is null. `exact` is for one that reads like
    /// another value.
    pub fn show(&mut self, row: u64, column: usize, exact: bool) -> Result<Answer<Option<String>>> {
        let mut values = Values::new(self.columns[column].stored);
        let before = self.size(column);
        if let Err(why) = self.next(column, row, 1, &mut values)? {
            return Ok(Err(why));
        }
        let kind = self.columns[column].kind;
        let mut text = None;
        if let Some(batch) = self.batch(column) {
            text = batch.cell(row).map(str::to_owned)
        } else {
            values.each(&self.levels, |_, raw| text = Some(raw.show(kind, exact)));
        }
        self.settle(column, before);
        Ok(Ok(text))
    }
    /// A value for a program: all of it, exactly.
    pub fn full(&mut self, row: u64, column: usize) -> Result<Answer<Option<Vec<u8>>>> {
        let mut values = Values::new(self.columns[column].stored);
        let before = self.size(column);
        if let Err(why) = self.next(column, row, 1, &mut values)? {
            return Ok(Err(why));
        }
        let kind = self.columns[column].kind;
        let mut found = self
            .batch(column)
            .and_then(|b| b.cell(row))
            .map(|s| s.as_bytes().to_vec());
        values.each(&self.levels, |_, raw| {
            found = Some(match kind {
                Kind::Text | Kind::Bytes => raw.bytes().to_vec(),
                _ => raw.show(kind, false).into_bytes(),
            })
        });
        self.settle(column, before);
        Ok(Ok(found))
    }
    /// `most` is how many bytes of unpacked pages may be kept from one call to the next, and
    /// `limit` how many a page may have.
    pub fn new(
        footer: &'a Footer<'f>,
        text: T,
        columns: Vec<Cells>,
        (most, limit): (usize, u64),
    ) -> Self {
        let mut starts = vec![0];
        for rows in &footer.groups {
            starts.push(starts[starts.len() - 1] + rows)
        }
        Self {
            footer,
            text,
            places: columns.iter().map(|_| None).collect(),
            columns,
            starts,
            held: 0,
            most,
            limit,
            levels: Vec::new(),
            zstd: None,
        }
    }
    /// Search one column a page at a time. A null never matches a
    /// spelling, even the word "null". Nested values use the same text
    /// as full(), and the other columns stay compressed.
    pub fn locate(
        &mut self,
        column: usize,
        name: &str,
        field: super::lookup::Field<'_>,
        key: &mut super::lookup::Key<'_>,
    ) -> Result<()> {
        let mut values = Values::new(self.columns[column].stored);
        let kind = self.columns[column].kind;
        let mut row = 0;
        while row < self.footer.rows {
            crate::watch::check()?;
            let before = self.size(column);
            let n = self
                .next(column, row, STEP, &mut values)?
                .map_err(|why| super::lookup::unread(name, row, why))?;
            if let Some(batch) = self.batch(column) {
                for at in row..row + n as u64 {
                    if batch.cell(at).is_some_and(|s| s.as_bytes() == field.text) {
                        key.found(at)?;
                    }
                }
            } else {
                let mut result = Ok(());
                values.each(&self.levels, |i, raw| {
                    let hit = match kind {
                        Kind::Int | Kind::Unsigned => Some(raw.whole(kind)) == field.integer,
                        Kind::Text | Kind::Bytes => raw.bytes() == field.text,
                        _ => raw.show(kind, false).as_bytes() == field.text,
                    };
                    if hit && result.is_ok() {
                        result = key.found(row + i as u64);
                    }
                });
                result?;
            }
            self.settle(column, before);
            row += n as u64;
        }
        Ok(())
    }
    /// Read whole rows, one after another.
    pub fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<Answer<()>> {
        let width = self.width();
        into.clear();
        into.resize((rows.end - rows.start) as usize * width, 0);
        let mut start = 0;
        for column in 0..self.columns.len() {
            if self.columns[column].shown {
                continue;
            }
            let mut values = Values::new(self.columns[column].stored);
            let before = self.size(column);
            let mut row = rows.start;
            while row < rows.end {
                let left = (rows.end - row).min(STEP as u64) as usize;
                let n = match self.next(column, row, left, &mut values)? {
                    Ok(n) => n,
                    Err(why) => return Ok(Err(why)),
                };
                let done = (row - rows.start) as usize * width + start;
                self.write(
                    column,
                    row..row + n as u64,
                    &values,
                    &mut into[done..],
                    width,
                );
                row += n as u64
            }
            self.settle(column, before);
            start += self.columns[column].width()
        }
        Ok(Ok(()))
    }
    /// Write the cells of the rows that were decoded last. A null is all zeros already.
    fn write(
        &mut self,
        column: usize,
        rows: Range<u64>,
        values: &Values,
        into: &mut [u8],
        width: usize,
    ) {
        let c = &self.columns[column];
        if let Some(batch) = self.batch(column) {
            for (n, row) in rows.enumerate() {
                if let Some(text) = batch.cell(row) {
                    let cell = &mut into[n * width..][..33];
                    cell[0] = 2;
                    cell[1..].copy_from_slice(blake3::hash(text.as_bytes()).as_bytes())
                }
            }
            return;
        }
        let (kind, loose, near) = (c.kind, c.loose, c.near && c.holds() == "number");
        if c.width() == 9 {
            values.each(&self.levels, |n, raw| {
                let cell = &mut into[n * width..][..9];
                cell[0] = 1;
                cell[1..].copy_from_slice(&raw.short(kind))
            });
            return;
        }
        let open = self.places[column].as_mut().and_then(|p| p.open.as_mut());
        let mut dictionary = open.and_then(|open| open.dictionary.as_mut());
        values.each(&self.levels, |n, raw| {
            let hash = || {
                let mut hash = raw.hash(kind, loose);
                if near {
                    hash[24..].copy_from_slice(&raw.size(kind).to_le_bytes())
                }
                hash
            };
            let hash = match &mut dictionary {
                Some(dictionary) => dictionary.hash(raw.bytes(), hash),
                None => hash(),
            };
            let cell = &mut into[n * width..][..33];
            cell[0] = 1;
            cell[1..].copy_from_slice(&hash)
        })
    }
    fn batch(&self, column: usize) -> Option<&Batch> {
        self.places[column].as_ref()?.batch.as_ref()
    }
    /// Bytes that are held for a column.
    fn size(&self, column: usize) -> usize {
        let open = self.places[column].as_ref().and_then(|p| p.open.as_ref());
        open.map_or(0, Open::size) + self.batch(column).map_or(0, Batch::size)
    }
    /// Keep the page of a column for the next rows, or give it back if too much is held.
    /// The columns that were kept first stay, so that they gain at every step. `before` is
    /// what was held for this one.
    fn settle(&mut self, column: usize, before: usize) {
        self.held = self.held - before + self.size(column);
        if self.held > self.most
            && let Some(place) = &mut self.places[column]
        {
            self.held -= place.open.take().map_or(0, |open| open.size());
            if self.held > self.most
                && let Some(batch) = place.batch.take()
            {
                self.held -= batch.size();
                self.places[column] = None
            }
        }
    }
    /// Decode up to `most` values of a column from this row on. Returns how many it were.
    fn next(
        &mut self,
        column: usize,
        row: u64,
        most: usize,
        values: &mut Values,
    ) -> Result<Answer<usize>> {
        let mut place = self.places[column].take();
        let group = self.starts.partition_point(|&start| start <= row) - 1;
        if !matches!(&place, Some(p) if p.group == group && p.rows.start <= row) {
            place = Some(match self.enter(column, group) {
                Ok(place) => place,
                Err(why) => return Ok(Err(why)),
            })
        }
        let Some(mut place) = place else {
            return Ok(Err(DAMAGED));
        };
        if let Err(why) = self.reach(column, &mut place, row)? {
            return Ok(Err(why));
        }
        let c = &self.columns[column];
        if place.batch.is_some() {
            let count = (place.rows.end - row).min(most as u64);
            self.places[column] = Some(place);
            return Ok(Ok(count as usize));
        }
        let read = place.open.as_mut().map_or(Err(DAMAGED), |open| {
            open.skip(c, row)?;
            open.read(c, most, values, &mut self.levels)
        });
        self.places[column] = Some(place);
        Ok(read)
    }
    fn enter(&self, column: usize, group: usize) -> Answer<Place> {
        if group >= self.footer.groups.len() {
            return Err(DAMAGED);
        }
        let at = self
            .footer
            .chunk(group, self.columns[column].column)
            .at
            .clone();
        let (first, stop) = (self.starts[group], self.starts[group + 1]);
        if stop - first > (at.end - at.start).saturating_mul(DENSE) {
            return Err(DAMAGED);
        }
        Ok(Place {
            group,
            at: at.start,
            end: at.end,
            rows: first..first,
            page: None,
            dictionary: None,
            open: None,
            batch: None,
        })
    }
    /// Go on to the page that holds a row, and open it.
    fn reach(&mut self, column: usize, place: &mut Place, row: u64) -> Result<Answer<()>> {
        while place.rows.end <= row {
            let (head, len) = match self.head(place.at..place.end)? {
                Ok(found) => found,
                Err(why) => return Ok(Err(why)),
            };
            let from = place.at + len;
            place.at = match from.checked_add(head.stored) {
                Some(at) if at <= place.end => at,
                _ => return Ok(Err(DAMAGED)),
            };
            match head.kind {
                2 if place.dictionary.is_some() => return Ok(Err(DAMAGED)),
                2 => place.dictionary = Some((head, from)),
                0 | 3 => {
                    if self.columns[column].shape.is_some() {
                        place.page = Some((head, from));
                        if let Err(why) = self.open(column, place)? {
                            return Ok(Err(why));
                        }
                        let end = self.starts[place.group + 1];
                        if let Err(why) =
                            place.collect(&self.columns[column], end, self.limit as usize)
                        {
                            return Ok(Err(why));
                        }
                        continue;
                    }
                    let first = place.rows.end;
                    if head.values > self.starts[place.group + 1] - first {
                        return Ok(Err(DAMAGED));
                    }
                    place.rows = first..first + head.values;
                    place.page = Some((head, from))
                }
                _ => {}
            }
        }
        if place.batch.is_some() || matches!(&place.open, Some(open) if open.rows == place.rows) {
            return Ok(Ok(()));
        }
        self.open(column, place)
    }
    fn head(&mut self, bytes: Range<u64>) -> Result<Answer<(Head, u64)>> {
        let mut len = 256;
        loop {
            let end = bytes.end.min(bytes.start + len);
            let part = read(&mut self.text, bytes.start..end)?;
            let mut r = Fields {
                bytes: &part,
                at: 0,
            };
            if let Some(head) = Head::read(&mut r) {
                return Ok(Ok((head, r.at as u64)));
            }
            if end == bytes.end || len >= HEAD {
                return Ok(Err(DAMAGED));
            }
            len *= 16
        }
    }
    /// The unpacked bytes of a page.
    fn load(&mut self, codec: i64, head: &Head, at: u64) -> Result<Answer<Bytes>> {
        if head.stored > self.limit || head.size > self.limit {
            return Ok(Err(LARGE));
        }
        let bytes = read(&mut self.text, at..at + head.stored)?;
        if codec == 0 || !head.packed {
            return Ok(Ok(bytes.into()));
        }
        let plain = head.second.map_or(0, |s| s.1.saturating_add(s.2));
        let plain = plain.min(LIMIT + 1) as usize;
        let mut out = vec![0; head.size as usize];
        let (Some((levels, packed)), Some((into, rest))) = (
            bytes.split_at_checked(plain),
            out.split_at_mut_checked(plain),
        ) else {
            return Ok(Err(DAMAGED));
        };
        into.copy_from_slice(levels);
        // A page of nulls alone holds no values that could be packed.
        if !rest.is_empty()
            && let Err(why) = unpack(codec, packed, rest, &mut self.zstd)
        {
            return Ok(Err(why));
        }
        Ok(Ok(out.into()))
    }
    fn open(&mut self, column: usize, place: &mut Place) -> Result<Answer<()>> {
        let codec = self
            .footer
            .chunk(place.group, self.columns[column].column)
            .codec;
        let Some((head, at)) = place.page.clone() else {
            return Ok(Err(DAMAGED));
        };
        let mut open = place.open.take();
        let mut dictionary = open.as_mut().and_then(|open| open.dictionary.take());
        let known = dictionary.is_some();
        if head.size > SPARE as u64 {
            // Two large pages are never held at a time.
            open = None
        }
        if let Some((head, at)) = &place.dictionary
            && !known
            && matches!(
                place.page,
                Some((
                    Head {
                        encoding: 2 | 8,
                        ..
                    },
                    _
                ))
            )
        {
            // Every value takes some bytes in the file and 32 in memory.
            let least = match self.columns[column].length {
                0 => 4,
                length => length as u64,
            };
            if !matches!(head.encoding, 0 | 2) || head.values.saturating_mul(least) > head.size {
                return Ok(Err(DAMAGED));
            }
            if head.size.saturating_add(32 * head.values) > self.limit {
                return Ok(Err(LARGE));
            }
            let bytes = match self.load(codec, head, *at)? {
                Ok(bytes) => bytes,
                Err(why) => return Ok(Err(why)),
            };
            dictionary = Some(Dictionary::new(
                &self.columns[column],
                bytes,
                head.values as u32,
            ))
        }
        let bytes = match self.load(codec, &head, at)? {
            Ok(bytes) => bytes,
            Err(why) => return Ok(Err(why)),
        };
        let c = &self.columns[column];
        Ok((|| {
            let (step, count) = head.check(c, &bytes, dictionary.is_some(), self.limit)?;
            let (values, encoding) = (head.values as u32, encoding(head.encoding)?);
            let page = match head.second {
                None => Page::DataPage {
                    buf: bytes,
                    num_values: values,
                    encoding,
                    def_level_encoding: Encoding::RLE,
                    rep_level_encoding: Encoding::RLE,
                    statistics: None,
                },
                Some((nulls, defined, repeated)) => Page::DataPageV2 {
                    buf: bytes,
                    num_values: values,
                    encoding,
                    num_nulls: nulls as u32,
                    num_rows: head.rows.ok_or(DAMAGED)? as u32,
                    def_levels_byte_len: defined as u32,
                    rep_levels_byte_len: repeated as u32,
                    is_compressed: false,
                    statistics: None,
                },
            };
            let feed = Feed::default();
            let mut next = Open {
                reader: get_column_reader(c.say.clone(), Box::new(feed.clone())),
                feed,
                page,
                rows: place.rows.clone(),
                row: 0,
                step,
                seen: None,
                count,
                text: 0,
                dictionary,
            };
            match open {
                // The crate has read the page before to its end and knows the dictionary.
                Some(last)
                    if c.shape.is_none()
                        && last.row == last.rows.end
                        && known == next.dictionary.is_some() =>
                {
                    next.reader = last.reader;
                    next.feed = last.feed;
                    next.feed.with(|pages| pages.push_back(next.page.clone()));
                    next.begin()
                }
                _ => next.restart(c),
            }
            place.open = Some(next);
            Ok(())
        })())
    }
}

/// Stretches of rows in their order. If there are too many, near ones become one.
#[derive(Default)]
pub(super) struct Stretches {
    pub rows: Vec<Range<u64>>,
    /// So many rows between two stretches do not keep them apart.
    gap: u64,
}
impl Stretches {
    pub fn with(gap: u64) -> Self {
        let rows = Vec::new();
        Self { rows, gap }
    }
    fn push(&mut self, rows: Range<u64>) {
        match self.rows.last_mut() {
            Some(last) if rows.start <= last.end + self.gap => last.end = last.end.max(rows.end),
            _ => self.rows.push(rows),
        }
        if self.rows.len() > STRETCHES {
            self.gap = 2 * self.gap + 1;
            for rows in std::mem::take(&mut self.rows) {
                self.push(rows)
            }
        }
    }
    /// The rows of both.
    pub fn join(self, other: Self) -> Self {
        let mut all = [self.rows, other.rows].concat();
        all.sort_unstable_by_key(|rows| rows.start);
        let mut out = Self {
            rows: Vec::new(),
            gap: self.gap.max(other.gap),
        };
        all.into_iter().for_each(|rows| out.push(rows));
        out
    }
}
/// What became of the values of a column.
pub(super) struct Found {
    /// In how many rows it holds another value.
    pub changed: u64,
    /// Where those are, with the same numbers in both versions.
    pub rows: Stretches,
}
/// Compare the values of one column, given by its places, in some row groups. Up to the last
/// of them, the row groups of both versions must have the same numbers of rows.
pub(super) fn compare<T: Text>(
    old: (&Footer<'_>, T, usize),
    new: (&Footer<'_>, T, usize),
    groups: impl Iterator<Item = usize>,
    limit: u64,
) -> Result<Answer<Found>> {
    let (a, b) = match Cells::both((old.0, old.2), (new.0, new.2)) {
        Ok(both) => both,
        Err(why) => return Ok(Err(why)),
    };
    let width = a.width();
    let room = (usize::MAX, limit);
    let mut old = Rows::new(old.0, old.1, vec![a], room);
    let mut new = Rows::new(new.0, new.1, vec![b], room);
    let mut found = Found {
        changed: 0,
        rows: Stretches::default(),
    };
    let (mut was, mut now) = (Vec::new(), Vec::new());
    for group in groups {
        let rows = old.starts[group]..old.starts[group + 1];
        debug_assert_eq!(rows, new.starts[group]..new.starts[group + 1]);
        let mut row = rows.start;
        while row < rows.end {
            let next = row..rows.end.min(row + WINDOW);
            for (rows, into) in [(&mut old, &mut was), (&mut new, &mut now)] {
                if let Err(why) = rows.read(next.clone(), into)? {
                    return Ok(Err(why));
                }
            }
            if was != now {
                let cells = was.chunks_exact(width).zip(now.chunks_exact(width));
                for (n, (a, b)) in cells.enumerate() {
                    if a != b {
                        found.changed += 1;
                        found.rows.push(row + n as u64..row + n as u64 + 1)
                    }
                }
            }
            row = next.end
        }
    }
    Ok(Ok(found))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        format::{Id, id},
        table::parquet::{describe, load},
    };
    use parquet::{
        basic::{ConvertedType, LogicalType, TimeUnit},
        file::{
            properties::{WriterProperties, WriterVersion},
            writer::{SerializedColumnWriter, SerializedFileWriter},
        },
    };

    /// A version in memory, in pieces of a fixed length.
    pub struct Mem<'a>(pub &'a [u8]);
    const PIECE: u64 = 1 << 16;
    impl Text for Mem<'_> {
        fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
            let stop = (at - at % PIECE + PIECE).min(end).min(self.0.len() as u64);
            Ok(self.0.get(at as usize..stop as usize).unwrap_or(&[]))
        }
        fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
            unreachable!()
        }
        fn piece(&self, at: u64) -> (Id, u64, u64) {
            let from = at - at % PIECE;
            let stop = (from + PIECE).min(self.0.len() as u64);
            let name = id(b'B', &self.0[from as usize..stop as usize]);
            (name, at - from, stop - at)
        }
    }
    pub fn with<R>(file: &[u8], f: impl FnOnce(&Footer<'_>) -> R) -> Option<R> {
        let (bytes, end) = load(file.len() as u64, &mut Mem(file)).unwrap()?;
        Some(f(&Footer::read(&bytes, end)?))
    }

    /// Values of one column in the order of the rows.
    #[derive(Clone)]
    pub enum Data {
        Bool(Vec<Option<bool>>),
        Short(Vec<Option<i32>>),
        Long(Vec<Option<i64>>),
        Old(Vec<Option<[u32; 3]>>),
        Single(Vec<Option<f32>>),
        Double(Vec<Option<f64>>),
        Bytes(Vec<Option<Vec<u8>>>),
        Fixed(Vec<Option<Vec<u8>>>, i32),
    }
    #[derive(Clone)]
    pub struct Column {
        pub name: &'static str,
        pub data: Data,
        /// Whether it is in a structure named `s`.
        pub nested: bool,
        logical: Option<LogicalType>,
        converted: ConvertedType,
        /// Scale and precision.
        digits: (i32, i32),
        required: bool,
        pub encoding: Option<Encoding>,
    }
    pub fn column(name: &'static str, data: Data) -> Column {
        Column {
            name,
            data,
            nested: false,
            logical: None,
            converted: ConvertedType::NONE,
            digits: (-1, -1),
            required: false,
            encoding: None,
        }
    }
    impl Column {
        pub fn of(mut self, logical: LogicalType) -> Self {
            self.logical = Some(logical);
            self
        }
        fn number(mut self, scale: i32) -> Self {
            self.digits = (scale, 4);
            self.of(LogicalType::decimal(scale, 4))
        }
        fn coded(mut self, encoding: Encoding) -> Self {
            self.encoding = Some(encoding);
            self
        }
        fn write(&self, to: &mut SerializedColumnWriter<'_>, rows: Range<usize>) {
            fn put<T: DataType, V: Clone>(
                to: &mut SerializedColumnWriter<'_>,
                values: &[Option<V>],
                required: bool,
                f: impl Fn(V) -> T::T,
            ) {
                let levels: Vec<i16> = values.iter().map(|v| v.is_some().into()).collect();
                let values: Vec<T::T> = values.iter().flatten().cloned().map(f).collect();
                let levels = (!required).then_some(&levels[..]);
                to.typed::<T>().write_batch(&values, levels, None).unwrap();
            }
            use parquet::data_type as t;
            let need = self.required;
            match &self.data {
                Data::Bool(v) => put::<t::BoolType, _>(to, &v[rows], need, |v| v),
                Data::Short(v) => put::<t::Int32Type, _>(to, &v[rows], need, |v| v),
                Data::Long(v) => put::<t::Int64Type, _>(to, &v[rows], need, |v| v),
                Data::Old(v) => put::<t::Int96Type, _>(to, &v[rows], need, |v| {
                    let mut old = Int96::new();
                    old.set_data(v[0], v[1], v[2]);
                    old
                }),
                Data::Single(v) => put::<t::FloatType, _>(to, &v[rows], need, |v| v),
                Data::Double(v) => put::<t::DoubleType, _>(to, &v[rows], need, |v| v),
                Data::Bytes(v) => put::<t::ByteArrayType, _>(to, &v[rows], need, ByteArray::from),
                Data::Fixed(v, _) => put::<t::FixedLenByteArrayType, _>(to, &v[rows], need, |v| {
                    ByteArray::from(v).into()
                }),
            }
        }
    }
    /// A file with row groups of these lengths and pages of a few hundred rows.
    pub fn file(columns: &[Column], groups: &[usize], second: bool) -> Vec<u8> {
        let fields = columns.iter().map(|c| {
            let (stored, length) = match &c.data {
                Data::Bool(_) => (Physical::BOOLEAN, -1),
                Data::Short(_) => (Physical::INT32, -1),
                Data::Long(_) => (Physical::INT64, -1),
                Data::Old(_) => (Physical::INT96, -1),
                Data::Single(_) => (Physical::FLOAT, -1),
                Data::Double(_) => (Physical::DOUBLE, -1),
                Data::Bytes(_) => (Physical::BYTE_ARRAY, -1),
                Data::Fixed(_, n) => (Physical::FIXED_LEN_BYTE_ARRAY, *n),
            };
            let field = Type::primitive_type_builder(c.name, stored)
                .with_length(length)
                .with_logical_type(c.logical.clone())
                .with_converted_type(c.converted)
                .with_scale(c.digits.0)
                .with_precision(c.digits.1)
                .with_repetition(match c.required {
                    true => Repetition::REQUIRED,
                    false => Repetition::OPTIONAL,
                });
            let field = Arc::new(field.build().unwrap());
            match c.nested {
                true => {
                    let group = Type::group_type_builder("s")
                        .with_repetition(Repetition::REQUIRED)
                        .with_fields(vec![field]);
                    Arc::new(group.build().unwrap())
                }
                false => field,
            }
        });
        let schema = Type::group_type_builder("r")
            .with_fields(fields.collect())
            .build()
            .unwrap();
        let mut say = WriterProperties::builder()
            .set_data_page_row_count_limit(300)
            .set_write_batch_size(100)
            .set_writer_version(match second {
                true => WriterVersion::PARQUET_2_0,
                false => WriterVersion::PARQUET_1_0,
            });
        for c in columns {
            if let Some(encoding) = c.encoding {
                let path = ColumnPath::new(vec![c.name.into()]);
                say = say
                    .set_column_dictionary_enabled(path.clone(), false)
                    .set_column_encoding(path, encoding)
            }
        }
        let mut out = Vec::new();
        let mut to =
            SerializedFileWriter::new(&mut out, Arc::new(schema), Arc::new(say.build())).unwrap();
        let mut from = 0;
        for rows in groups {
            let mut group = to.next_row_group().unwrap();
            for c in columns {
                let mut column = group.next_column().unwrap().unwrap();
                c.write(&mut column, from..from + rows);
                column.close().unwrap()
            }
            group.close().unwrap();
            from += rows
        }
        to.close().unwrap();
        out
    }
    pub fn some<V>(rows: usize, f: impl Fn(usize) -> V) -> Vec<Option<V>> {
        let null = |n: usize| n % 7 == 3 || n / 50 % 5 == 1;
        (0..rows).map(|n| (!null(n)).then(|| f(n))).collect()
    }
    pub fn word(n: usize) -> Vec<u8> {
        format!("{}word{}", "a".repeat(n % 5), n * n % 83)
            .repeat(n % 3)
            .into()
    }
    const ROWS: usize = 2000;
    /// Every type in every encoding that it can have.
    fn all() -> Vec<Column> {
        use Encoding as E;
        let long = |n: usize| (n as i64 - 900).pow(5) * 300;
        let fixed =
            |n: usize| (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).to_be_bytes()[..5].to_vec();
        let types: [(Data, &[Encoding]); 8] = [
            (Data::Bool(some(ROWS, |n| n % 3 == 0)), &[E::PLAIN, E::RLE]),
            (
                Data::Short(some(ROWS, |n| (n as i32 - 700) * 1_000_003)),
                &[E::PLAIN, E::DELTA_BINARY_PACKED, E::BYTE_STREAM_SPLIT],
            ),
            (
                Data::Long(some(ROWS, long)),
                &[E::PLAIN, E::DELTA_BINARY_PACKED, E::BYTE_STREAM_SPLIT],
            ),
            (
                Data::Old(some(ROWS, |n| [n as u32 * 1000, 7, 2_450_000 + n as u32])),
                &[E::PLAIN],
            ),
            (
                Data::Single(some(ROWS, |n| (n as f32).sqrt())),
                &[E::PLAIN, E::BYTE_STREAM_SPLIT],
            ),
            (
                Data::Double(some(ROWS, |n| (n as f64).ln())),
                &[E::PLAIN, E::BYTE_STREAM_SPLIT],
            ),
            (
                Data::Bytes(some(ROWS, word)),
                &[E::PLAIN, E::DELTA_LENGTH_BYTE_ARRAY, E::DELTA_BYTE_ARRAY],
            ),
            (
                Data::Fixed(some(ROWS, fixed), 5),
                &[E::PLAIN, E::DELTA_BYTE_ARRAY, E::BYTE_STREAM_SPLIT],
            ),
        ];
        let mut out = Vec::new();
        for (data, encodings) in types {
            let next = |out: &Vec<Column>| {
                let name: &'static str = format!("c{}", out.len()).leak();
                column(name, data.clone())
            };
            out.push(next(&out));
            for encoding in encodings {
                out.push(next(&out).coded(*encoding))
            }
        }
        out
    }
    fn cells(footer: &Footer<'_>) -> Vec<Cells> {
        let columns = 0..footer.columns.len();
        columns.map(|n| Cells::of(footer, n).unwrap()).collect()
    }
    /// Cells of a column as they should be.
    fn expected(c: &Column) -> Vec<Vec<u8>> {
        fn cell<V>(v: &[Option<V>], wide: usize, f: impl Fn(&V) -> Vec<u8>) -> Vec<Vec<u8>> {
            let one = |v: &V| [vec![1], f(v)].concat();
            v.iter()
                .map(|v| v.as_ref().map_or(vec![0; wide], one))
                .collect()
        }
        let hash = |v: &Vec<u8>| blake3::hash(v).as_bytes().to_vec();
        match &c.data {
            Data::Bool(v) => cell(v, 9, |v| u64::from(*v).to_le_bytes().into()),
            Data::Short(v) => cell(v, 9, |v| i64::from(*v).to_le_bytes().into()),
            Data::Long(v) => cell(v, 9, |v| v.to_le_bytes().into()),
            Data::Old(v) => cell(v, 33, |v| {
                let time = i128::from(v[1]) << 32 | i128::from(v[0]);
                let time = (i128::from(v[2]) - 2_440_588) * 86_400_000_000_000 + time;
                hash(&[&b"s"[..], &time.to_le_bytes()].concat())
            }),
            Data::Single(v) => cell(v, 9, |v| f64::from(*v).to_le_bytes().into()),
            Data::Double(v) => cell(v, 9, |v| v.to_le_bytes().into()),
            Data::Bytes(v) | Data::Fixed(v, _) => cell(v, 33, hash),
        }
    }

    #[test]
    fn every_type_and_encoding_is_read() {
        let columns = all();
        for (second, groups) in [(false, &[ROWS][..]), (true, &[700, 0, 1, 1299])] {
            let bytes = file(&columns, groups, second);
            let expected: Vec<_> = columns.iter().map(expected).collect();
            let row = |n: usize| -> Vec<u8> {
                expected.iter().flat_map(|c| c[n].iter().copied()).collect()
            };
            with(&bytes, |footer| {
                // Whether pages are kept makes no difference, nor does the order of reading.
                for most in [0, 5000, usize::MAX] {
                    let room = (most, LIMIT);
                    let mut rows = Rows::new(footer, Mem(&bytes), cells(footer), room);
                    assert_eq!(rows.width(), row(0).len());
                    let mut into = Vec::new();
                    for (from, to) in [(0, 2000), (0, 10), (5, 900), (1990, 2000), (301, 302)] {
                        rows.read(from as u64..to as u64, &mut into)
                            .unwrap()
                            .unwrap();
                        let expected: Vec<u8> = (from..to).flat_map(row).collect();
                        assert!(into == expected, "{from}..{to}");
                        assert!(rows.held <= most);
                    }
                    assert_eq!(rows.read(1999..2001, &mut into).unwrap(), Err(DAMAGED));
                }
            })
            .unwrap();
        }
    }
    #[test]
    fn values_are_written_for_a_person() {
        let units = |utc, unit| LogicalType::timestamp(utc, unit);
        let long = |v: i64| Data::Long(vec![Some(v), None]);
        let bytes = |v: &[u8]| Data::Bytes(vec![Some(v.into()), None]);
        let fixed = |v: &[u8]| Data::Fixed(vec![Some(v.into()), None], v.len() as i32);
        let short = |v: i32| Data::Short(vec![Some(v), None]);
        let mut old = column("", fixed(&[1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]));
        old.converted = ConvertedType::INTERVAL;
        let double = |v| Data::Double(vec![Some(v), None]);
        let single = Data::Single(vec![Some(0.1), None]);
        let exact = format!("{:.0}", 1e300);
        let cases = [
            (
                column("", Data::Bool(vec![Some(true), None])),
                "true",
                "true",
            ),
            (column("", short(-5)), "-5", "-5"),
            (
                column("", short(-1)).of(LogicalType::integer(32, false)),
                "4294967295",
                "4294967295",
            ),
            (
                column("", long(-1)).of(LogicalType::integer(64, false)),
                "18446744073709551615",
                "18446744073709551615",
            ),
            (
                column("", double(0.1)),
                "0.1",
                "0.1000000000000000055511151231257827021181583404541015625",
            ),
            (column("", single), "0.1", "0.100000001490116119384765625"),
            (column("", double(-0.0)), "-0", "0"),
            (column("", double(1e300)), "1e300", &exact),
            (column("", double(f64::NAN)), "NaN", "NaN"),
            (column("", short(-5)).number(2), "-0.05", "-0.05"),
            (column("", short(1500)).number(3), "1.500", "1.500"),
            (
                column("", fixed(&[0xff, 0xff, 0xfe, 0x0c])).number(2),
                "-5.00",
                "-5.00",
            ),
            (
                column("", short(-1)).of(LogicalType::Date),
                "1969-12-31",
                "1969-12-31",
            ),
            (
                column("", short(i32::MAX)).of(LogicalType::Date),
                "2147483647 days",
                "2147483647 days",
            ),
            (
                column("", long(1_500_000)).of(LogicalType::time(true, TimeUnit::MICROS)),
                "00:00:01.5",
                "00:00:01.5",
            ),
            (
                column("", long(-1)).of(units(false, TimeUnit::NANOS)),
                "1969-12-31 23:59:59.999999999",
                "1969-12-31 23:59:59.999999999",
            ),
            (
                column("", long(951_782_400_000)).of(units(true, TimeUnit::MILLIS)),
                "2000-02-29 00:00:00Z",
                "2000-02-29 00:00:00Z",
            ),
            (
                column("", Data::Old(vec![Some([1000, 0, 2_440_589]), None])),
                "1970-01-02 00:00:00.000001",
                "1970-01-02 00:00:00.000001",
            ),
            (
                column("", bytes(b"n\xe9\n")).of(LogicalType::String),
                "n\\xe9\\n",
                "\"n\\xe9\\n\"",
            ),
            (
                column("", fixed(&[0x12; 16])).of(LogicalType::Uuid),
                "12121212-1212-1212-1212-121212121212",
                "12121212-1212-1212-1212-121212121212",
            ),
            (
                column("", fixed(&[0, 0x3e])).of(LogicalType::Float16),
                "1.5",
                "1.5",
            ),
            (old, "1 months 2 days 3 ms", "1 months 2 days 3 ms"),
        ];
        for (column, plain, exact) in cases {
            let bytes = file(&[column], &[2], false);
            with(&bytes, |footer| {
                let room = (usize::MAX, LIMIT);
                let mut rows = Rows::new(footer, Mem(&bytes), cells(footer), room);
                let mut show = |row, exact| rows.show(row, 0, exact).unwrap().unwrap();
                assert_eq!(show(0, false).as_deref(), Some(plain));
                assert_eq!(show(1, false), None);
                assert_eq!(show(0, true).as_deref(), Some(exact));
            })
            .unwrap();
        }
    }
    /// The changed rows of the first columns of two files.
    fn differ(old: &[u8], new: &[u8]) -> Answer<(u64, Vec<Range<u64>>)> {
        with(old, |a| {
            with(new, |b| {
                let groups = 0..a.groups.len();
                compare((a, Mem(old), 0), (b, Mem(new), 0), groups, LIMIT)
                    .unwrap()
                    .map(|found| (found.changed, found.rows.rows))
            })
            .unwrap()
        })
        .unwrap()
    }
    #[test]
    fn equal_values_of_other_types_are_equal() {
        let one = |c: Column| file(&[c], &[1], false);
        let equal =
            |a: &Column, b: &Column| differ(&one(a.clone()), &one(b.clone())).unwrap().0 == 0;
        let short = |v| column("", Data::Short(vec![Some(v)]));
        let long = |v| column("", Data::Long(vec![Some(v)]));
        let double = |v| column("", Data::Double(vec![Some(v)]));
        let single = |v| column("", Data::Single(vec![Some(v)]));
        let bytes = |v: &[u8]| column("", Data::Bytes(vec![Some(v.into())]));
        let fixed = |v: &[u8]| column("", Data::Fixed(vec![Some(v.into())], v.len() as i32));
        let unsigned = |v| long(v).of(LogicalType::integer(64, false));
        let stamp = |v, unit| long(v).of(LogicalType::timestamp(false, unit));
        let old = |v| column("", Data::Old(vec![Some(v)]));
        let quiet = f64::from_bits(0xfff8_0000_0000_0001);
        for (a, b, same) in [
            (short(5), long(5), true),
            (short(5), long(6), false),
            (long(5), double(5.0), true),
            (long((1 << 53) + 1), double((1u64 << 53) as f64), false),
            (long(-1), unsigned(-1), false),
            (long(7), unsigned(7), true),
            (double(0.0), double(-0.0), true),
            (double(0.0), long(0), true),
            (double(-0.0), long(0), true),
            (double(f64::NAN), double(quiet), true),
            (double(f64::NAN), single(f32::NAN), true),
            (single(0.5), double(0.5), true),
            (single(0.1), double(0.1), false),
            (short(150).number(2), short(1500).number(3), true),
            (short(150).number(2), double(1.5), true),
            (short(10).number(2), double(0.1), false),
            (short(-300).number(2), long(-3), true),
            (short(-2).number(2), fixed(&[0xff, 0xfe]).number(2), true),
            (
                bytes(&[0xfe]).number(2),
                fixed(&[0xff, 0xff, 0xfe]).number(2),
                true,
            ),
            (
                bytes(&[0xff, 0x7e]).number(2),
                bytes(&[0x7e]).number(2),
                false,
            ),
            (bytes(b"5"), short(5), false),
            (bytes(b"ab"), bytes(b"ab").of(LogicalType::String), true),
            (bytes(b"ab"), fixed(b"ab"), true),
            (short(1).of(LogicalType::Date), short(1), false),
            (
                stamp(1, TimeUnit::MILLIS),
                stamp(1000, TimeUnit::MICROS),
                true,
            ),
            (
                stamp(1, TimeUnit::MILLIS),
                stamp(1, TimeUnit::MICROS),
                false,
            ),
            (
                stamp(i64::MAX, TimeUnit::MILLIS),
                stamp(i64::MAX, TimeUnit::NANOS),
                false,
            ),
            (
                stamp(1, TimeUnit::MILLIS),
                long(1).of(LogicalType::timestamp(true, TimeUnit::MILLIS)),
                true,
            ),
            (
                stamp(86_400_001, TimeUnit::MILLIS),
                old([1_000_000, 0, 2_440_589]),
                true,
            ),
            (old([0, 0, 0]), old([0, 0, 1]), false),
        ] {
            assert_eq!(equal(&a, &b), same);
            assert_eq!(equal(&b, &a), same);
        }
        // An empty text is no null.
        let null = column("", Data::Bytes(vec![None]));
        assert!(!equal(&bytes(b""), &null));
        assert!(!equal(&short(0), &column("", Data::Short(vec![None]))));
    }
    #[test]
    fn stored_in_another_way_or_changed() {
        for c in all() {
            let mut plain = c.clone();
            plain.encoding = Some(Encoding::PLAIN);
            let old = file(&[plain.clone()], &[1000, 1000], false);
            let new = file(std::slice::from_ref(&c), &[1000, 1000], true);
            assert_eq!(differ(&old, &new), Ok((0, vec![])));
            let mut c = c;
            match &mut c.data {
                Data::Bool(v) => (v[0], v[1], v[1500]) = (None, Some(true), None),
                Data::Short(v) => (v[0], v[1], v[1500]) = (None, Some(3), None),
                Data::Long(v) => (v[0], v[1], v[1500]) = (None, Some(3), None),
                Data::Old(v) => (v[0], v[1], v[1500]) = (None, Some([3; 3]), None),
                Data::Single(v) => (v[0], v[1], v[1500]) = (None, Some(3.0), None),
                Data::Double(v) => (v[0], v[1], v[1500]) = (None, Some(3.0), None),
                Data::Bytes(v) => (v[0], v[1], v[1500]) = (None, Some(b"3".into()), None),
                Data::Fixed(v, _) => {
                    (v[0], v[1], v[1500]) = (None, Some(b"threes"[..5].into()), None)
                }
            }
            let new = file(&[c], &[1000, 1000], true);
            assert_eq!(differ(&old, &new), Ok((3, vec![0..2, 1500..1501])));
        }
    }
    #[test]
    fn damaged_pages_never_panic() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize % n
        };
        let mut refused = 0;
        for second in [false, true] {
            for c in all() {
                let good = file(&[c], &[ROWS], second);
                let end = with(&good, |f| f.chunk(0, 0).at.end).unwrap() as usize;
                for _ in 0..40 {
                    let mut new = good.clone();
                    for _ in 0..=next(3) {
                        let at = 4 + next(end - 4);
                        new[at] = match next(3) {
                            0 => 0xff,
                            1 => new[at] ^ 1 << next(8),
                            _ => next(256) as u8,
                        }
                    }
                    refused += usize::from(differ(&good, &new).is_err())
                }
            }
        }
        assert!(refused > 100)
    }
    #[test]
    fn small_nested_values_share_one_buffer() {
        let mut part = column("x", Data::Long(vec![Some(1); 300]));
        part.nested = true;
        let bytes = file(&[part], &[300], false);
        with(&bytes, |footer| {
            let mut rows = Rows::new(footer, Mem(&bytes), cells(footer), (6000, LIMIT));
            let first = rows.show(0, 0, false).unwrap().unwrap();
            assert_eq!(first.as_deref(), Some(r#"{"x":1}"#));
            assert!(rows.batch(0).is_some());
            assert_eq!(rows.show(299, 0, false).unwrap().unwrap(), first);
        })
        .unwrap()
    }
    #[test]
    fn pages_cannot_ask_for_memory() {
        let mut c = column("", Data::Bytes(vec![Some(vec![])]));
        c.required = true;
        let c = with(&file(&[c], &[1], false), |footer| Cells::of(footer, 0));
        let c = c.unwrap().unwrap();
        let head = |values, encoding| Head {
            kind: 0,
            size: 100,
            stored: 100,
            values,
            encoding,
            second: None,
            rows: None,
            levels: (3, 3),
            packed: false,
        };
        // Blocks of 128 numbers in 4 parts, 2^31 - 1 numbers, all of them zero.
        let list = Bytes::from_static(&[0x80, 1, 4, 0xff, 0xff, 0xff, 0xff, 7, 0]);
        let most = i32::MAX as u64;
        assert_eq!(head(most, 6).check(&c, &list, false, LIMIT), Err(DAMAGED));
        let few = Bytes::from_static(&[0x80, 1, 4, 2, 0, 0, 0, 0, 0, 0]);
        assert_eq!(differences(&few), Some((2, 10)));
        assert_eq!(head(3, 6).check(&c, &few, false, LIMIT), Err(DAMAGED));
        assert_eq!(head(2, 6).check(&c, &few, false, LIMIT), Ok((STEP, None)));
        assert_eq!(head(2, 8).check(&c, &few, false, LIMIT), Err(DAMAGED));
        // A text of one byte, one that is longer by so many (doubled, and less one if
        // negative), and two bytes for both.
        for (longer, sound) in [(0, Ok((STEP, None))), (2, Err(DAMAGED)), (3, Err(DAMAGED))] {
            let texts = vec![0x80, 1, 4, 2, 2, longer, 0, 0, 0, 0, b'a', b'b'];
            let found = head(2, 6).check(&c, &texts.into(), false, LIMIT);
            assert_eq!(found, sound)
        }
        // Compressed zeros that go on for longer than the page.
        let zeros = vec![0; 1 << 20];
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        std::io::Write::write_all(&mut gzip, &zeros).unwrap();
        let mut zstd = vec![0; 1 << 20];
        let n = zstd_safe::compress(&mut zstd[..], &zeros, 1).unwrap();
        let brotli = vec![91, 255, 255, 15, 64, 2, 32, 30, 11, 36, 247, 254, 1];
        for (codec, bytes) in [
            (2, gzip.finish().unwrap()),
            (4, brotli),
            (6, zstd[..n].to_vec()),
        ] {
            let unpacked = |n| unpack(codec, &bytes, &mut vec![1; n], &mut None);
            assert_eq!(unpacked(1 << 20), Ok(()));
            assert_eq!(unpacked(1000), Err(DAMAGED));
            assert_eq!(unpacked((1 << 20) + 1), Err(DAMAGED));
            let mut trailing = bytes;
            trailing.push(0);
            assert_eq!(
                unpack(codec, &trailing, &mut vec![1; 1 << 20], &mut None),
                Err(DAMAGED)
            );
        }
        assert_eq!(unpack(3, &[], &mut [], &mut None), Err(PACKED));
    }
    /// Files of 60 rows in two row groups, written by pyarrow 21 with each compression.
    pub const PACKED_FILES: [(&str, &[u8]); 5] = [
        (
            "snappy",
            include_bytes!("../../tests/fixtures/parquet/snappy.parquet"),
        ),
        (
            "gzip",
            include_bytes!("../../tests/fixtures/parquet/gzip.parquet"),
        ),
        (
            "zstd",
            include_bytes!("../../tests/fixtures/parquet/zstd.parquet"),
        ),
        (
            "lz4",
            include_bytes!("../../tests/fixtures/parquet/lz4.parquet"),
        ),
        (
            "brotli",
            include_bytes!("../../tests/fixtures/parquet/brotli.parquet"),
        ),
    ];
    #[test]
    fn packed_files_are_read() {
        for (_, bytes) in PACKED_FILES {
            with(bytes, |footer| {
                let room = (usize::MAX, LIMIT);
                let mut rows = Rows::new(footer, Mem(bytes), cells(footer), room);
                for row in 0..60 {
                    let mut show = |column| rows.show(row, column, false).unwrap().unwrap();
                    let n = (row % 7 != 3).then(|| (row * row).to_string());
                    let s = || format!("{}{}", "word ".repeat(row as usize % 4), row % 9);
                    assert_eq!(show(0), n);
                    assert_eq!(show(1), (row % 5 != 1).then(s));
                }
            })
            .unwrap();
            for at in 4..bytes.len() - 8 {
                let mut new = bytes.to_vec();
                new[at] ^= 1 << (at % 8);
                if with(&new, |_| ()).is_some() {
                    let _ = say(bytes, &new, (1, 1 << 25));
                }
            }
        }
        // Two blocks of LZ4 as Hadoop stores them, each a run of plain bytes.
        let block = |s: &[u8]| {
            let n = s.len() as u8;
            [&[0, 0, 0, n, 0, 0, 0, n + 1, n << 4][..], s].concat()
        };
        let both = [block(b"one"), block(b"more")].concat();
        let mut out = [0; 7];
        assert_eq!(unpack(5, &both, &mut out, &mut None), Ok(()));
        assert_eq!(&out, b"onemore");
        assert_eq!(unpack(5, &both, &mut [0; 6], &mut None), Err(DAMAGED));
        assert_eq!(unpack(5, &both[..14], &mut out, &mut None), Err(DAMAGED));
        // The same without its frame.
        assert_eq!(unpack(5, &both[8..12], &mut out[..3], &mut None), Ok(()));
    }
    /// What `diff` says about two files.
    pub fn say(old: &[u8], new: &[u8], limits: (usize, usize)) -> String {
        let open = |which: bool| Ok(Mem(if which { new } else { old }));
        let sizes = (old.len() as u64, new.len() as u64);
        let room = (limits, 16 << 20);
        let (_, line, below) = crate::report::tests::told(20, 100, |report| {
            describe(sizes, &open, room, report).unwrap()
        });
        format!("{line}\n{below}")
    }
    #[test]
    fn a_panic_of_the_crate_is_only_a_reason() {
        assert_eq!(
            guarded(|| -> Decoded<()> { panic!("not shown") }),
            Err(DAMAGED)
        );
        assert!(!crate::table::INSIDE.get());
        assert_eq!(guarded(|| Ok(1)), Ok(1));
    }
    #[test]
    fn stretches_stay_few() {
        let mut found = Stretches::default();
        let last = 10 * STRETCHES as u64;
        (0..=last).step_by(3).for_each(|n| found.push(n..n + 1));
        assert!(found.rows.len() <= STRETCHES);
        assert_eq!(found.rows[0].start, 0);
        assert!(found.rows.last().unwrap().contains(&(last / 3 * 3)));
        assert!(found.rows.is_sorted_by(|a, b| a.end < b.start));
        let stretches = |rows: &[Range<u64>]| Stretches {
            rows: rows.into(),
            gap: 0,
        };
        let both = stretches(&[1..3, 9..10]).join(stretches(&[2..5, 7..8]));
        assert_eq!(both.rows, [1..5, 7..8, 9..10]);
    }

    /// Reads the files that DVN_PARQUET lists, a line each: the path, and for each column
    /// the checksum of its cells as another program sees them, with a - in front if they may
    /// be refused, or - alone for a list. Prints counts only.
    #[test]
    #[ignore = "needs a list of files"]
    fn survey() {
        let list = std::env::var("DVN_PARQUET").expect("DVN_PARQUET names a list");
        let threads: usize = std::env::var("DVN_THREADS").map_or(1, |n| n.parse().unwrap());
        let (mut files, mut good, mut refused, mut wrong) = (0, 0, 0, 0);
        let (mut cells, mut bytes, mut unpacked) = (0u64, 0u64, 0u64);
        let mut time = std::time::Duration::ZERO;
        for (number, line) in std::fs::read_to_string(list).unwrap().lines().enumerate() {
            let mut parts = line.split('|');
            let file = std::fs::read(parts.next().unwrap()).unwrap();
            let sums: Vec<&str> = parts.collect();
            files += 1;
            let known = with(&file, |footer| {
                assert_eq!(footer.columns.len(), sums.len());
                for (n, sum) in sums.iter().enumerate() {
                    let c = match Cells::of(footer, n) {
                        Ok(c) => c,
                        Err(_) => {
                            assert_eq!(*sum, "-", "file {number}, column {n}");
                            refused += 1;
                            continue;
                        }
                    };
                    let (unsure, kind) = (sum.starts_with('-'), c.kind);
                    let room = (usize::MAX, LIMIT);
                    let mut rows = Rows::new(footer, Mem(&file), vec![c], room);
                    let mut crc = flate2::Crc::new();
                    let mut row = 0;
                    let mut values = Values::new(rows.columns[0].stored);
                    let mut failed = false;
                    while row < footer.rows && !failed {
                        match rows.next(0, row, STEP, &mut values).unwrap() {
                            Err(_) => failed = true,
                            Ok(count) => {
                                let mut out = vec![vec![0]; count];
                                values.each(&rows.levels, |n, raw| {
                                    out[n] = vec![1];
                                    match kind {
                                        Kind::OldStamp => {
                                            out[n].extend((raw.time(kind) as i64).to_le_bytes())
                                        }
                                        Kind::Decimal { long: true, .. } => {
                                            out[n].extend(minimal(raw.bytes()))
                                        }
                                        _ if kind.wide() => out[n].extend(raw.bytes()),
                                        _ => out[n].extend(raw.short(kind)),
                                    }
                                });
                                for cell in out {
                                    crc.update(&(cell.len() as u32).to_le_bytes());
                                    crc.update(&cell)
                                }
                                row += count as u64
                            }
                        }
                    }
                    match failed {
                        true if unsure => refused += 1,
                        false if sum.trim_start_matches('-') == crc.sum().to_string() => good += 1,
                        _ => {
                            wrong += 1;
                            println!("file {number}, column {n}: failed {failed}, {kind:?}")
                        }
                    }
                }
                // The speed of what the comparison does, with a worker for each row group.
                let start = std::time::Instant::now();
                let next = std::sync::atomic::AtomicUsize::new(0);
                let done = std::sync::atomic::AtomicU64::new(0);
                std::thread::scope(|scope| {
                    for _ in 0..threads {
                        scope.spawn(|| {
                            let columns: Vec<Cells> = (0..footer.columns.len())
                                .filter(|&n| !sums[n].starts_with('-'))
                                .map(|n| Cells::of(footer, n).unwrap())
                                .collect();
                            let room = (32 << 20, LIMIT);
                            let mut rows = Rows::new(footer, Mem(&file), columns, room);
                            let most = (8 << 20) / rows.width().max(1) as u64;
                            let mut into = Vec::new();
                            loop {
                                let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                if n >= footer.groups.len() {
                                    break;
                                }
                                let (mut row, end) = (rows.starts[n], rows.starts[n + 1]);
                                while row < end {
                                    let to = end.min(row + most.min(WINDOW));
                                    rows.read(row..to, &mut into).unwrap().unwrap();
                                    done.fetch_add(
                                        into.len() as u64,
                                        std::sync::atomic::Ordering::Relaxed,
                                    );
                                    row = to
                                }
                            }
                        });
                    }
                });
                time += start.elapsed();
                unpacked += done.into_inner();
                bytes += file.len() as u64;
                cells += footer.rows * footer.columns.len() as u64
            });
            assert!(known.is_some(), "file {number}")
        }
        println!("{files} files, {good} columns equal, {refused} refused, {wrong} wrong");
        println!("{cells} cells, {bytes} bytes stored, {unpacked} bytes of cells, {time:?}");
        assert_eq!(wrong, 0)
    }
}
