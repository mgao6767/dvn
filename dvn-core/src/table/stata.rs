//! The layout of Stata files (dta), versions 102 to 119.
//!
//! Since version 117 a file is made of sections between tags, with a map of where they
//! start. Before, its parts follow each other without either. Version 113, of Stata 8 and
//! 9, is the first with the missing values `.a` to `.z` and so the first whose numbers
//! mean what they mean in every later one. The versions before it, from Stata 1 to 7, have
//! one missing value and shorter parts in the header, and a letter for the type of a number
//! up to version 110. They are 102 to 105, 108, 110 and 111: no file of another one is
//! known, and none is read.

mod long;

use super::layout::{
    Answer, COLUMNS, CUT, Column, Format, Head, Kind, Layout, named, runs, uint, until_zero,
};
pub(super) use long::Long;

const RELEASE: &str = "<stata_dta><header><release>";
const END: &[u8; 7] = b"</data>";
const TAG: &str = "a tag is missing";

/// Goes through the start of a file.
struct Walk<'a, 'b> {
    file: &'a mut Head<'b>,
    big: bool,
    at: u64,
}
impl Walk<'_, '_> {
    fn skip(&mut self, len: u64) -> Answer<()> {
        self.at = self.at.checked_add(len).ok_or(CUT)?;
        Ok(())
    }
    fn take(&mut self, len: usize) -> Answer<&[u8]> {
        let start = self.at;
        self.skip(len as u64)?;
        Ok(&self.file.upto(self.at)?[start as usize..self.at as usize])
    }
    fn number(&mut self, len: usize) -> Answer<u64> {
        let big = self.big;
        uint(big, self.take(len)?, 0, len).ok_or(CUT)
    }
    fn tag(&mut self, tag: &str) -> Answer<()> {
        if self.take(tag.len())? == tag.as_bytes() {
            Ok(())
        } else {
            Err(TAG)
        }
    }
}
/// The parts of the header that a layout needs.
struct Parts {
    rows: u64,
    /// Type, name and display format of all columns, each of its own fixed width.
    types: Vec<u8>,
    names: Vec<u8>,
    formats: Vec<u8>,
    count: usize,
    start: u64,
    /// How far before version 113: 0 for none, 1 for a version before it, 2 for one up
    /// to 105.
    age: u8,
}

