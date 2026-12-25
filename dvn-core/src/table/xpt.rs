//! The layout of SAS transport files (xpt), versions 5 and 8.
//!
//! A file is made of records of 80 bytes. Three of them describe the library, five the
//! table, and then every column has 140 bytes. The rows follow a last header and lie one
//! after another, and blanks fill up the last record. Numbers are in the floating point
//! of IBM mainframes.
//!
//! Version 8 names its headers otherwise and has room for names of 32 bytes. Labels and
//! names of formats that are too long for the 140 bytes stand in a part of their own
//! before the rows, and the last header counts the rows.
//!
//! Nothing in a header of version 5 says how many rows there are, and none of either
//! version whether another table follows the first one. Where they are not counted, the
//! rows are counted from the size of the file, and `alone` reads all of it to see that
//! it holds one table.
use super::layout::{Answer, COLUMNS, CUT, Column, Format, Head, Kind, Layout, named, runs, uint};
use crate::Result;

const RECORD: u64 = 80;
/// How the record starts that opens a file, and the one that opens a table in it.
pub(crate) const LIBRARY: &[u8] = b"HEADER RECORD*******LIBRARY HEADER RECORD!!!!!!!";
const MEMBER: &[u8] = b"HEADER RECORD*******MEMBER  HEADER RECORD!!!!!!!";
const DESCRIPTOR: &[u8] = b"HEADER RECORD*******DSCRPTR HEADER RECORD!!!!!!!";
const NAMES: &[u8] = b"HEADER RECORD*******NAMESTR HEADER RECORD!!!!!!!";
const ROWS: &[u8] = b"HEADER RECORD*******OBS     HEADER RECORD!!!!!!!";
/// The same of version 8.
pub(crate) const LIBRARY_8: &[u8] = b"HEADER RECORD*******LIBV8   HEADER RECORD!!!!!!!";
const MEMBER_8: &[u8] = b"HEADER RECORD*******MEMBV8  HEADER RECORD!!!!!!!";
const DESCRIPTOR_8: &[u8] = b"HEADER RECORD*******DSCPTV8 HEADER RECORD!!!!!!!";
const NAMES_8: &[u8] = b"HEADER RECORD*******NAMSTV8 HEADER RECORD!!!!!!!";
const ROWS_8: &[u8] = b"HEADER RECORD*******OBSV8   HEADER RECORD!!!!!!!";
/// What opens the long labels of version 8, without and with the names of formats.
const LABELS: &[u8] = b"HEADER RECORD*******LABELV8 HEADER RECORD!!!!!!!";
const FORMATS: &[u8] = b"HEADER RECORD*******LABELV9 HEADER RECORD!!!!!!!";

pub(super) const NOT: &str = "not a SAS transport file";
const SEVERAL: &str = "the file holds more than one table";

