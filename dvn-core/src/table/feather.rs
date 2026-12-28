//! The rows of Feather files, for `diff` and `show`.
//!
//! A Feather file of version 2 is an Arrow file: batches of rows, each with its columns one
//! after another, and at the end a list of where the batches are. The Arrow crates unpack a
//! batch and check it. What they are not asked is how much a file may claim: before a batch
//! is unpacked, the sizes that it declares are held against the memory that dvn may use and
//! against the number of its rows.
//!
//! The walker gets rows of cells of a fixed width: a number, a moment, or a text if it is
//! short and else its digest. A long text is read from its batch when it is shown.
use super::{
    contained,
    diff::{self, Answer, Number, Plan, Rows, Value},
    layout::{COLUMNS, Column, Format, Kind as Shown, plain},
    parquet_rows::{NULL, clock, day_of},
    r_stream::{Step, Stop, answer},
};
use crate::{
    Result,
    report::Report,
    rows::{self, Text, group},
};
use arrow_array::{Array, RecordBatch, cast::AsArray, types};
use arrow_buffer::Buffer;
use arrow_ipc::{Block, MessageHeader, reader::FileDecoder};
use arrow_schema::{DataType, TimeUnit};
use std::{collections::BTreeSet, ops::Range, sync::Arc};

const DAMAGED: &str = "the file is damaged, or written in a way that dvn does not know";
const CUT: &str = "the file ends too early";
const LARGE: &str = "a batch of its rows needs more memory than dvn may use";
const LONG: &str = "its list of batches or its columns are more than dvn reads";
const FOREIGN: &str = "it was written on a machine that orders bytes the other way";
const MAGIC: &[u8] = b"ARROW1";

/// Whether a file starts as an Arrow file does.
pub(crate) fn starts(head: &[u8]) -> bool {
    head.starts_with(b"ARROW1\0\0")
}
/// The most bytes of the list at the end of a file, and of what describes one batch.
const MOST: u64 = 64 << 20;

/// What a column holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Bool,
    Number,
    /// A number with a fixed count of decimal places, kept as its digits.
    Decimal,
    Date,
    /// A moment, and whether it is one of a time zone.
    Stamp(bool),
    Time,
    Text,
    /// Lists, structures and maps, kept as JSON text.
    Nested,
    Other,
}
impl Kind {
    fn of(kind: &DataType) -> Self {
        use DataType::*;
        match kind {
            Boolean => Self::Bool,
            Null | Int8 | Int16 | Int32 | Int64 | UInt8 | UInt16 | UInt32 | UInt64 => Self::Number,
            Float16 | Float32 | Float64 | Duration(_) => Self::Number,
            Decimal32(..) | Decimal64(..) | Decimal128(..) | Decimal256(..) => Self::Decimal,
            Date32 | Date64 => Self::Date,
            Timestamp(_, zone) => Self::Stamp(zone.is_some()),
            Time32(_) | Time64(_) => Self::Time,
            Utf8 | LargeUtf8 | Utf8View => Self::Text,
            Binary | LargeBinary | BinaryView | FixedSizeBinary(_) => Self::Text,
            Dictionary(_, values) if !values.is_nested() => Self::of(values),
            List(field) | LargeList(field) | FixedSizeList(field, _) | Map(field, _)
                if Self::member(field.data_type()) =>
            {
                Self::Nested
            }
            Struct(fields) if fields.iter().all(|field| Self::member(field.data_type())) => {
                Self::Nested
            }
            _ => Self::Other,
        }
    }
    fn member(kind: &DataType) -> bool {
        !matches!(kind, DataType::Dictionary(..)) && Self::of(kind) != Self::Other
    }
    /// Bytes of its cells.
    fn width(self) -> usize {
        match self {
            Self::Other => 0,
            Self::Stamp(_) => STAMP,
            Self::Text | Self::Decimal | Self::Nested => TEXTUAL,
            _ => NUMBER,
        }
    }
    fn holds(self) -> &'static str {
        match self {
            Self::Bool => "boolean",
            Self::Number | Self::Decimal => "number",
            Self::Date => "date",
            Self::Stamp(_) => "datetime",
            Self::Time => "time",
            Self::Text => "text",
            Self::Nested | Self::Other => "nested",
        }
    }
}

/// A cell of a number: what it is, and 8 bytes.
const NUMBER: usize = 9;
const REAL: u8 = 0;
const MISSING: u8 = 1;
const LONG_INT: u8 = 2;
const BIG: u8 = 3;
/// A cell of a moment: whether it is there, its seconds and their billionths.
const STAMP: usize = 13;
/// A cell of a text: its length and the text, if that is short. Else a mark, the start of
/// its digest and its length.
const TEXTUAL: usize = 25;
const INLINE: usize = TEXTUAL - 1;
const NO_TEXT: u8 = 0xfe;
const ELSEWHERE: u8 = 0xff;
/// Whole numbers up to here are doubles as well, and are kept as such, so that a column of
/// integers equals one of doubles where their values do.
const EXACT: u128 = 1 << 53;

