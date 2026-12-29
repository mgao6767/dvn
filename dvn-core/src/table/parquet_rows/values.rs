use super::super::{
    layout::{date, plain},
    parquet::{Fields, Node, STRUCT},
};
use crate::rows::{show, spelled};
use num_bigint::BigInt;
use parquet::data_type::Int96;

/// What the values of a column are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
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
    pub(super) fn of(node: &Node<'_>) -> Option<Self> {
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
    pub(super) fn wide(self) -> bool {
        match self {
            Self::Decimal { long, .. } => long,
            Self::OldStamp | Self::Interval | Self::Uuid | Self::Text | Self::Bytes => true,
            _ => false,
        }
    }
    /// Whether equal values of both kinds give the same cell without being converted.
    pub(super) fn alike(self, other: Self) -> bool {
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
pub(super) fn numbers(r: &mut Fields<'_>, kind: u8) -> Option<[Option<i64>; 8]> {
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
pub(super) fn logical(bytes: &[u8]) -> Option<(i64, [Option<i64>; 8])> {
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
pub(super) enum Raw<'a> {
    Bool(bool),
    Short(i32),
    Long(i64),
    Old(&'a Int96),
    Single(f32),
    Double(f64),
    Bytes(&'a [u8]),
}

impl Raw<'_> {
    pub(super) fn bytes(&self) -> &[u8] {
        match self {
            Self::Bytes(bytes) => bytes,
            _ => &[],
        }
    }
    pub(super) fn whole(&self, kind: Kind) -> i128 {
        match (*self, kind) {
            (Self::Short(v), Kind::Unsigned) => (v as u32).into(),
            (Self::Long(v), Kind::Unsigned) => (v as u64).into(),
            (Self::Short(v), _) => v.into(),
            (Self::Long(v), _) => v.into(),
            (Self::Bool(v), _) => v.into(),
            _ => 0,
        }
    }
    pub(super) fn real(&self) -> f64 {
        match *self {
            Self::Single(v) => v.into(),
            Self::Double(v) => v,
            Self::Bytes(&[low, high]) => half(u16::from_le_bytes([low, high])),
            _ => 0.0,
        }
    }
    /// Nanoseconds.
    pub(super) fn time(&self, kind: Kind) -> i128 {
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
    pub(super) fn short(&self, kind: Kind) -> [u8; 8] {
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
    pub(super) fn hash(&self, kind: Kind, loose: bool) -> [u8; 32] {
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
    pub(super) fn size(&self, kind: Kind) -> f64 {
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
    pub(super) fn show(&self, kind: Kind, exact: bool) -> String {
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
pub(in crate::table) const NULL: &str = "null";

/// Nanoseconds.
const DAY: i64 = 86_400_000_000_000;
pub(in crate::table) fn day_of(day: i128) -> Option<String> {
    // The other formats count from 1960.
    let day = i32::try_from(day).ok()?;
    date(f64::from(day) + 3653.0)
}
pub(in crate::table) fn clock(time: i128) -> String {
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
pub(super) fn minimal(mut bytes: &[u8]) -> &[u8] {
    while let [first, next, ..] = bytes
        && *first == if next >> 7 == 0 { 0 } else { 0xff }
    {
        bytes = &bytes[1..]
    }
    if bytes.is_empty() { &[0] } else { bytes }
}
