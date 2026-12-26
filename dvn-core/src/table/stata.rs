//! The layout of Stata files (dta), versions 102 to 119.
//!
//! Since version 117 a file is made of sections between tags, with a map of where they
//! start. Before, its parts follow each other without either. Version 113, of Stata 8 and
//! 9, is the first with the missing values `.a` to `.z` and so the first whose numbers
//! mean what they mean in every later one. The versions before it, from Stata 1 to 7, have
//! one missing value and shorter parts in the header, and a letter for the type of a number
//! up to version 110. They are 102 to 105, 108, 110 and 111: no file of another one is
//! known, and none is read.
use super::layout::{
    Answer, COLUMNS, CUT, Column, Format, Head, Kind, Layout, named, runs, uint, until_zero,
};
use crate::{Result, rows::Text};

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
    if tagged && file.peek::<7>(end)? != *b"</data>" {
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
    w.tag("<stata_dta><header><release>")?;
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

/// Stata keeps the text of a strL once, after the rows. Any number of cells can
/// refer to it, even in other columns. A reference has meaning only within one file.
pub(super) struct Long {
    pub columns: Vec<Column>,
    pub end: u64,
    pub batch: usize,
    bytes: Vec<u8>,
    places: Vec<([u8; 8], u32, u32)>,
}

impl Long {
    // Bound the section, its index and the text that one row can expand to. Where
    // the section cannot be read, leave the columns marked as not read throughout.
    const LIMIT: usize = 2 << 20;
    const RECORDS: usize = 1 << 16;

    pub fn read(layout: &Layout, text: &mut impl Text) -> Result<Option<Self>> {
        if layout.format != Format::Stata || !layout.columns.iter().any(|c| c.kind == Kind::Other) {
            return Ok(None);
        }
        // The layout has checked the closing tag of the rows.
        let Some(start) = layout
            .rows
            .checked_mul(u64::from(layout.row))
            .and_then(|rows| layout.start.checked_add(rows))
            .and_then(|at| at.checked_add(b"</data>".len() as u64))
            .filter(|&at| at <= layout.size)
        else {
            return Ok(None);
        };
        let end = layout.size.min(start.saturating_add(Self::LIMIT as u64));
        // A piece can end in the middle of any tag or number.
        let mut take = |mut at: u64, end: u64| -> Result<Vec<u8>> {
            let mut bytes = Vec::with_capacity(end.saturating_sub(at) as usize);
            while at < end {
                let part = text.after(at, end)?;
                if part.is_empty() {
                    break;
                }
                bytes.extend_from_slice(part);
                at += part.len() as u64;
            }
            Ok(bytes)
        };
        let release = b"<stata_dta><header><release>".len() as u64;
        let version = take(release, (release + 3).min(layout.size))?;
        let bytes = take(start, end)?;
        Ok(Self::parse(layout, start, &version, bytes))
    }

    fn parse(layout: &Layout, start: u64, version: &[u8], mut bytes: Vec<u8>) -> Option<Self> {
        // In a row the column and observation numbers together take eight bytes.
        // In the section each has its own full width.
        let (width, obs) = match version {
            b"117" => (4, 4),
            b"118" => (2, 8),
            b"119" => (3, 8),
            _ => return None,
        };
        let big = layout.big_endian;
        let mut places = Vec::new();
        let mut longest = 0;
        let tag = b"<strls>";
        bytes.strip_prefix(tag)?;
        let mut at = tag.len();
        while bytes.get(at..)?.starts_with(b"GSO") {
            let header = bytes.get(at + 3..)?;
            let column = uint(big, header, 0, 4)?;
            let row = uint(big, header, 4, obs)?;
            // 129 holds arbitrary bytes. Only 130 is text ending in a zero.
            if header.get(4 + obs) != Some(&130)
                || column == 0
                || column >= 1 << (8 * width)
                || row == 0
                || row >= 1 << (8 * (8 - width))
                || places.len() == Self::RECORDS
            {
                return None;
            }
            let len = uint(big, header, 5 + obs, 4)? as usize;
            let from = at + 12 + obs;
            at = from.checked_add(len)?;
            let value = bytes.get(from..at)?.strip_suffix(&[0])?;
            if value.contains(&0) {
                return None;
            }
            longest = longest.max(value.len());
            let key = if big {
                (column << (8 * (8 - width)) | row).to_be_bytes()
            } else {
                (column | row << (8 * width)).to_le_bytes()
            };
            places.push((key, from as u32, (at - 1) as u32))
        }
        bytes.get(at..)?.strip_prefix(b"</strls>")?;
        // The value labels that may follow the section are of no use here.
        bytes.truncate(at);
        bytes.shrink_to_fit();
        places.sort_unstable_by_key(|p| p.0);
        if places.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return None;
        }
        let mut columns = layout.columns.clone();
        let mut room = Self::LIMIT;
        for column in &mut columns {
            if column.kind == Kind::Other {
                room = room.checked_sub(longest)?;
                column.kind = Kind::Text;
            }
        }
        Some(Self {
            columns,
            bytes,
            places,
            end: start + (at + b"</strls>".len()) as u64,
            batch: Self::LIMIT / (Self::LIMIT - room).max(1),
        })
    }

    pub fn get(&self, cell: &[u8]) -> Option<&[u8]> {
        if cell == [0; 8] {
            return Some(b"");
        }
        let n = self
            .places
            .binary_search_by(|p| p.0.as_slice().cmp(cell))
            .ok()?;
        let (_, from, to) = self.places[n];
        self.bytes.get(from as usize..to as usize)
    }
}