/// A value of a file.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Item<'a> {
    Missing,
    Real(f64),
    Long(i64),
    Big(u64),
    /// Seconds from 1970 and billionths of one.
    Stamp(i64, u32),
    Text(&'a [u8]),
    /// A text that has to be read from the file.
    Elsewhere,
}
impl Item<'_> {
    fn whole(v: i128) -> Self {
        match (i64::try_from(v), u64::try_from(v)) {
            _ if v.unsigned_abs() <= EXACT => Self::Real(v as f64),
            (Ok(v), _) => Self::Long(v),
            (_, Ok(v)) => Self::Big(v),
            _ => Self::Missing,
        }
    }
    /// A count of parts of a second, `per` of which make one.
    fn stamp(v: i64, per: i64) -> Self {
        let part = v.rem_euclid(per) * (1_000_000_000 / per);
        Self::Stamp(v.div_euclid(per), part as u32)
    }
    // The bytes of a cell use one spelling for both zeros, and one
    // for all NaNs. A direct search of an Arrow batch must agree.
    fn canonical(self) -> Self {
        match self {
            Self::Real(0.0) => Self::Real(0.0),
            Self::Real(v) if v.is_nan() => Self::Real(f64::NAN),
            other => other,
        }
    }
    fn matches(self, field: &super::lookup::Field<'_>, kind: Kind, single: bool) -> bool {
        let item = self.canonical();
        match item {
            Self::Text(bytes) => return bytes == field.text,
            Self::Long(v) => return Some(i128::from(v)) == field.integer,
            Self::Big(v) => return Some(i128::from(v)) == field.integer,
            Self::Real(v) if kind == Kind::Number && !single => {
                if let Some(hit) = field.whole(v) {
                    return hit;
                }
            }
            _ => {}
        }
        written(kind, item, false, single).is_some_and(|s| s.as_bytes() == field.text)
    }
    /// Write it into a cell of zeros. The width of the cell says what the column holds.
    fn put(self, cell: &mut [u8]) {
        let eight = |cell: &mut [u8], tag: u8, bytes: [u8; 8]| {
            cell[0] = tag;
            cell[1..9].copy_from_slice(&bytes)
        };
        match (cell.len(), self.canonical()) {
            (NUMBER, Self::Real(v)) => eight(cell, REAL, v.to_le_bytes()),
            (NUMBER, Self::Long(v)) => eight(cell, LONG_INT, v.to_le_bytes()),
            (NUMBER, Self::Big(v)) => eight(cell, BIG, v.to_le_bytes()),
            (STAMP, Self::Stamp(seconds, part)) => {
                eight(cell, REAL, seconds.to_le_bytes());
                cell[9..].copy_from_slice(&part.to_le_bytes())
            }
            (TEXTUAL, Self::Text(text)) if text.len() <= INLINE => {
                cell[0] = text.len() as u8;
                cell[1..=text.len()].copy_from_slice(text)
            }
            (TEXTUAL, Self::Text(text)) => {
                cell[0] = ELSEWHERE;
                cell[1..17].copy_from_slice(&blake3::hash(text).as_bytes()[..16]);
                cell[17..].copy_from_slice(&(text.len() as u64).to_le_bytes())
            }
            (TEXTUAL, _) => cell[0] = NO_TEXT,
            (0, _) => {}
            _ => cell[0] = MISSING,
        }
    }
    /// What a cell holds.
    fn read(cell: &[u8]) -> Item<'_> {
        let eight = |cell: &[u8]| cell[1..].first_chunk().copied().unwrap_or_default();
        match (cell.len(), cell.first()) {
            (NUMBER, Some(&REAL)) => Item::Real(f64::from_le_bytes(eight(cell))),
            (NUMBER, Some(&LONG_INT)) => Item::Long(i64::from_le_bytes(eight(cell))),
            (NUMBER, Some(&BIG)) => Item::Big(u64::from_le_bytes(eight(cell))),
            (STAMP, Some(&REAL)) => {
                let part = cell[9..].first_chunk().copied().unwrap_or_default();
                Item::Stamp(i64::from_le_bytes(eight(cell)), u32::from_le_bytes(part))
            }
            (TEXTUAL, Some(&n)) if usize::from(n) <= INLINE => Item::Text(&cell[1..=n.into()]),
            (TEXTUAL, Some(&ELSEWHERE)) => Item::Elsewhere,
            _ => Item::Missing,
        }
    }
    fn own(self) -> Own {
        match self {
            Self::Text(text) => Own::Text(text.to_vec()),
            Self::Missing | Self::Elsewhere => Own::Is(Item::Missing),
            Self::Real(v) => Own::Is(Item::Real(v)),
            Self::Long(v) => Own::Is(Item::Long(v)),
            Self::Big(v) => Own::Is(Item::Big(v)),
            Self::Stamp(seconds, part) => Own::Is(Item::Stamp(seconds, part)),
        }
    }
}
/// A value that is kept.
#[derive(Clone)]
enum Own {
    Is(Item<'static>),
    Text(Vec<u8>),
}
impl Own {
    fn item(&self) -> Item<'_> {
        match self {
            Self::Is(item) => *item,
            Self::Text(text) => Item::Text(text),
        }
    }
}