pub(super) fn layout(file: &mut Head<'_>) -> Answer<Layout> {
    let first = file.upto(4)?;
    let (version, order, kind) = (first[0], first[1], first[2]);
    let tagged = first[..4] == *b"<sta";
    let early = early(first);
    let mut walk = Walk {
        file,
        big: order == 1,
        at: 0,
    };
    let parts = if tagged {
        sections(&mut walk)?
    } else if matches!((version, order, kind), (113..=115, 1 | 2, 1)) {
        plain(&mut walk, version)?
    } else if early {
        // Version 102 has no order of bytes and is written with the lowest one first.
        old(&mut walk, version)?
    } else {
        return Err("not a Stata file");
    };
    let big = walk.big;
    let (columns, row) = columns(&parts, big)?;
    let end = parts
        .rows
        .checked_mul(row.into())
        .and_then(|n| n.checked_add(parts.start))
        .filter(|end| *end <= file.size)
        .ok_or("more rows than bytes for them")?;
    if tagged && file.peek(end)? != *END {
        return Err("rows do not end where they should");
    }
    Ok(Layout {
        format: match parts.age {
            0 => Format::Stata,
            1 => Format::StataOld,
            _ => Format::StataEarly,
        },
        size: file.size,
        big_endian: big,
        runs: runs(&columns, row)?,
        columns,
        row,
        rows: parts.rows,
        start: parts.start,
        start_row: 0,
        page: 0,
        lead: 0,
        per_page: 0,
        early: Vec::new(),
        deleted: 0,
        gone: [].into(),
    })
}
fn counted(count: u64) -> Answer<usize> {
    match count {
        0 => Err("no columns"),
        n if n > COLUMNS as u64 => Err("too many columns"),
        n => Ok(n as usize),
    }
}
/// Versions 117 to 119.
fn sections(w: &mut Walk<'_, '_>) -> Answer<Parts> {
    w.tag(RELEASE)?;
    let version = match w.take(3)? {
        b"117" => 117,
        b"118" => 118,
        b"119" => 119,
        _ => return Err("unknown version"),
    };
    w.tag("</release><byteorder>")?;
    w.big = match w.take(3)? {
        b"MSF" => true,
        b"LSF" => false,
        _ => return Err("unknown order of bytes"),
    };
    w.tag("</byteorder><K>")?;
    let count = counted(w.number(if version == 119 { 4 } else { 2 })?)?;
    w.tag("</K><N>")?;
    let rows = w.number(if version == 117 { 4 } else { 8 })?;
    w.tag("</N><label>")?;
    let label = w.number(if version == 117 { 1 } else { 2 })?;
    w.skip(label)?;
    w.tag("</label><timestamp>")?;
    let stamp = w.number(1)?;
    w.skip(stamp)?;
    w.tag("</timestamp></header><map>")?;
    // The tenth of 14 places is that of the rows.
    w.skip(9 * 8)?;
    let data = w.number(8)?;
    w.skip(4 * 8)?;
    w.tag("</map><variable_types>")?;
    let types = w.take(2 * count)?.to_vec();
    w.tag("</variable_types><varnames>")?;
    let names = w
        .take(count * if version == 117 { 33 } else { 129 })?
        .to_vec();
    w.tag("</varnames><sortlist>")?;
    w.skip((count as u64 + 1) * if version == 119 { 4 } else { 2 })?;
    w.tag("</sortlist><formats>")?;
    let formats = w
        .take(count * if version == 117 { 49 } else { 57 })?
        .to_vec();
    w.tag("</formats>")?;
    if data < w.at || w.file.peek::<6>(data)? != *b"<data>" {
        return Err(TAG);
    }
    Ok(Parts {
        rows,
        types,
        names,
        formats,
        count,
        start: data + 6,
        age: 0,
    })
}
/// Versions 113 to 115. The first has shorter display formats and is the same otherwise.
fn plain(w: &mut Walk<'_, '_>, version: u8) -> Answer<Parts> {
    let format = if version == 113 { 12 } else { 49 };
    w.skip(4)?;
    let count = counted(w.number(2)?)?;
    let rows = w.number(4)?;
    // A label and the time of writing.
    w.skip(81 + 18)?;
    let types = w.take(count)?.to_vec();
    let names = w.take(33 * count)?.to_vec();
    w.skip(2 * (count as u64 + 1))?;
    let formats = w.take(format * count)?.to_vec();
    // Names of value labels, and labels of columns.
    w.skip((33 + 81) * count as u64)?;
    // Notes and the like, each with its type and length, until one that is all zero.
    loop {
        match (w.number(1)?, w.number(4)?) {
            (0, 0) => break,
            (0, _) => return Err("unknown part of the header"),
            (_, len) => w.skip(len)?,
        }
    }
    Ok(Parts {
        rows,
        types,
        names,
        formats,
        count,
        start: w.at,
        age: 0,
    })
}
/// Whether a file starts like one of a version before 113: the version, the order of
/// bytes, and a 1.
pub(crate) fn early(head: &[u8]) -> bool {
    matches!(
        head,
        [102, 0, 1, ..] | [103..=105 | 108 | 110 | 111, 1 | 2, 1, ..]
    )
}
/// The versions before 113. The parts are those of 113 in the same order, and some are
/// shorter the older the version is.
fn old(w: &mut Walk<'_, '_>, version: u8) -> Answer<Parts> {
    let name: usize = if version < 110 { 9 } else { 33 };
    let label: u64 = if version < 108 { 32 } else { 81 };
    w.skip(4)?;
    let count = counted(w.number(2)?)?;
    let rows = w.number(if version < 103 { 2 } else { 4 })?;
    // A label and, from version 105 on, the time of writing.
    w.skip(label + if version < 105 { 0 } else { 18 })?;
    let mut types = w.take(count)?.to_vec();
    if version < 111 {
        // A letter for a number, and for a text its length above 127.
        for kind in &mut types {
            *kind = match *kind {
                b'b' => 251,
                b'i' => 252,
                b'l' => 253,
                b'f' => 254,
                b'd' => 255,
                128..=255 => *kind - 127,
                _ => return Err("unknown type of a column"),
            }
        }
    }
    let names = w.take(name * count)?.to_vec();
    w.skip(2 * (count as u64 + 1))?;
    let formats = w.take(if version < 105 { 7 } else { 12 } * count)?.to_vec();
    // Names of value labels, and labels of columns.
    w.skip((name as u64 + label) * count as u64)?;
    // Notes and the like from version 105 on, each with its type and length, until one
    // that is all zero.
    let mut notes = version >= 105;
    while notes {
        match (w.number(1)?, w.number(if version < 110 { 2 } else { 4 })?) {
            (0, 0) => notes = false,
            (0, _) => return Err("unknown part of the header"),
            (_, len) => w.skip(len)?,
        }
    }
    Ok(Parts {
        rows,
        types,
        names,
        formats,
        count,
        start: w.at,
        age: if version <= 105 { 2 } else { 1 },
    })
}
/// The columns, and the bytes of a row.
fn columns(parts: &Parts, big: bool) -> Answer<(Vec<Column>, u32)> {
    let mut columns = Vec::with_capacity(parts.count);
    let mut row = 0;
    let size = |all: &[u8]| all.len() / parts.count;
    let types = parts.types.chunks_exact(size(&parts.types));
    let names = parts.names.chunks_exact(size(&parts.names));
    let formats = parts.formats.chunks_exact(size(&parts.formats));
    for ((kind, name), format) in types.zip(names).zip(formats) {
        let code = uint(big, kind, 0, kind.len()).ok_or(CUT)? as u32;
        let (width, kind) = match (kind.len(), code) {
            (1, 1..=244) | (2, 1..=2045) => (code, Kind::Text),
            (2, 32_768) => (8, Kind::Other),
            (1, 255) | (2, 65_526) => (8, Kind::Double),
            (1, 254) | (2, 65_527) => (4, Kind::Float),
            (1, 253) | (2, 65_528) => (4, Kind::Int),
            (1, 252) | (2, 65_529) => (2, Kind::Int),
            (1, 251) | (2, 65_530) => (1, Kind::Int),
            _ => return Err("unknown type of a column"),
        };
        let name = named(until_zero(name));
        if name.is_empty() {
            return Err("column without a name");
        }
        columns.push(Column {
            name,
            start: row,
            width,
            kind: shown(kind, until_zero(format)),
        });
        // At most 65,536 columns of 2045 bytes.
        row += width;
    }
    Ok((columns, row))
}
/// What a number means, from its display format. Weeks, months and other periods stay
/// numbers, and so do times with leap seconds (%tC), which would need a table of them.
fn shown(kind: Kind, format: &[u8]) -> Kind {
    if matches!(kind, Kind::Text | Kind::Other) {
        return kind;
    }
    let format = format.strip_prefix(b"%").unwrap_or(format);
    let format = format.strip_prefix(b"-").unwrap_or(format);
    if format.starts_with(b"td") || format.starts_with(b"d") {
        Kind::Date
    } else if kind == Kind::Double && format.starts_with(b"tc") {
        // Smaller types cannot hold a time in milliseconds.
        Kind::Millis
    } else {
        kind
    }
}

#[cfg(test)]
mod tests;