/// A number that is written in digits.
fn digits(text: &[u8]) -> Answer<u64> {
    let digit = |n: u64, b: &u8| match b {
        b'0'..=b'9' => Some(n * 10 + u64::from(b - b'0')),
        _ => None,
    };
    text.iter()
        .try_fold(0, digit)
        .ok_or("a header has no number where it should")
}
/// A number in digits with blanks around it. None if there are only blanks.
fn spaced(text: &[u8]) -> Answer<Option<u64>> {
    let text = text.trim_ascii();
    match text.is_empty() || text.len() > 15 {
        true if text.is_empty() => Ok(None),
        true => Err("a header has no number where it should"),
        false => digits(text).map(Some),
    }
}
pub(super) fn layout(file: &mut Head<'_>) -> Answer<Layout> {
    if file.size < RECORD {
        return Err(NOT);
    }
    let first = file.upto(RECORD)?;
    let eight = first.starts_with(LIBRARY_8);
    if !eight && !first.starts_with(LIBRARY) {
        return Err(NOT);
    }
    let (member, descriptor, names, rows_at) = match eight {
        true => (MEMBER_8, DESCRIPTOR_8, NAMES_8, ROWS_8),
        false => (MEMBER, DESCRIPTOR, NAMES, ROWS),
    };
    // The library takes three records. The table follows with its own five: one that
    // opens it, three that describe it, and one that counts its columns.
    let head = file.upto(8 * RECORD)?;
    let record = |n: usize| &head[n * 80..(n + 1) * 80];
    if !record(3).starts_with(member) || !record(4).starts_with(descriptor) {
        return Err("a header is missing");
    }
    if !record(7).starts_with(names) {
        return Err("a header is missing");
    }
    // Bytes for a column: 140, or 136 as a VAX wrote them.
    let each = match digits(&record(3)[73..78])? {
        140 => 140,
        136 if !eight => 136,
        _ => return Err("columns are described in an unknown way"),
    };
    let count = match digits(&record(7)[48..58])? {
        0 => return Err("no columns"),
        n if n > COLUMNS as u64 => return Err("too many columns"),
        n => n,
    };
    let described = 8 * RECORD + count * each;
    let mut header = described.div_ceil(RECORD) * RECORD;
    let head = file.upto(header + RECORD)?;
    let mut columns = Vec::with_capacity(count as usize);
    // The number that the file gives every column, by which a long format finds it.
    let mut numbers = Vec::with_capacity(count as usize);
    let mut row = 0u32;
    for d in head[8 * RECORD as usize..described as usize].chunks_exact(each as usize) {
        let number = |at, len| uint(true, d, at, len).ok_or(CUT);
        let (kind, width) = (number(0, 2)?, number(4, 2)? as u32);
        // The columns lie in their order without a gap. Every column also has a place
        // written down, and there are files of SAS in which it is another one, with the
        // numbers before the texts, while the rows are in the order of the columns. SAS
        // and the other readers go by the order, and so does this.
        let long = if eight {
            named(&d[88..120])
        } else {
            String::new()
        };
        let name = if long.is_empty() {
            named(&d[8..16])
        } else {
            long
        };
        if name.is_empty() {
            return Err("column without a name");
        }
        let kind = match kind {
            1 if (2..=8).contains(&width) => super::sas::numeric(&d[56..64]),
            2 if width > 0 => Kind::Text,
            _ => return Err("unknown type of a column"),
        };
        columns.push(Column {
            name,
            start: row,
            width,
            kind,
        });
        numbers.push(number(6, 2)?);
        // At most 65,536 columns of 65,535 bytes.
        row += width;
    }
    let mut counted = None;
    if eight {
        // Long labels, and with them the names of formats that do not fit in 8 bytes: such
        // a name decides whether a number is a date.
        let opens = |head: &[u8], what: &[u8]| head[header as usize..].starts_with(what);
        let with_formats = opens(head, FORMATS);
        if with_formats || opens(head, LABELS) {
            let entries = spaced(&head[header as usize + 48..(header + RECORD) as usize])?;
            let entries = entries.ok_or("a header has no number where it should")?;
            let fixed = if with_formats { 10 } else { 6 };
            let mut at = header + RECORD;
            for _ in 0..entries {
                let head = file.upto(at + fixed)?;
                let d = &head[at as usize..];
                let number = |n: usize| uint(true, d, 2 * n, 2).ok_or(CUT);
                let (column, name, label) = (number(0)?, number(1)?, number(2)?);
                let (format, informat) = match with_formats {
                    true => (number(3)?, number(4)?),
                    false => (0, 0),
                };
                let from = at + fixed + name + label;
                at = from + format + informat;
                if format != 0 {
                    let head = file.upto(from + format)?;
                    let name = &head[from as usize..(from + format) as usize];
                    let n = numbers.iter().position(|n| *n == column);
                    let column = n.ok_or("a format is of no column")?;
                    if columns[column].kind != Kind::Text {
                        columns[column].kind = super::sas::numeric(name)
                    }
                }
            }
            header = at.div_ceil(RECORD) * RECORD;
        }
        let head = file.upto(header + RECORD)?;
        counted = spaced(&head[header as usize + 48..(header + 63) as usize])?;
    }
    let start = header + RECORD;
    let head = file.upto(start)?;
    if !head[header as usize..].starts_with(rows_at) {
        return Err("a header is missing");
    }
    let rows = match counted {
        Some(rows) => told_rows(file, start, row.into(), rows)?,
        None => count_rows(file, start, row.into())?,
    };
    Ok(Layout {
        format: Format::Xpt,
        size: file.size,
        big_endian: true,
        runs: runs(&columns, row)?,
        columns,
        row,
        rows,
        start,
        start_row: 0,
        page: 0,
        lead: 0,
        per_page: 0,
        early: Vec::new(),
        deleted: 0,
        gone: [].into(),
    })
}
/// See that as many rows as a header of version 8 counts are between `start` and the end
/// of the file, with nothing but the blanks behind them that fill up the last record.
fn told_rows(file: &mut Head<'_>, start: u64, row: u64, rows: u64) -> Answer<u64> {
    let all = file.size - start;
    if !all.is_multiple_of(RECORD) {
        return Err("the file does not end with a whole record");
    }
    let end = rows.checked_mul(row).filter(|end| *end <= all);
    let end = end.ok_or("rows do not end where they should")?;
    let filled = end.div_ceil(RECORD) * RECORD;
    if filled < all {
        // What follows may be another table.
        let next = file.piece(start + filled, RECORD as usize)?;
        return Err(
            match next.starts_with(MEMBER_8) || next.starts_with(MEMBER) {
                true => SEVERAL,
                false => "rows do not end where they should",
            },
        );
    }
    let tail = file.piece(start + end, (all - end) as usize)?;
    match tail.iter().all(|b| *b == b' ') {
        true => Ok(rows),
        false => Err("rows do not end where they should"),
    }
}
/// The rows between `start` and the end of the file. Blanks fill up the last record, so up
/// to 79 bytes at the end are no rows. Rows of nothing but blanks that fit into those bytes
/// are taken for such filling, as SAS takes them: no file tells the two apart.
fn count_rows(file: &mut Head<'_>, start: u64, row: u64) -> Answer<u64> {
    let all = file.size - start;
    if !all.is_multiple_of(RECORD) {
        return Err("the file does not end with a whole record");
    }
    let most = all / row;
    if all - most * row >= RECORD {
        return Err("rows do not end where they should");
    }
    let held = all.min(RECORD);
    let tail = file.piece(file.size - held, held as usize)?;
    // Whether these bytes of the rows are blanks. They are among the last 80.
    let blank = |from: u64, to: u64| {
        let at = |n: u64| (n - (all - held)) as usize;
        tail[at(from)..at(to)].iter().all(|b| *b == b' ')
    };
    if !blank(most * row, all) {
        return Err("rows do not end where they should");
    }
    let least = all.saturating_sub(RECORD - 1).div_ceil(row);
    let mut rows = most;
    while rows > least && blank((rows - 1) * row, rows * row) {
        rows -= 1
    }
    Ok(rows)
}
/// See that no other table follows the rows: a record that opens one would be read as
/// rows of the first. This reads the file to its end. A table with such a record among
/// its own rows is refused as well.
pub(super) fn alone(
    layout: &Layout,
    read: &mut dyn FnMut(&mut [u8], u64) -> Result<()>,
) -> Answer<()> {
    let mut held = vec![0; (1 << 20) / RECORD as usize * RECORD as usize];
    let mut at = layout.start;
    while at < layout.size {
        let part = (layout.size - at).min(held.len() as u64) as usize;
        read(&mut held[..part], at).map_err(|_| "file cannot be read")?;
        if held[..part]
            .chunks(RECORD as usize)
            .any(|r| r.starts_with(MEMBER) || r.starts_with(MEMBER_8))
        {
            return Err(SEVERAL);
        }
        at += part as u64
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::layout::tests::open;
    use super::super::packed::Laid;
    use super::*;

    /// A number as an IBM mainframe holds it.
    pub fn ibm(v: f64) -> [u8; 8] {
        if v == 0.0 {
            return [0; 8];
        }
        let (mut part, mut power) = (v.abs(), 64u8);
        while part >= 1.0 {
            part /= 16.0;
            power += 1
        }
        while part < 1.0 / 16.0 {
            part *= 16.0;
            power -= 1
        }
        let mut out = ((part * 2f64.powi(56)) as u64).to_be_bytes();
        out[0] = power | if v < 0.0 { 0x80 } else { 0 };
        out
    }
    fn record(text: &[u8]) -> Vec<u8> {
        let mut out = text.to_vec();
        out.resize(80, b' ');
        out
    }
    /// Name, type, width and format of every column, and the rows as their bytes.
    pub fn file(columns: &[(&str, u16, u16, &str)], rows: &[Vec<u8>]) -> Vec<u8> {
        let mut out = record(&[LIBRARY, &[b'0'; 30][..]].concat());
        out.extend(record(b"SAS     SAS     SASLIB  9.4     X64_10PR"));
        out.extend(record(b"25DEC26:10:00:00"));
        out.extend(record(
            &[MEMBER, b"000000000000000001600000000140"].concat(),
        ));
        out.extend(record(&[DESCRIPTOR, &[b'0'; 30][..]].concat()));
        out.extend(record(b"SAS     T       SASDATA 9.4     X64_10PR"));
        out.extend(record(b"25DEC26:10:00:00"));
        let count = format!("{:010}{}", columns.len(), "0".repeat(20));
        out.extend(record(&[NAMES, count.as_bytes()].concat()));
        let mut at = 0u32;
        for (n, (name, kind, width, format)) in columns.iter().enumerate() {
            let mut d = vec![0; 140];
            d[..2].copy_from_slice(&kind.to_be_bytes());
            d[4..6].copy_from_slice(&width.to_be_bytes());
            d[6..8].copy_from_slice(&(n as u16 + 1).to_be_bytes());
            d[8..16].copy_from_slice(format!("{name:<8}").as_bytes());
            d[16..56].fill(b' ');
            d[56..64].copy_from_slice(format!("{format:<8}").as_bytes());
            d[72..80].fill(b' ');
            d[84..88].copy_from_slice(&at.to_be_bytes());
            out.extend(d);
            at += u32::from(*width)
        }
        out.resize(out.len().div_ceil(80) * 80, b' ');
        out.extend(record(&[ROWS, &[b'0'; 30][..]].concat()));
        rows.iter().for_each(|row| out.extend(row));
        out.resize(out.len().div_ceil(80) * 80, b' ');
        out
    }
    /// The same as version 8 writes it: with long names, with these long labels or formats
    /// of columns, and with this count of rows or none.
    pub fn file_8(
        columns: &[(&str, u16, u16, &str)],
        long: &[(u16, &str, &str)],
        rows: &[Vec<u8>],
        count: Option<u64>,
    ) -> Vec<u8> {
        let short: Vec<_> = columns
            .iter()
            .map(|c| (&c.0[..c.0.len().min(8)], c.1, c.2, c.3))
            .collect();
        let old = file(&short, &[]);
        let mut out = old[..old.len() - 80].to_vec();
        for (at, name) in [
            (0, LIBRARY_8),
            (3, MEMBER_8),
            (4, DESCRIPTOR_8),
            (7, NAMES_8),
        ] {
            out[at * 80..at * 80 + 48].copy_from_slice(name)
        }
        for (n, column) in columns.iter().enumerate() {
            let d = &mut out[640 + n * 140..][..140];
            d[88..120].copy_from_slice(format!("{:<32}", column.0).as_bytes());
            // A place that is not where the column is.
            d[84..88].copy_from_slice(&7777u32.to_be_bytes());
        }
        if !long.is_empty() {
            let formats = long.iter().any(|l| !l.2.is_empty());
            let opens = if formats { FORMATS } else { LABELS };
            out.extend(record(&[opens, long.len().to_string().as_bytes()].concat()));
            for (column, label, format) in long {
                let name = columns.get(*column as usize - 1).map_or("none", |c| c.0);
                let mut lens = vec![*column, name.len() as u16, label.len() as u16];
                if formats {
                    lens.extend([format.len() as u16, 0])
                }
                lens.iter().for_each(|n| out.extend(n.to_be_bytes()));
                out.extend(name.bytes().chain(label.bytes()).chain(format.bytes()))
            }
            out.resize(out.len().div_ceil(80) * 80, b' ');
        }
        let count = count.map_or(String::new(), |n| format!("{n:>15}"));
        out.extend(record(&[ROWS_8, count.as_bytes()].concat()));
        rows.iter().for_each(|row| out.extend(row));
        out.resize(out.len().div_ceil(80) * 80, b' ');
        out
    }
    #[test]
    fn reads_version_8() {
        let columns = [
            ("identifier_of_the_observation", 1, 8, ""),
            ("day", 1, 4, "USERFMT"),
            ("a_word_with_a_long_name_of_32_by", 2, 5, "$5"),
        ];
        let rows: Vec<_> = (0..7).map(row).collect();
        let label = "l".repeat(300);
        // No long labels, labels alone, and a format that makes a date of a number.
        let none: &[(u16, &str, &str)] = &[];
        let labels = [(3, label.as_str(), ""), (1, "one", "")];
        let formats = [(1, label.as_str(), ""), (2, "", "E8601DA")];
        for (long, kind) in [
            (none, Kind::Double),
            (&labels, Kind::Double),
            (&formats, Kind::Date),
        ] {
            for count in [Some(7), None] {
                let file = file_8(&columns, long, &rows, count);
                let l = open(&file).unwrap();
                assert_eq!((l.format, l.rows, l.row), (Format::Xpt, 7, 17));
                let names: Vec<_> = l.columns.iter().map(|c| c.name.as_str()).collect();
                assert_eq!(names, columns.map(|c| c.0));
                let kinds: Vec<_> = l.columns.iter().map(|c| c.kind.clone()).collect();
                assert_eq!(kinds, [Kind::Double, kind.clone(), Kind::Text]);
                let starts: Vec<_> = l.columns.iter().map(|c| c.start).collect();
                assert_eq!(starts, [0, 8, 12]);
                let at = (l.start + 6 * 17) as usize;
                assert_eq!(l.show(&l.columns[2], &file[at + 12..at + 17]), "w6");
            }
        }
        // The count says which rows of blanks are rows: without it, the last ones are not.
        let text = [("a", 2u16, 30u16, "$30")];
        let blank = |n: usize| vec![vec![b' '; 30]; n];
        assert_eq!(
            open(&file_8(&text, none, &blank(5), Some(5))).unwrap().rows,
            5
        );
        assert_eq!(
            open(&file_8(&text, none, &blank(5), Some(4))).unwrap().rows,
            4
        );
        assert_eq!(open(&file_8(&text, none, &blank(5), None)).unwrap().rows, 3);
        assert_eq!(open(&file_8(&text, none, &[], Some(0))).unwrap().rows, 0);
        // A count of more rows than there are, of fewer than a record less, and rows that
        // are followed by something else than blanks.
        assert!(open(&file_8(&text, none, &blank(5), Some(6))).is_none());
        assert!(open(&file_8(&text, none, &blank(5), Some(2))).is_none());
        let mut word = blank(5);
        word[4][29] = b'x';
        assert!(open(&file_8(&text, none, &word, Some(4))).is_none());
        // A format of a column that is not there, and labels that are cut short.
        let stray = [(9, "", "DATE")];
        let mut file = file_8(&columns, &stray, &rows, Some(7));
        assert!(open(&file).is_none());
        file = file_8(&columns, &labels, &rows, Some(7));
        let labels_at = (640 + 3 * 140usize).div_ceil(80) * 80;
        file[labels_at + 48] = b'9';
        assert!(open(&file).is_none());
        // Another table behind the rows that are counted.
        let good = file_8(&text, none, &blank(5), Some(5));
        let mut two = good.clone();
        two.extend(&good[240..]);
        let mut head = |into: &mut [u8], at: u64| {
            into.copy_from_slice(&two[at as usize..at as usize + into.len()]);
            Ok(())
        };
        let mut head = Head::new(two.len() as u64, &mut head);
        assert_eq!(layout(&mut head).unwrap_err(), SEVERAL);
        // Every byte of the header may be anything.
        let good = file_8(&columns, &formats, &rows, Some(7));
        for at in 0..good.len() - 160 {
            for bit in [1u8, 0x80] {
                let mut damaged = good.clone();
                damaged[at] ^= bit;
                if let Some(l) = open(&damaged) {
                    assert!(l.start + l.rows * u64::from(l.row) <= damaged.len() as u64)
                }
            }
        }
    }
    const COLUMNS: [(&str, u16, u16, &str); 3] = [
        ("id", 1, 8, ""),
        ("day", 1, 4, "DATE9"),
        ("word", 2, 5, "$5"),
    ];
    fn row(n: u64) -> Vec<u8> {
        let mut out = ibm(n as f64 + 0.5).to_vec();
        out.extend(&ibm(n as f64)[..4]);
        out.extend(format!("w{n:<4}").bytes());
        out
    }
    #[test]
    fn reads_the_header_and_counts_the_rows() {
        // Rows of 17 bytes: the blanks behind them are never a row more.
        for rows in [0u64, 1, 4, 5, 80, 81, 1000] {
            let file = file(&COLUMNS, &(0..rows).map(row).collect::<Vec<_>>());
            let l = open(&file).unwrap();
            assert_eq!((l.format, l.rows, l.row), (Format::Xpt, rows, 17));
            assert_eq!(l.start % 80, 0);
            let names: Vec<_> = l.columns.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, ["id", "day", "word"]);
            let kinds: Vec<_> = l.columns.iter().map(|c| c.kind.clone()).collect();
            assert_eq!(kinds, [Kind::Double, Kind::Date, Kind::Text]);
            if rows > 0 {
                let at = (l.start + (rows - 1) * 17) as usize;
                let cell = |c: usize| {
                    let column = &l.columns[c];
                    let from = at + column.start as usize;
                    l.show(column, &file[from..from + column.width as usize])
                };
                assert_eq!(cell(0), format!("{}.5", rows - 1));
                assert_eq!(cell(2), format!("w{}", rows - 1));
            }
        }
    }
    #[test]
    fn rows_of_blanks_at_the_end_count_unless_they_may_fill_the_record() {
        let text = [("a", 2u16, 30u16, "$30")];
        let word = |text: &str| format!("{text:<30}").into_bytes();
        // 160 bytes of rows: five of them and ten blanks, or four and forty.
        let rows = |last: &str| [word("a"), word("b"), word(""), word("d"), word(last)];
        assert_eq!(open(&file(&text, &rows("e"))).unwrap().rows, 5);
        assert_eq!(open(&file(&text, &rows(""))).unwrap().rows, 4);
        // A row of blanks before the last 79 bytes is a row.
        let many: Vec<_> = (0..8).map(|_| word("")).collect();
        assert_eq!(open(&file(&text, &many)).unwrap().rows, 6);
        // What is left behind the rows has to be blanks.
        let mut damaged = file(&text, &rows("e"));
        *damaged.last_mut().unwrap() = b'x';
        assert!(open(&damaged).is_none());
        damaged.pop();
        assert!(open(&damaged).is_none());
    }
    #[test]
    fn shows_the_numbers_of_ibm() {
        let l = open(&file(&COLUMNS, &[row(1)])).unwrap();
        let number = |cell: &[u8]| l.show(&l.columns[0], cell);
        for v in [
            0.0,
            1.0,
            -1.0,
            0.1,
            -2.5e-10,
            123_456_789.125,
            f64::from(u32::MAX) * 4096.0,
            7.2e75,
            5.4e-79,
            1.0 / 3.0,
        ] {
            let d = ibm(v);
            assert_eq!(l.number(&l.columns[0], &d), Some(v), "{v}");
        }
        // Fewer bytes hold fewer digits.
        assert_eq!(l.number(&l.columns[1], &ibm(20_000.0)[..4]), Some(20_000.0));
        assert_eq!(l.show(&l.columns[1], &ibm(0.0)[..4]), "1960-01-01");
        // A missing value is its letter and zeros.
        assert_eq!(number(&[b'.', 0, 0, 0, 0, 0, 0, 0]), ".");
        assert_eq!(number(&[b'_', 0, 0, 0, 0, 0, 0, 0]), "._");
        assert_eq!(number(&[b'Z', 0, 0, 0, 0, 0, 0, 0]), ".Z");
        assert_eq!(l.number(&l.columns[0], &[b'A', 0, 0, 0, 0, 0, 0, 0]), None);
        // With anything behind the letter it is a number: 16 to the power of 1, in 1/256.
        assert_eq!(
            l.number(&l.columns[0], &[b'A', 1, 0, 0, 0, 0, 0, 0]),
            Some(0.0625)
        );
    }
    #[test]
    fn refuses_what_it_does_not_know() {
        let good = file(&COLUMNS, &[row(1), row(2)]);
        let laid = |file: &[u8]| {
            let size = file.len() as u64;
            Laid::open(size, |into: &mut [u8], at| {
                into.copy_from_slice(&file[at as usize..at as usize + into.len()]);
                Ok(())
            })
            .map(|_| ())
        };
        assert!(laid(&good).is_ok());
        // Another table behind the first one. The scan finds it wherever its rows end.
        let mut two = good.clone();
        two.extend(&good[240..]);
        assert!(laid(&two).is_err());
        let mut whole = open(&good).unwrap();
        whole.size = two.len() as u64;
        let mut read = |into: &mut [u8], at: u64| {
            into.copy_from_slice(&two[at as usize..at as usize + into.len()]);
            Ok(())
        };
        assert_eq!(alone(&whole, &mut read), Err(SEVERAL));
        whole.size = good.len() as u64;
        assert_eq!(alone(&whole, &mut read), Ok(()));
        // The headers of version 8 with those of version 5.
        let mut later = good.clone();
        later[..48].copy_from_slice(LIBRARY_8);
        assert!(laid(&later).is_err());
        // A type that is none, and a header cut short.
        let names = 8 * 80;
        let mut kind = good.clone();
        kind[names + 1] = 3;
        assert!(open(&kind).is_none());
        for len in [0, 79, 80, 640, names + 419, names + 480] {
            assert!(open(&good[..len]).is_none(), "{len}");
        }
        // Every byte of the header may be anything: no panic, and no rows outside the file.
        for at in 0..names + 500 {
            for bit in [1u8, 0x80] {
                let mut damaged = good.clone();
                damaged[at] ^= bit;
                if let Some(l) = open(&damaged) {
                    assert!(l.start + l.rows * u64::from(l.row) <= damaged.len() as u64)
                }
            }
        }
    }
}
