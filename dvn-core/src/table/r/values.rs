use super::{MISSING, Native};
use std::borrow::Cow;

/// The bytes of a cell. Equal values have equal cells, except that a missing one has
/// another cell among texts than among numbers.
pub(in crate::table) const NUMBER: usize = 9;
pub(in crate::table) const TEXTUAL: usize = 24;
const VALUE: u8 = 0;
pub(super) const NA: u8 = 1;
const NAN: u8 = 2;
const LONG: u8 = 3;

/// In place of a length: no text, or one that is too long to be in its cell.
const NO_TEXT: u8 = 255;
const HASHED: u8 = 254;
pub(in crate::table) fn number(v: f64) -> [u8; NUMBER] {
    let mut cell = [0; NUMBER];
    // A missing number is one of the many that are none, marked by its low half.
    cell[0] = match v.is_nan() {
        true if v.to_bits() as u32 == 1954 => NA,
        true => NAN,
        false => VALUE,
    };
    if cell[0] == VALUE {
        // There are two zeros.
        cell[1..].copy_from_slice(&(if v == 0.0 { 0.0 } else { v }).to_le_bytes())
    }
    cell
}
pub(super) fn int(v: i32) -> [u8; NUMBER] {
    match v {
        MISSING => missing(),
        v => number(v.into()),
    }
}
pub(super) fn missing() -> [u8; NUMBER] {
    let mut cell = [0; NUMBER];
    cell[0] = NA;
    cell
}
pub(super) fn long(v: i64) -> [u8; NUMBER] {
    const EXACT: i64 = 1 << 53;
    match v {
        i64::MIN => missing(),
        v if (-EXACT..=EXACT).contains(&v) => number(v as f64),
        _ => {
            let mut cell = [LONG; NUMBER];
            cell[1..].copy_from_slice(&v.to_le_bytes());
            cell
        }
    }
}
pub(super) fn textual(text: Option<&[u8]>) -> [u8; TEXTUAL] {
    let mut cell = [0; TEXTUAL];
    match text {
        None => cell[0] = NO_TEXT,
        Some(text) if text.len() < TEXTUAL => {
            cell[0] = text.len() as u8;
            cell[1..=text.len()].copy_from_slice(text)
        }
        Some(text) => {
            cell[0] = HASHED;
            cell[1..17].copy_from_slice(&blake3::hash(text).as_bytes()[..16]);
            cell[17..].copy_from_slice(&(text.len() as u64).to_le_bytes()[..7])
        }
    }
    cell
}

/// What a cell holds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(in crate::table) enum Value<'a> {
    Missing,
    Real(f64),
    Long(i64),
    Text(&'a [u8]),
    /// A text that has to be read from the file.
    Elsewhere,
}
pub(in crate::table) fn value(cell: &[u8]) -> Value<'_> {
    let eight = |cell: &[u8]| cell[1..].first_chunk().copied().unwrap_or_default();
    match (cell.len(), cell.first()) {
        (NUMBER, Some(&NA)) | (TEXTUAL, Some(&NO_TEXT)) => Value::Missing,
        (NUMBER, Some(&NAN)) => Value::Real(f64::NAN),
        (NUMBER, Some(&LONG)) => Value::Long(i64::from_le_bytes(eight(cell))),
        (NUMBER, _) => Value::Real(f64::from_le_bytes(eight(cell))),
        (TEXTUAL, Some(&n)) if usize::from(n) < TEXTUAL => Value::Text(&cell[1..=n.into()]),
        _ => Value::Elsewhere,
    }
}

/// A text of R in UTF-8. Bytes in an unknown encoding stay what they are.
pub(super) fn utf8(bytes: &[u8], levels: u32, native: Native) -> Cow<'_, [u8]> {
    const BYTES: u32 = 1 << 1;
    const LATIN: u32 = 1 << 2;
    const UTF8: u32 = 1 << 3;
    let latin = levels & LATIN != 0 || levels & (UTF8 | BYTES) == 0 && native == Native::Latin;
    if !latin || bytes.is_ascii() {
        return Cow::Borrowed(bytes);
    }
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    let text: String = bytes
        .iter()
        .map(|&b| match b {
            0x80..0xa0 => HIGH[usize::from(b - 0x80)],
            b => b.into(),
        })
        .collect();
    Cow::Owned(text.into_bytes())
}