/// Give the values of these rows of a column, in order.
fn each(array: &dyn Array, rows: Range<usize>, f: &mut dyn FnMut(Item<'_>)) -> bool {
    use DataType::*;
    macro_rules! values {
        ($array:expr, |$v:ident| $item:expr) => {{
            let array = $array;
            for i in rows {
                match array.is_null(i) {
                    true => f(Item::Missing),
                    false => {
                        let $v = array.value(i);
                        f($item)
                    }
                }
            }
        }};
    }
    macro_rules! whole {
        ($kind:ty) => {
            values!(array.as_primitive::<$kind>(), |v| Item::whole(v.into()))
        };
    }
    macro_rules! digits {
        ($kind:ty) => {{
            let array = array.as_primitive::<$kind>();
            for i in rows {
                match array.is_null(i) {
                    true => f(Item::Missing),
                    false => f(Item::Text(array.value_as_string(i).as_bytes())),
                }
            }
        }};
    }
    const DAY: f64 = 86_400_000.0;
    match array.data_type() {
        Null => rows.for_each(|_| f(Item::Missing)),
        Boolean => values!(array.as_boolean(), |v| Item::Real(u8::from(v).into())),
        Int8 => whole!(types::Int8Type),
        Int16 => whole!(types::Int16Type),
        Int32 => whole!(types::Int32Type),
        Int64 => whole!(types::Int64Type),
        UInt8 => whole!(types::UInt8Type),
        UInt16 => whole!(types::UInt16Type),
        UInt32 => whole!(types::UInt32Type),
        UInt64 => whole!(types::UInt64Type),
        Float16 => values!(array.as_primitive::<types::Float16Type>(), |v| Item::Real(
            v.into()
        )),
        Float32 => values!(array.as_primitive::<types::Float32Type>(), |v| Item::Real(
            v.into()
        )),
        Float64 => values!(array.as_primitive::<types::Float64Type>(), |v| Item::Real(
            v
        )),
        Duration(TimeUnit::Second) => whole!(types::DurationSecondType),
        Duration(TimeUnit::Millisecond) => whole!(types::DurationMillisecondType),
        Duration(TimeUnit::Microsecond) => whole!(types::DurationMicrosecondType),
        Duration(TimeUnit::Nanosecond) => whole!(types::DurationNanosecondType),
        Decimal32(..) => digits!(types::Decimal32Type),
        Decimal64(..) => digits!(types::Decimal64Type),
        Decimal128(..) => digits!(types::Decimal128Type),
        Decimal256(..) => digits!(types::Decimal256Type),
        Date32 => whole!(types::Date32Type),
        // Milliseconds, which are whole days if the writer kept to the rule.
        Date64 => values!(array.as_primitive::<types::Date64Type>(), |v| Item::Real(
            v as f64 / DAY
        )),
        Timestamp(TimeUnit::Second, _) => {
            values!(array.as_primitive::<types::TimestampSecondType>(), |v| {
                Item::stamp(v, 1)
            })
        }
        Timestamp(TimeUnit::Millisecond, _) => {
            values!(
                array.as_primitive::<types::TimestampMillisecondType>(),
                |v| Item::stamp(v, 1000)
            )
        }
        Timestamp(TimeUnit::Microsecond, _) => {
            values!(
                array.as_primitive::<types::TimestampMicrosecondType>(),
                |v| Item::stamp(v, 1_000_000)
            )
        }
        Timestamp(TimeUnit::Nanosecond, _) => {
            values!(
                array.as_primitive::<types::TimestampNanosecondType>(),
                |v| Item::stamp(v, 1_000_000_000)
            )
        }
        // A time of the day, in billionths of a second.
        Time32(TimeUnit::Second) => {
            values!(array.as_primitive::<types::Time32SecondType>(), |v| {
                Item::whole(i128::from(v) * 1_000_000_000)
            })
        }
        Time32(_) => values!(array.as_primitive::<types::Time32MillisecondType>(), |v| {
            Item::whole(i128::from(v) * 1_000_000)
        }),
        Time64(TimeUnit::Nanosecond) => {
            values!(array.as_primitive::<types::Time64NanosecondType>(), |v| {
                Item::whole(v.into())
            })
        }
        Time64(_) => values!(array.as_primitive::<types::Time64MicrosecondType>(), |v| {
            Item::whole(i128::from(v) * 1000)
        }),
        Utf8 => values!(array.as_string::<i32>(), |v| Item::Text(v.as_bytes())),
        LargeUtf8 => values!(array.as_string::<i64>(), |v| Item::Text(v.as_bytes())),
        Utf8View => values!(array.as_string_view(), |v| Item::Text(v.as_bytes())),
        Binary => values!(array.as_binary::<i32>(), |v| Item::Text(v)),
        LargeBinary => values!(array.as_binary::<i64>(), |v| Item::Text(v)),
        BinaryView => values!(array.as_binary_view(), |v| Item::Text(v)),
        FixedSizeBinary(_) => values!(array.as_fixed_size_binary(), |v| Item::Text(v)),
        List(_) | LargeList(_) | FixedSizeList(..) | Struct(_) | Map(..) => {
            let mut text = String::new();
            for i in rows {
                if array.is_null(i) {
                    f(Item::Missing)
                } else {
                    text.clear();
                    if nested(array, i, &mut text).is_none() {
                        return false;
                    }
                    f(Item::Text(text.as_bytes()))
                }
            }
        }
        Dictionary(..) => {
            let coded = array.as_any_dictionary();
            let values = coded.values();
            let mut known = Vec::with_capacity(values.len());
            if !each(values.as_ref(), 0..values.len(), &mut |item| {
                known.push(item.own())
            }) {
                return false;
            }
            let (keys, places) = (coded.keys(), coded.normalized_keys());
            for i in rows {
                let value = known.get(places[i]).filter(|_| !keys.is_null(i));
                f(value.map_or(Item::Missing, Own::item))
            }
        }
        _ => return false,
    }
    true
}

/// A map is a list of pairs. Making an object of it would lose repeated keys,
/// non-text keys and the order of the entries.
fn nested(array: &dyn Array, i: usize, out: &mut String) -> Option<()> {
    use crate::json::{push_bytes, push_quoted};
    use DataType::*;
    const MOST: usize = 16 << 20;
    if out.len() >= MOST {
        return None;
    }
    // An array of type Null has no validity bitmap.
    if *array.data_type() == Null || array.is_null(i) {
        out.push_str("null");
        return Some(());
    }
    let comma = |out: &mut String, n| {
        if n != 0 {
            out.push(',')
        }
    };
    match array.data_type() {
        Struct(fields) => {
            let values = array.as_struct();
            out.push('{');
            for (n, field) in fields.iter().enumerate() {
                comma(out, n);
                push_quoted(out, field.name());
                out.push(':');
                nested(values.column(n).as_ref(), i, out)?;
            }
            out.push('}')
        }
        Map(..) => {
            let entries = array.as_map().value(i);
            out.push('[');
            for n in 0..entries.len() {
                comma(out, n);
                out.push('[');
                nested(entries.column(0).as_ref(), n, out)?;
                out.push(',');
                nested(entries.column(1).as_ref(), n, out)?;
                out.push(']')
            }
            out.push(']')
        }
        List(_) | LargeList(_) | FixedSizeList(..) => {
            let values = match array.data_type() {
                List(_) => array.as_list::<i32>().value(i),
                LargeList(_) => array.as_list::<i64>().value(i),
                _ => array.as_fixed_size_list().value(i),
            };
            out.push('[');
            for n in 0..values.len() {
                comma(out, n);
                nested(values.as_ref(), n, out)?;
            }
            out.push(']')
        }
        data => {
            let kind = Kind::of(data);
            let mut value = None;
            each(array, i..i + 1, &mut |item| {
                value = match item {
                    Item::Text(text) if kind == Kind::Decimal => std::str::from_utf8(text)
                        .ok()
                        .map(|text| out.push_str(text)),
                    Item::Text(text) if text.len() <= MOST => {
                        push_bytes(out, text);
                        Some(())
                    }
                    item => written(kind, item, false, false).map(|text| match kind {
                        Kind::Bool => out.push_str(&text),
                        Kind::Number if !matches!(item, Item::Real(v) if !v.is_finite()) => {
                            out.push_str(&text)
                        }
                        _ => push_quoted(out, &text),
                    }),
                }
            });
            value?;
        }
    }
    (out.len() <= MOST).then_some(())
}

/// A number, a date or a time as text. None for a text and for what is missing.
/// `single` says that a number is held in 32 bits, and is written as such: 0.1 and not
/// the many digits that tell it from its neighbours of 64 bits.
fn written(kind: Kind, item: Item<'_>, exact: bool, single: bool) -> Option<String> {
    let number = |v: f64| match v {
        v if v.is_nan() => "NaN".into(),
        f64::INFINITY => "inf".into(),
        f64::NEG_INFINITY => "-inf".into(),
        v if single => plain(v as f32, v),
        v => plain(v, v),
    };
    Some(match (kind, item) {
        (_, Item::Long(v)) => v.to_string(),
        (_, Item::Big(v)) => v.to_string(),
        (Kind::Stamp(zone), Item::Stamp(seconds, part)) => {
            let day = day_of(seconds.div_euclid(86_400).into());
            let time = i128::from(seconds.rem_euclid(86_400)) * 1_000_000_000 + i128::from(part);
            match (day, zone) {
                (Some(day), true) if !exact => format!("{day} {}Z", clock(time)),
                (Some(day), false) if !exact => format!("{day} {}", clock(time)),
                // Seconds from 1970, for a year that has no four digits.
                _ if part == 0 => seconds.to_string(),
                // The seconds are rounded down, so before 1970 the rest counts back
                // from the next one: -1.5 is held as -2 and half a second.
                _ if seconds < 0 => {
                    format!("-{}.{:09}", -(seconds + 1), 1_000_000_000 - part)
                }
                _ => format!("{seconds}.{part:09}"),
            }
        }
        (_, Item::Real(v)) if exact => number(v),
        (Kind::Bool, Item::Real(v)) => (v != 0.0).to_string(),
        (Kind::Date, Item::Real(v)) if v.fract() == 0.0 && v.abs() < 1e9 => {
            day_of(v as i128).unwrap_or_else(|| number(v))
        }
        (Kind::Time, Item::Real(v)) if v.fract() == 0.0 && v >= 0.0 => clock(v as i128),
        (_, Item::Real(v)) => number(v),
        _ => return None,
    })
}

/// A column of a file.
struct Field {
    kind: Kind,
    /// What Arrow calls its type.
    says: String,
}
/// A batch: where it is, the rows of the file before it, and its rows.
struct Part {
    block: Block,
    first: u64,
    rows: u64,
}
/// The batch that was unpacked last for some purpose.
type Held = Option<(usize, RecordBatch)>;
/// One version for the walker.
struct Side<T> {
    text: T,
    size: u64,
    /// The most bytes that a batch may unpack to.
    room: usize,
    decoder: Option<FileDecoder>,
    /// Original column numbers in the batches we ask Arrow to decode.
    projection: Vec<usize>,
    fields: Vec<Field>,
    columns: Vec<Column>,
    width: usize,
    parts: Vec<Part>,
    rows: u64,
    /// For the rows that are compared, and for the values that are shown.
    held: Held,
    seen: Held,
    /// Why rows could not be read.
    why: Option<&'static str>,
    /// Columns that could not be read where they were shown, with the reason.
    unread: BTreeSet<(usize, &'static str)>,
    /// What to say below the table, apart from what follows from the number of rows. Only
    /// the new version says it.
    notes: Option<Vec<String>>,
    /// Whether all columns of both versions are compared, in their order.
    plain: bool,
}
/// These bytes of a file. They must be there.
fn bytes<T: Text>(text: &mut T, mut at: u64, len: u64, size: u64) -> Step<Vec<u8>> {
    let end = at.checked_add(len).filter(|&end| end <= size);
    let end = end.ok_or(Stop::Why(CUT))?;
    let mut bytes = Vec::with_capacity(len as usize);
    while at < end {
        let part = text.after(at, end)?;
        if part.is_empty() {
            return Err(Stop::Why(CUT));
        }
        let part = &part[..part.len().min((end - at) as usize)];
        bytes.extend_from_slice(part);
        at += part.len() as u64
    }
    Ok(bytes)
}
/// What describes a batch, from the bytes that start with it.
fn message(start: &[u8], len: usize) -> Step<arrow_ipc::Message<'_>> {
    let described = start.get(..len).ok_or(Stop::Why(DAMAGED))?;
    // Files of before 2020 have no mark in front of the length.
    let at = if described.starts_with(&[0xff; 4]) {
        8
    } else {
        4
    };
    let described = described.get(at..).ok_or(Stop::Why(DAMAGED))?;
    arrow_ipc::root_as_message(described).map_err(|_| Stop::Why(DAMAGED))
}
/// The rows of a batch, or the values of a dictionary.
fn batch<'a>(message: &arrow_ipc::Message<'a>) -> Step<arrow_ipc::RecordBatch<'a>> {
    let batch = match message.header_type() {
        MessageHeader::RecordBatch => message.header_as_record_batch(),
        MessageHeader::DictionaryBatch => {
            let coded = message.header_as_dictionary_batch();
            coded.and_then(|coded| coded.data())
        }
        _ => None,
    };
    batch.ok_or(Stop::Why(DAMAGED))
}
/// See that a batch claims no more than it can hold: bytes that fit into `room`, and no
/// more rows than these bytes have bits. Returns its rows.
fn bounded(block: &[u8], described: usize, room: usize) -> Step<u64> {
    let message = message(block, described)?;
    let batch = batch(&message)?;
    let body = &block[described..];
    let packed = batch.compression().is_some();
    let mut all = 0u64;
    for buffer in batch.buffers().into_iter().flatten() {
        let at = usize::try_from(buffer.offset()).ok();
        let len = usize::try_from(buffer.length()).ok();
        let part = at
            .zip(len)
            .and_then(|(at, len)| body.get(at..at.checked_add(len)?));
        let part = part.ok_or(Stop::Why(DAMAGED))?;
        let unpacked = match part.first_chunk().filter(|_| packed) {
            None => part.len() as u64,
            // Packed bytes say how many they were. Others say -1.
            Some(said) => match i64::from_le_bytes(*said) {
                -1 => part.len() as u64 - 8,
                said => u64::try_from(said).map_err(|_| Stop::Why(DAMAGED))?,
            },
        };
        all = all.checked_add(unpacked).ok_or(Stop::Why(DAMAGED))?
    }
    if all > room as u64 {
        return Err(Stop::Why(LARGE));
    }
    let rows = u64::try_from(batch.length()).map_err(|_| Stop::Why(DAMAGED))?;
    match rows > all.saturating_mul(8) {
        true => Err(Stop::Why(DAMAGED)),
        false => Ok(rows),
    }
}
impl<T: Text> Side<T> {
    /// `room` is the memory for this version.
    fn open(size: u64, mut text: T, room: usize) -> Step<Self> {
        // A batch is held as it is in the file and as it is unpacked, twice.
        let room = room / 4;
        let end = size.checked_sub(10).filter(|&end| end >= 8);
        let end = end.ok_or(Stop::Why(CUT))?;
        let tail = bytes(&mut text, end, 10, size)?;
        if !tail.ends_with(MAGIC) {
            return Err(Stop::Why(CUT));
        }
        let len = tail
            .first_chunk()
            .map_or(-1, |len| i32::from_le_bytes(*len));
        let len = u64::try_from(len).map_err(|_| Stop::Why(DAMAGED))?;
        let start = end.checked_sub(len).filter(|&start| start >= 8);
        let start = start.ok_or(Stop::Why(DAMAGED))?;
        if len > MOST {
            return Err(Stop::Why(LONG));
        }
        let footer = bytes(&mut text, start, len, size)?;
        let footer = arrow_ipc::root_as_footer(&footer).map_err(|_| Stop::Why(DAMAGED))?;
        let schema = footer.schema().ok_or(Stop::Why(DAMAGED))?;
        if schema.endianness() != arrow_ipc::Endianness::Little || cfg!(target_endian = "big") {
            return Err(Stop::Why(FOREIGN));
        }
        let schema = contained(|| arrow_ipc::convert::try_fb_to_schema(schema));
        let schema = match schema {
            Some(Ok(schema)) => Arc::new(schema),
            _ => return Err(Stop::Why(DAMAGED)),
        };
        if schema.fields().is_empty() {
            return Err(Stop::Why("the file has no columns"));
        }
        if schema.fields().len() > COLUMNS {
            return Err(Stop::Why(LONG));
        }
        let (mut fields, mut columns, mut width) = (Vec::new(), Vec::new(), 0);
        for field in schema.fields() {
            let kind = Kind::of(field.data_type());
            columns.push(Column {
                name: rows::spelled(field.name().as_bytes()),
                start: width as u32,
                width: kind.width() as u32,
                kind: match kind {
                    Kind::Other => Shown::Other,
                    _ => Shown::Decoded,
                },
            });
            width += kind.width();
            fields.push(Field {
                kind,
                says: field.data_type().to_string(),
            })
        }
        // Where a batch may be, and how long.
        let within = |block: &Block| -> Step<(u64, u64)> {
            let at = u64::try_from(block.offset()).ok();
            let described = u64::try_from(block.metaDataLength()).ok();
            let body = u64::try_from(block.bodyLength()).ok();
            let all = described.zip(body).and_then(|(a, b)| a.checked_add(b));
            let end = at.zip(all).and_then(|(at, all)| at.checked_add(all));
            match (at, described, all, end) {
                (Some(at), Some(described), Some(all), Some(end))
                    if at >= 8 && described >= 8 && end <= start =>
                {
                    match described <= MOST {
                        true => Ok((at, all)),
                        false => Err(Stop::Why(LONG)),
                    }
                }
                _ => Err(Stop::Why(DAMAGED)),
            }
        };
        let mut decoder = FileDecoder::new(schema, footer.version());
        for block in footer.dictionaries().into_iter().flatten() {
            let (at, all) = within(block)?;
            if all > room as u64 {
                return Err(Stop::Why(LARGE));
            }
            let block_bytes = bytes(&mut text, at, all, size)?;
            bounded(&block_bytes, block.metaDataLength() as usize, room)?;
            let values = Buffer::from_vec(block_bytes);
            match contained(|| decoder.read_dictionary(block, &values)) {
                Some(Ok(())) => {}
                _ => return Err(Stop::Why(DAMAGED)),
            }
        }
        let (mut parts, mut rows) = (Vec::new(), 0u64);
        for block in footer.recordBatches().into_iter().flatten() {
            let (at, _) = within(block)?;
            let described = block.metaDataLength() as u64;
            let head = bytes(&mut text, at, described, size)?;
            let length = batch(&message(&head, described as usize)?)?.length();
            let length = u64::try_from(length).map_err(|_| Stop::Why(DAMAGED))?;
            if length == 0 {
                continue;
            }
            parts.push(Part {
                block: *block,
                first: rows,
                rows: length,
            });
            rows = rows.checked_add(length).ok_or(Stop::Why(DAMAGED))?
        }
        Ok(Self {
            text,
            size,
            room,
            decoder: Some(decoder),
            projection: (0..fields.len()).collect(),
            fields,
            columns,
            width,
            parts,
            rows,
            held: None,
            seen: None,
            why: None,
            unread: BTreeSet::new(),
            notes: None,
            plain: true,
        })
    }
    /// Unpack a batch.
    fn unpack(&mut self, index: usize) -> Step<RecordBatch> {
        let part = &self.parts[index];
        let block = part.block;
        let described = block.metaDataLength() as usize;
        let all = described as u64 + block.bodyLength() as u64;
        if all > self.room as u64 {
            return Err(Stop::Why(LARGE));
        }
        let packed = bytes(&mut self.text, block.offset() as u64, all, self.size)?;
        if bounded(&packed, described, self.room)? != part.rows {
            return Err(Stop::Why(DAMAGED));
        }
        let packed = Buffer::from_vec(packed);
        let decoder = self.decoder.as_ref().ok_or(Stop::Why(DAMAGED))?;
        let batch = match contained(|| decoder.read_record_batch(&block, &packed)) {
            Some(Ok(Some(batch))) => batch,
            _ => return Err(Stop::Why(DAMAGED)),
        };
        let fits = batch.num_rows() as u64 == part.rows
            && batch.num_columns() == self.projection.len()
            && batch.columns().iter().all(|c| c.len() == batch.num_rows());
        match fits {
            true => Ok(batch),
            false => Err(Stop::Why(DAMAGED)),
        }
    }
    /// The batch that has a row, unpacked, and where the row is in it.
    fn find(&mut self, row: u64, shown: bool) -> Step<(&RecordBatch, usize)> {
        let index = self.parts.partition_point(|p| p.first + p.rows <= row);
        let first = self.parts.get(index).ok_or(Stop::Why(CUT))?.first;
        // What one purpose unpacked serves the other.
        let other = if shown { &self.held } else { &self.seen };
        let found = other.as_ref().filter(|(n, _)| *n == index).cloned();
        let slot = if shown { &self.seen } else { &self.held };
        if slot.as_ref().is_none_or(|(n, _)| *n != index) {
            let batch = match found {
                Some((_, batch)) => batch,
                None => {
                    // Not two batches of each purpose at a time.
                    match shown {
                        true => self.seen = None,
                        false => self.held = None,
                    }
                    self.unpack(index)?
                }
            };
            match shown {
                true => self.seen = Some((index, batch)),
                false => self.held = Some((index, batch)),
            }
        }
        let slot = if shown { &self.seen } else { &self.held };
        let batch = &slot.as_ref().ok_or(Stop::Why(DAMAGED))?.1;
        Ok((batch, (row - first) as usize))
    }
    /// Add the cells of these rows to `into`.
    fn load(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Step<()> {
        if rows.end > self.rows {
            return Err(Stop::Why(CUT));
        }
        let width = self.width;
        let mut row = rows.start;
        let columns: Vec<_> = self
            .projection
            .iter()
            .map(|&i| place(&self.columns[i]))
            .collect();
        while row < rows.end && width != 0 {
            let (batch, at) = self.find(row, false)?;
            let count = (batch.num_rows() - at).min((rows.end - row) as usize);
            let from = into.len();
            into.resize(from + count * width, 0);
            for (n, &(start, len)) in columns.iter().enumerate() {
                if len == 0 {
                    continue;
                }
                let mut cells = into[from..].chunks_exact_mut(width);
                let single = each(batch.column(n).as_ref(), at..at + count, &mut |item| {
                    if let Some(row) = cells.next() {
                        item.put(&mut row[start..start + len])
                    }
                });
                if !single {
                    return Err(Stop::Why(DAMAGED));
                }
            }
            row += count as u64
        }
        Ok(())
    }
    /// One value, read from the file.
    fn fetch(&mut self, row: u64, column: usize) -> Step<Own> {
        let column = self
            .projection
            .binary_search(&column)
            .map_err(|_| Stop::Why(DAMAGED))?;
        let (batch, at) = self.find(row, true)?;
        let mut found = None;
        each(batch.column(column).as_ref(), at..at + 1, &mut |item| {
            found = Some(item.own())
        });
        found.ok_or(Stop::Why(DAMAGED))
    }
    /// Do something with a value.
    fn with<R>(
        &mut self,
        (row, column): (u64, usize),
        cell: &[u8],
        f: impl FnOnce(Kind, Item<'_>) -> R,
    ) -> Result<Answer<R>> {
        let kind = self.fields[column].kind;
        match Item::read(cell) {
            Item::Elsewhere => {}
            item => return Ok(Ok(f(kind, item))),
        }
        let found = answer(self.fetch(row, column))?;
        if let Err(why) = found {
            self.unread.insert((column, why));
        }
        Ok(found.map(|own| f(kind, own.item())))
    }
    fn shown(&mut self, at: (u64, usize), cell: &[u8], exact: bool) -> Result<String> {
        if self.fields[at.1].kind == Kind::Other {
            return Ok(diff::SKIPPED.into());
        }
        let single = self.fields[at.1].says == "Float32";
        let text = self.with(at, cell, |kind, item| match item {
            Item::Text(text) if exact => format!("\"{}\"", rows::spelled(text)),
            // A number of fixed places is kept as its digits.
            Item::Text(text) if kind == Kind::Decimal => rows::show(text, usize::MAX),
            Item::Text(text) => match rows::show(text, usize::MAX) {
                text if text == NULL => format!("\"{text}\""),
                text => text,
            },
            item => written(kind, item, exact, single).unwrap_or_else(|| NULL.into()),
        })?;
        Ok(text.unwrap_or_else(|_| "(not readable)".into()))
    }
}
/// Where the cell of a column is in a row, and its width.
fn place(column: &Column) -> (usize, usize) {
    (column.start as usize, column.width as usize)
}
impl<T: Text> Rows for Side<T> {
    fn project(&mut self, columns: &[usize]) {
        let mut wanted = columns.to_vec();
        wanted.sort_unstable();
        wanted.dedup();
        if wanted.len() == self.fields.len() || wanted.is_empty() {
            return;
        }
        self.projection = wanted;
        self.decoder = self
            .decoder
            .take()
            .map(|d| d.with_projection(self.projection.clone()));
        self.held = None;
        self.seen = None;
        self.width = 0;
        for (i, column) in self.columns.iter_mut().enumerate() {
            column.start = self.width as u32;
            column.width = if self.projection.binary_search(&i).is_ok() {
                self.fields[i].kind.width() as u32
            } else {
                0
            };
            self.width += column.width as usize;
        }
    }
    fn locate(&mut self, key: &mut super::lookup::Key<'_>) -> Result<()> {
        let [field] = key.fields.as_slice() else {
            return key.scan(self);
        };
        let field = *field;
        let kind = self.fields[field.column].kind;
        if kind == Kind::Other {
            return key.scan(self);
        }
        let single = self.fields[field.column].says == "Float32";
        let n = self
            .projection
            .binary_search(&field.column)
            .map_err(|_| crate::bad(DAMAGED))?;
        let mut row = 0;
        while row < self.rows {
            crate::watch::check()?;
            let (batch, at) = answer(self.find(row, false))?.map_err(crate::bad)?;
            let mut result = Ok(());
            let valid = each(
                batch.column(n).as_ref(),
                at..batch.num_rows(),
                &mut |item| {
                    if result.is_ok() && item.matches(&field, kind, single) {
                        result = key.found(row);
                    }
                    row += 1;
                },
            );
            if !valid {
                return Err(crate::bad(DAMAGED));
            }
            result?;
        }
        Ok(())
    }
    fn columns(&self) -> &[Column] {
        &self.columns
    }
    fn width(&self) -> usize {
        self.width
    }
    fn count(&self) -> u64 {
        self.rows
    }
    fn coding(&self) -> (Format, bool) {
        (Format::Feather, false)
    }
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        match answer(self.load(rows, into))? {
            Ok(()) => Ok(true),
            Err(why) => {
                self.why = Some(why);
                Ok(false)
            }
        }
    }
    /// Only a missing value looks another way among texts than among numbers.
    fn value(&self, _: usize, cell: &[u8]) -> Vec<u8> {
        match Item::read(cell) {
            Item::Missing => Vec::new(),
            _ => cell.into(),
        }
    }
    fn amount(&self, _: usize, cell: &[u8]) -> Option<Number> {
        match Item::read(cell) {
            Item::Real(v) => Some(Number::Real(v)),
            Item::Long(v) => Some(Number::Whole(v.into())),
            Item::Big(v) => Some(Number::Whole(v.into())),
            _ => None,
        }
    }
    fn show(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        self.shown((row, column), cell, false)
    }
    fn exact(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        self.shown((row, column), cell, true)
    }
    fn full(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Value> {
        if self.fields[column].kind == Kind::Other {
            return Ok(Value::NotRead("nested"));
        }
        let single = self.fields[column].says == "Float32";
        let value = self.with((row, column), cell, |kind, item| match item {
            Item::Text(text) => Value::Text(text.to_vec()),
            item => match written(kind, item, false, single) {
                Some(text) => Value::Text(text.into_bytes()),
                None => Value::Missing,
            },
        })?;
        Ok(value.unwrap_or_else(Value::NotRead))
    }
    fn holds(&self, column: usize) -> &'static str {
        self.fields[column].kind.holds()
    }
    fn narrow(&self, column: usize) -> bool {
        self.fields[column].says == "Float32"
    }
    /// A row is in as many places as there are columns.
    fn offset(&mut self, _: u64) -> Result<Option<u64>> {
        Ok(None)
    }
    fn notes(&self, rows: u64) -> Option<Vec<String>> {
        let Some(mut notes) = self.notes.clone() else {
            return Some(Vec::new());
        };
        if rows == 0 {
            notes.push(match self.plain && notes.is_empty() {
                true => "no value differs, only how the file was written".into(),
                false => "all other values in the rows are unchanged".into(),
            })
        }
        Some(notes)
    }
    fn unread(&self) -> Vec<(String, &'static str)> {
        let name = |&(column, why): &(usize, _)| (self.columns[column].name.clone(), why);
        self.unread.iter().map(name).collect()
    }
}

/// What is said below the table about the columns that both versions have.
fn notes<T>(a: &Side<T>, b: &Side<T>, pairs: &[(usize, usize)]) -> Vec<String> {
    let mut notes = Vec::new();
    let mut say = |what: &str, names: Vec<String>| {
        if !names.is_empty() {
            let more = names.len().saturating_sub(12);
            let mut text = names[..names.len() - more].join(", ");
            if more != 0 {
                text.push_str(&format!(" and {} more", group(more as u64)))
            }
            notes.push(format!("{what}: {text}"))
        }
    };
    let both = || pairs.iter().map(|&(i, j)| (&a.fields[i], &b.fields[j], j));
    let name = |j: usize| rows::show(b.columns[j].name.as_bytes(), 48);
    let types = both().filter(|(x, y, _)| x.says != y.says);
    say(
        "columns of another type",
        types
            .map(|(x, y, j)| {
                let says = |f: &Field| rows::show(f.says.as_bytes(), 48);
                format!("{} ({} -> {})", name(j), says(x), says(y))
            })
            .collect(),
    );
    let nested = both().filter(|(x, y, _)| x.kind == Kind::Other || y.kind == Kind::Other);
    say(
        "nested columns are not compared",
        nested.map(|(_, _, j)| name(j)).collect(),
    );
    notes
}

type Opens<'a, T> = dyn Fn(bool) -> Result<T> + Sync + 'a;

/// Report what changed between two files, as `super::diff::describe` does. `memory` is for
/// windows of rows, and `room` for the batches. Returns why they cannot be compared if that
/// is so, and then nothing was written.
pub(crate) fn describe<T: Text + Send>(
    sizes: (u64, u64),
    open: &Opens<'_, T>,
    ((threads, room), memory): ((usize, usize), usize),
    report: &mut Report<'_>,
) -> Result<std::result::Result<(), String>> {
    let mut sides = crate::parallel::map(threads, &[false, true], |&new| {
        let size = if new { sizes.1 } else { sizes.0 };
        answer(Side::open(size, open(new)?, room / 2))
    })
    .into_iter();
    let mut next = |which| -> Result<std::result::Result<Side<T>, String>> {
        let side = sides.next().transpose()?.unwrap_or(Err(DAMAGED));
        let told =
            |why| format!("the {which} version is a Feather file that cannot be read: {why}");
        Ok(side.map_err(told))
    };
    let (mut old, mut new) = match (next("old")?, next("new")?) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(why), _) | (_, Err(why)) => return Ok(Err(why)),
    };
    let names = |side: &Side<T>| -> Vec<String> {
        let names = side.columns.iter().map(|c| crate::visible(&c.name));
        names.collect()
    };
    let (was, now) = (names(&old), names(&new));
    let renamed = match crate::report::renames(report.opts, &was, &now) {
        Ok(renamed) => renamed,
        Err(why) => return Ok(Err(why)),
    };
    let shared = diff::matched(&was, &now, &renamed);
    // A column that cannot be read in one version has no cells in the other either.
    for &(i, j) in &shared {
        if old.fields[i].kind == Kind::Other || new.fields[j].kind == Kind::Other {
            for (side, n) in [(&mut old, i), (&mut new, j)] {
                side.fields[n].kind = Kind::Other;
                side.columns[n].kind = Shown::Other
            }
        }
    }
    for side in [&mut old, &mut new] {
        side.width = 0;
        for (column, field) in side.columns.iter_mut().zip(&side.fields) {
            (column.start, column.width) = (side.width as u32, field.kind.width() as u32);
            side.width += field.kind.width()
        }
    }
    new.notes = Some(notes(&old, &new, &shared));
    new.plain = shared.len() == was.len()
        && shared.len() == now.len()
        && shared.is_sorted_by_key(|(_, j)| j);
    if let Err(why) = diff::filled(&old, &new) {
        return Ok(Err(why.into()));
    }
    let plan = Plan {
        parts: match report.opts.key.is_empty() {
            true => vec![(0..old.count(), 0..new.count())],
            false => Vec::new(),
        },
        outside: (false, false),
        numbers: &mut diff::counted,
    };
    let told = diff::compare(&mut old, &mut new, plan, memory, None, report)?;
    Ok(told.map_err(|why| old.why.or(new.why).unwrap_or(why).to_string()))
}
/// Do a job with the rows of one file. `room` is the memory for its batches.
pub(crate) fn single<T: Text + Send>(
    size: u64,
    open: &Opens<'_, T>,
    room: usize,
    job: &mut dyn FnMut(&mut dyn Rows) -> Result<()>,
) -> Result<Answer<()>> {
    match answer(Side::open(size, open(true)?, room))? {
        Ok(mut side) => job(&mut side).map(Ok),
        Err(why) => Ok(Err(why)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_number_in_a_batch_matches_the_same_keys_as_its_cell() {
        for v in [-0.0, 0.0, -15.0, 0.1, 1e-9, 1e20, f64::INFINITY, f64::NAN] {
            for single in [true, false] {
                let mut cell = [0; NUMBER];
                let item = Item::Real(v);
                item.put(&mut cell);
                let value = written(Kind::Number, Item::read(&cell), false, single).unwrap();
                for text in ["0", "-0", "00", "-15", "NaN", "1e20", &value] {
                    let field = super::super::lookup::Field::new(0, text.as_bytes());
                    assert_eq!(item.matches(&field, Kind::Number, single), value == text);
                }
            }
        }
    }
}
