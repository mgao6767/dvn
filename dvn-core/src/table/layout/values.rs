use super::{Kind, uint};
use crate::rows;
use std::fmt::{Display, LowerExp};

pub(super) fn hex(cell: &[u8]) -> String {
    cell.iter().map(|b| format!("{b:02x}")).collect()
}
pub(super) enum Value {
    /// With the letter of a special missing value.
    Missing(Option<char>),
    Real(f64),
    Single(f32),
}

/// Days from 14 October 1582 to the first day of 1960.
pub(super) const SPSS_DAYS: f64 = 137_775.0;

/// SPSS keeps the lowest number there is for a missing value.
pub(super) fn spss_value(big: bool, cell: &[u8]) -> Option<Value> {
    let v = f64::from_bits(uint(big, cell, 0, 8)?);
    Some(match v == -f64::MAX {
        true => Value::Missing(None),
        false => Value::Real(v),
    })
}
pub(super) fn sas_value(big: bool, cell: &[u8]) -> Option<Value> {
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
pub(super) fn xpt_value(cell: &[u8]) -> Option<Value> {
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
pub(super) fn stata_value(big: bool, kind: &Kind, cell: &[u8], age: u8) -> Option<Value> {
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
pub(super) fn step(bits: u64, missing: u64, shift: u32) -> Option<u64> {
    let past = bits.checked_sub(missing)?;
    (past.trailing_zeros() >= shift).then_some(past >> shift)
}

/// Neither a day nor a missing value of an integer.
pub(super) fn far(v: i32) -> bool {
    !(-100_000_000..100_000_000).contains(&v) && v < 2_147_483_621
}

/// The shortest text that gives the number back, without long rows of zeros.
pub(in crate::table) fn plain(v: impl Display + LowerExp, size: f64) -> String {
    let size = size.abs();
    if size == 0.0 || (1e-5..1e16).contains(&size) {
        format!("{v}")
    } else {
        format!("{v:e}")
    }
}

/// A day counted from 1960. None for what is not a whole day of the years 1 to 9999.
pub(in crate::table) fn date(v: f64) -> Option<String> {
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
pub(super) fn moment(v: f64) -> Option<String> {
    // Beyond this no year has four digits, and all below it fits an integer.
    if v.is_nan() || v.abs() > 4e14 {
        return None;
    }
    let ms = v.round() as i64;
    let day = date(ms.div_euclid(DAY) as f64)?;
    Some(format!("{day} {}", clock(ms.rem_euclid(DAY))))
}

/// Milliseconds since midnight. A length of time may have more than 24 hours.
pub(super) fn time(v: f64) -> Option<String> {
    (0.0..1e14).contains(&v).then(|| clock(v.round() as i64))
}
pub(super) fn clock(ms: i64) -> String {
    let (s, ms) = (ms / 1000, ms % 1000);
    let text = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    if ms == 0 {
        text
    } else {
        format!("{text}.{ms:03}")
    }
}

/// The bytes before the first zero byte.
pub(in crate::table) fn until_zero(bytes: &[u8]) -> &[u8] {
    bytes.split(|b| *b == 0).next().unwrap_or(bytes)
}

/// Text without what fills it up at its end. Neither format says reliably how its text is
/// encoded: bytes that are not UTF-8 are written like `\xe9`, and so is all that could steer
/// a terminal.
pub(super) fn text(bytes: &[u8]) -> String {
    rows::show(trimmed(bytes), usize::MAX)
}

/// The name of a column. Names of other bytes are always other names.
pub(in crate::table) fn named(bytes: &[u8]) -> String {
    rows::spelled(trimmed(bytes))
}
pub(super) fn trimmed(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().rposition(|b| !matches!(b, b' ' | 0));
    &bytes[..end.map_or(0, |n| n + 1)]
}