#[cfg(test)]
mod tests {
    use super::super::layout::tests::{cell, damage, open, put};

    /// Name, type in old files, type in new files, width and format.
    const COLUMNS: [(&str, u8, u16, usize, &str); 8] = [
        ("b", 251, 65_530, 1, "%8.0g"),
        ("i", 252, 65_529, 2, "%td"),
        ("l", 253, 65_528, 4, "%-tdD_m_Y"),
        ("f", 254, 65_527, 4, "%td"),
        ("d", 255, 65_526, 8, "%tc"),
        ("m", 255, 65_526, 8, "%tm"),
        ("s", 5, 5, 5, "%5s"),
        ("t", 9, 9, 9, "%9s"),
    ];
    const ROW: usize = 41;
    const ROWS: u64 = 50;

    fn number(big: bool, value: u64, len: usize) -> Vec<u8> {
        let mut d = vec![0; len];
        put(&mut d, big, 0, value, len);
        d
    }
    #[test]
    fn long_strings_by_column_and_observation() {
        for (release, width, obs) in [(117, 4, 4), (118, 2, 8), (119, 3, 8)] {
            for big in [false, true] {
                let (file, _) = new(release, big);
                let layout = open(&file).unwrap();
                let parse =
                    |bytes| super::Long::parse(&layout, 0, release.to_string().as_bytes(), bytes);
                let row = if obs == 4 { 123456 } else { (1 << 32) + 123456 };
                let mut record = b"GSO".to_vec();
                record.extend(number(big, 2, 4));
                record.extend(number(big, row, obs));
                record.push(130);
                record.extend(number(big, 4, 4));
                record.extend(b"abc\0");
                let mut bytes = b"<strls>".to_vec();
                bytes.extend(&record);
                let mut twice = bytes.clone();
                twice.extend(&record);
                twice.extend(b"</strls>");
                assert!(parse(twice).is_none());
                bytes.extend(b"</strls>");
                for cut in 0..bytes.len() {
                    assert!(parse(bytes[..cut].to_vec()).is_none());
                }
                let long = parse(bytes).unwrap();
                let mut cell = number(big, 2, width);
                cell.extend(number(big, row, 8 - width));
                assert_eq!(long.get(&cell), Some(&b"abc"[..]));
                assert_eq!(long.get(&[0; 8]), Some(&b""[..]));
                assert!(long.get(&[1; 8]).is_none());
            }
        }
    }
    fn row(big: bool, row: u64) -> Vec<u8> {
        let mut d = vec![];
        for len in [1, 2, 4] {
            d.extend(number(big, row, len));
        }
        d.extend(number(big, (row as f32).to_bits().into(), 4));
        d.extend(number(big, (row as f64 * 1000.0).to_bits(), 8));
        d.extend(number(big, (row as f64 / 2.0).to_bits(), 8));
        d.extend(format!("r{row:<4}").replace(' ', "\0").bytes());
        d.extend(b"abc\0junk.");
        d
    }
    fn padded(text: &str, len: usize) -> Vec<u8> {
        let mut d = text.as_bytes().to_vec();
        d.resize(len, 0);
        d
    }
    fn old(version: u8, big: bool) -> (Vec<u8>, usize) {
        let order = match (version, big) {
            (102, _) => 0,
            (_, true) => 1,
            (_, false) => 2,
        };
        let mut out = vec![version, order, 1, 0];
        // Bytes of a name, a label, a format and the length of a note.
        let name = if version < 110 { 9 } else { 33 };
        let label = if version < 108 { 32 } else { 81 };
        let format = match version {
            ..105 => 7,
            105..114 => 12,
            _ => 49,
        };
        let note = if version < 110 { 2 } else { 4 };
        out.extend(number(big, COLUMNS.len() as u64, 2));
        out.extend(number(big, ROWS, if version < 103 { 2 } else { 4 }));
        out.extend(vec![b' '; label + if version < 105 { 0 } else { 18 }]);
        out.extend(COLUMNS.map(|c| match c.1 {
            kind if version >= 111 => kind,
            251 => b'b',
            252 => b'i',
            253 => b'l',
            254 => b'f',
            255 => b'd',
            text => text + 127,
        }));
        for c in COLUMNS {
            out.extend(padded(c.0, name));
        }
        out.extend([0; 2 * 9]);
        for c in COLUMNS {
            out.extend(padded(c.4, format));
        }
        out.extend(vec![0; (name + label) * 8]);
        if version < 105 {
            let start = out.len();
            (0..ROWS).for_each(|n| out.extend(row(big, n)));
            return (out, start);
        }
        out.push(1);
        out.extend(number(big, 7, note));
        out.extend([9; 7]);
        out.extend(vec![0; 1 + note]);
        let start = out.len();
        (0..ROWS).for_each(|n| out.extend(row(big, n)));
        (out, start)
    }
    fn new(version: u16, big: bool) -> (Vec<u8>, usize) {
        // Bytes of the number of columns, the number of rows, a name, a format and a sort key.
        let (k, n, name, format, sort) = match version {
            117 => (2, 4, 33, 49, 2),
            118 => (2, 8, 129, 57, 2),
            _ => (4, 8, 129, 57, 4),
        };
        let mut out =
            format!("<stata_dta><header><release>{version}</release><byteorder>").into_bytes();
        out.extend(if big { b"MSF" } else { b"LSF" });
        out.extend(b"</byteorder><K>");
        out.extend(number(big, COLUMNS.len() as u64, k));
        out.extend(b"</K><N>");
        out.extend(number(big, ROWS, n));
        out.extend(b"</N><label>");
        out.extend(number(big, 3, if version == 117 { 1 } else { 2 }));
        out.extend(b"abc</label><timestamp>\0</timestamp></header><map>");
        let map = out.len();
        out.extend([0; 14 * 8]);
        out.extend(b"</map><variable_types>");
        for c in COLUMNS {
            out.extend(number(big, c.2.into(), 2));
        }
        out.extend(b"</variable_types><varnames>");
        for c in COLUMNS {
            out.extend(padded(c.0, name));
        }
        out.extend(b"</varnames><sortlist>");
        out.extend(vec![0; 9 * sort]);
        out.extend(b"</sortlist><formats>");
        for c in COLUMNS {
            out.extend(padded(c.4, format));
        }
        out.extend(b"</formats><characteristics></characteristics>");
        let data = out.len();
        put(&mut out, big, map + 9 * 8, data as u64, 8);
        out.extend(b"<data>");
        let start = out.len();
        (0..ROWS).for_each(|n| out.extend(row(big, n)));
        out.extend(b"</data><strls></strls></stata_dta>");
        (out, start)
    }
    fn all() -> Vec<(Vec<u8>, usize, bool)> {
        let mut files = vec![];
        for big in [false, true] {
            for version in [
                102, 103, 104, 105, 108, 110, 111, 113, 114, 115, 117, 118, 119,
            ] {
                // Version 102 has one order of bytes.
                if (version, big) == (102, true) {
                    continue;
                }
                let (file, start) = match version {
                    ..=115 => old(version as u8, big),
                    _ => new(version, big),
                };
                files.push((file, start, big));
            }
        }
        files
    }
    #[test]
    fn reads_all_versions() {
        for (file, start, big) in all() {
            let l = open(&file).unwrap();
            assert_eq!((l.rows, l.row as usize), (ROWS, ROW));
            assert_eq!((l.start as usize, l.big_endian), (start, big));
            let runs: Vec<_> = l.runs.iter().map(|r| (r.width, r.count)).collect();
            assert_eq!(runs, [(1, 1), (2, 1), (4, 2), (8, 2), (5, 1), (9, 1)]);
            for (column, (name, _, _, width, _)) in l.columns.iter().zip(COLUMNS) {
                assert_eq!((column.name.as_str(), column.width as usize), (name, width));
            }
            for n in 0..ROWS {
                let at = l.offset_of(n).unwrap() as usize;
                assert_eq!(file[at..at + ROW], row(big, n));
            }
            let shown: Vec<_> = (0..8)
                .map(|c| l.show(&l.columns[c], cell(&l, &file, 31, c)))
                .collect();
            let day = "1960-02-01";
            let time = "1960-01-01 00:00:31";
            assert_eq!(shown, ["31", day, day, day, time, "15.5", "r31", "abc"]);
        }
    }
    #[test]
    fn reads_a_file_of_a_few_bytes() {
        // Shorter than the header of a SAS file, which is looked for first.
        let mut file = vec![104, 2, 1, 0, 1, 0, 2, 0, 0, 0];
        file.extend([0; 32]);
        file.push(b'b');
        file.extend(b"n\0\0\0\0\0\0\0\0\0\0\0\0");
        file.extend(b"%8.0g\0\0");
        file.extend([0; 9 + 32]);
        file.extend([5, 127]);
        let l = open(&file).unwrap();
        assert_eq!((l.rows, l.row, l.start as usize), (2, 1, file.len() - 2));
        assert_eq!(l.show(&l.columns[0], &file[file.len() - 2..][..1]), "5");
        assert_eq!(l.show(&l.columns[0], &file[file.len() - 1..]), ".");
    }
    #[test]
    fn refuses_rows_that_do_not_fit() {
        for (file, start, _) in all() {
            assert!(open(&file[..start + ROW * ROWS as usize - 1]).is_none());
        }
        let (mut file, start) = new(118, false);
        file.insert(start, 0);
        assert!(open(&file).is_none());
    }
    #[test]
    fn survives_damage() {
        for (file, start, big) in all() {
            // One order of bytes is enough for each version.
            if big == (file[0] % 2 == 0) {
                damage(&file, start);
            }
        }
    }
}
