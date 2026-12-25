//! The layout of SAS transport files (xpt), version 5.
//!
//! A file is made of records of 80 bytes. Three of them describe the library, five the
//! table, and then every column has 140 bytes. The rows follow a last header and lie one
//! after another, and blanks fill up the last record. Numbers are in the floating point
//! of IBM mainframes.
//!
//! Nothing in a header says how many rows there are, or whether another table follows the
//! first one. The rows are counted from the size of the file, and `alone` reads all of it
//! to see that it holds one table.
use super::layout::{Answer, COLUMNS, CUT, Column, Format, Head, Kind, Layout, named, runs, uint};
use crate::Result;

const RECORD: u64 = 80;
/// How the record starts that opens a file, and the one that opens a table in it.
pub(crate) const LIBRARY: &[u8] = b"HEADER RECORD*******LIBRARY HEADER RECORD!!!!!!!";
const MEMBER: &[u8] = b"HEADER RECORD*******MEMBER  HEADER RECORD!!!!!!!";
const DESCRIPTOR: &[u8] = b"HEADER RECORD*******DSCRPTR HEADER RECORD!!!!!!!";
const NAMES: &[u8] = b"HEADER RECORD*******NAMESTR HEADER RECORD!!!!!!!";
const ROWS: &[u8] = b"HEADER RECORD*******OBS     HEADER RECORD!!!!!!!";
/// The same of version 8, which has longer names and is not read.
pub(crate) const LIBRARY_8: &[u8] = b"HEADER RECORD*******LIBV8   HEADER RECORD!!!!!!!";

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
pub(super) fn layout(file: &mut Head<'_>) -> Answer<Layout> {
    if file.size < RECORD {
        return Err(NOT);
    }
    let first = file.upto(RECORD)?;
    if first.starts_with(LIBRARY_8) {
        return Err("a transport file of version 8, which is not read");
    }
    if !first.starts_with(LIBRARY) {
        return Err(NOT);
    }
    // The library takes three records. The table follows with its own five: one that
    // opens it, three that describe it, and one that counts its columns.
    let head = file.upto(8 * RECORD)?;
    let record = |n: usize| &head[n * 80..(n + 1) * 80];
    if !record(3).starts_with(MEMBER) || !record(4).starts_with(DESCRIPTOR) {
        return Err("a header is missing");
    }
    if !record(7).starts_with(NAMES) {
        return Err("a header is missing");
    }
    // Bytes for a column: 140, or 136 as a VAX wrote them.
    let each = match digits(&record(3)[73..78])? {
        n @ (136 | 140) => n,
        _ => return Err("columns are described in an unknown way"),
    };
    let count = match digits(&record(7)[48..58])? {
        0 => return Err("no columns"),
        n if n > COLUMNS as u64 => return Err("too many columns"),
        n => n,
    };
    let described = 8 * RECORD + count * each;
    let rows_header = described.div_ceil(RECORD) * RECORD;
    let start = rows_header + RECORD;
    let head = file.upto(start)?;
    if !head[rows_header as usize..].starts_with(ROWS) {
        return Err("a header is missing");
    }
    let mut columns = Vec::with_capacity(count as usize);
    let mut row = 0u32;
    for d in head[8 * RECORD as usize..described as usize].chunks_exact(each as usize) {
        let number = |at, len| uint(true, d, at, len).ok_or(CUT);
        let (kind, width, at) = (number(0, 2)?, number(4, 2)? as u32, number(84, 4)?);
        // The columns lie in their order without a gap, so a row is as long as all of them.
        if at != u64::from(row) {
            return Err("columns are not where they should be");
        }
        let name = named(&d[8..16]);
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
        // At most 65,536 columns of 65,535 bytes.
        row += width;
    }
    let rows = count_rows(file, start, row.into())?;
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
            .any(|r| r.starts_with(MEMBER))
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
        // Version 8.
        let mut later = good.clone();
        later[..48].copy_from_slice(LIBRARY_8);
        assert!(laid(&later).unwrap_err().contains("version 8"));
        // Columns with a gap between them, a type that is none, and a header cut short.
        let names = 8 * 80;
        let mut gap = good.clone();
        gap[names + 140 + 87] = 9;
        assert!(open(&gap).is_none());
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
