use super::super::{
    layout::plain,
    parquet_rows::{clock, day_of},
};
use arrow_array::cast::AsArray;
use arrow_array::{Array, types};
use arrow_schema::{DataType, TimeUnit};
use std::ops::Range;

/// What a column holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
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
    pub(super) fn of(kind: &DataType) -> Self {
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
    pub(super) fn width(self) -> usize {
        match self {
            Self::Other => 0,
            Self::Stamp(_) => STAMP,
            Self::Text | Self::Decimal | Self::Nested => TEXTUAL,
            _ => NUMBER,
        }
    }
    pub(super) fn holds(self) -> &'static str {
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
pub(super) const NUMBER: usize = 9;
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
pub(super) enum Item<'a> {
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
    pub(super) fn matches(
        self,
        field: &super::super::lookup::Field<'_>,
        kind: Kind,
        single: bool,
    ) -> bool {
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
    pub(super) fn put(self, cell: &mut [u8]) {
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
    pub(super) fn read(cell: &[u8]) -> Item<'_> {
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
    pub(super) fn own(self) -> Own {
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
pub(super) enum Own {
    Is(Item<'static>),
    Text(Vec<u8>),
}

impl Own {
    pub(super) fn item(&self) -> Item<'_> {
        match self {
            Self::Is(item) => *item,
            Self::Text(text) => Item::Text(text),
        }
    }
}

/// Give the values of these rows of a column, in order.
pub(super) fn each(array: &dyn Array, rows: Range<usize>, f: &mut dyn FnMut(Item<'_>)) -> bool {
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
pub(super) fn nested(array: &dyn Array, i: usize, out: &mut String) -> Option<()> {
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
pub(super) fn written(kind: Kind, item: Item<'_>, exact: bool, single: bool) -> Option<String> {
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
