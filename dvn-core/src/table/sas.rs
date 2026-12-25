//! The layout of SAS files (sas7bdat).
//!
//! A file is a header and pages of one size. The first pages describe the table in pieces
//! called subheaders. The last of these pages may hold the first rows. Then come pages of
//! rows only, and at the end perhaps pages with amendments to the description.
//!
//! In a compressed file each row is a subheader of its own, and the first ones may be on
//! the page that ends the description. Where a row is follows from the pages before it.
use super::layout::{
    Answer, Block, COLUMNS, COMPRESSED, CUT, Column, Format, HEADER, Head, Kind, Layout, named,
    runs, uint,
};
use super::packed::{Packed, Scheme};

const MAGIC: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xc2, 0xea, 0x81, 0x60];
/// SAS allows 32 bytes. Names could otherwise share their bytes and fill the memory.
const NAME: u16 = 256;
/// Bits of a page type that say what the page holds, without the one for deleted rows.
const HOLDS: u64 = 0x0f00;
/// The bit of a page that holds something else, such as an index. SAS puts those between
/// the pages of compressed files.
const OTHER: u64 = 0x8000;

/// Longer pages of a compressed file are not read, since one is held as a whole.
const PAGE: u64 = 4 << 20;

/// How a file writes its numbers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Numbers {
    pub big: bool,
    /// Bytes of a length or offset: 4 or 8.
    pub int: usize,
}
impl Numbers {
    pub fn short(self, d: &[u8], at: usize) -> Answer<u16> {
        uint(self.big, d, at, 2).map(|n| n as u16).ok_or(CUT)
    }
    pub fn int(self, d: &[u8], at: usize) -> Answer<u64> {
        uint(self.big, d, at, self.int).ok_or(CUT)
    }
    /// What the first bytes of a subheader say it is. Short signatures are long ones
    /// without the upper half.
    fn sign(self, d: &[u8]) -> Answer<i64> {
        let sign = self.int(d, 0)?;
        Ok(match self.int {
            4 => i64::from(sign as u32 as i32),
            _ => sign as i64,
        })
    }
    /// Whether a subheader describes the table. On the page that ends the description,
    /// only this tells it from a row that was stored as it is.
    pub fn describes(self, d: &[u8]) -> bool {
        self.sign(d).is_ok_and(|sign| {
            matches!(sign, -4..=-1 | -1024 | -1026)
                || has(sign, 0xf7f7_f7f7)
                || has(sign, 0xf6f6_f6f6)
        })
    }
    /// Bytes of a page before its pointers, and of a pointer.
    pub fn lead(self) -> usize {
        if self.int == 8 { 40 } else { 24 }
    }
    pub fn step(self) -> usize {
        3 * self.int
    }
}
fn has(sign: i64, half: u32) -> bool {
    sign as u32 == half || (sign >> 32) as u32 == half
}
/// Text by the number of its block, and its offset and length there.
type Text = [u16; 3];
/// What the subheaders say.
#[derive(Default)]
struct Table {
    row: u64,
    rows: u64,
    deleted: u64,
    count: u64,
    /// All blocks of text one after another, and where each of them is.
    words: Vec<u8>,
    blocks: Vec<(usize, usize)>,
    names: Vec<Text>,
    /// Start in the row, width and type of each column.
    places: Vec<(u64, u64, u8)>,
    formats: Vec<Text>,
    /// What is only of use for a compressed file, which other readers refuse.
    packed: Option<Rows>,
}
/// What the pages of a compressed file say besides its columns.
#[derive(Default)]
struct Rows {
    scheme: Option<Scheme>,
    /// Whether a row was seen.
    seen: bool,
    /// Where the page is, and all subheaders that describe the table.
    page: u64,
    parts: Vec<std::ops::Range<u64>>,
}
impl Table {
    /// Take in the subheader `d`. Of an amendment only text is of use: what refers to it
    /// is changed where it was.
    fn add(&mut self, n: Numbers, d: &[u8], amends: bool) -> Answer<()> {
        let int = n.int;
        if d.len() < int {
            return Ok(());
        }
        let sign = n.sign(d)?;
        let has = |half| has(sign, half);
        // Column names and places each end with 12 bytes that belong to no column.
        let list = d.len().saturating_sub(2 * int + 12);
        if amends && sign != -3 {
            return Ok(());
        }
        if has(0xf7f7_f7f7) {
            self.row = n.int(d, 5 * int)?;
            // This count includes deleted rows, which keep their place in the file.
            self.rows = n.int(d, 6 * int)?;
            self.deleted = n.int(d, 7 * int)?;
        } else if has(0xf6f6_f6f6) {
            self.count = n.int(d, int)?;
        } else if sign == -3 {
            let marked = |mark: &[u8; 8]| d[..d.len().min(200)].windows(8).any(|w| w == mark);
            let scheme = match self.blocks.is_empty() {
                true if marked(b"SASYZCRL") => Some(Scheme::Runs),
                true if marked(b"SASYZCR2") => Some(Scheme::Ross),
                _ => None,
            };
            if scheme.is_some() {
                self.packed.as_mut().ok_or(COMPRESSED)?.scheme = scheme
            }
            // Pointers to the same bytes over and over must not fill the memory.
            if self.words.len() + d.len() > HEADER as usize {
                return Err(CUT);
            }
            let start = self.words.len();
            self.words.extend_from_slice(&d[int..]);
            self.blocks.push((start, self.words.len()));
        } else if sign == -1 {
            for at in (0..list / 8).map(|i| int + 8 + 8 * i) {
                self.names
                    .push([n.short(d, at)?, n.short(d, at + 2)?, n.short(d, at + 4)?]);
                room(&self.names)?;
            }
        } else if sign == -4 {
            for at in (0..list / (int + 8)).map(|i| int + 8 + (int + 8) * i) {
                let width = uint(n.big, d, at + int, 4).ok_or(CUT)?;
                let kind = *d.get(at + int + 6).ok_or(CUT)?;
                self.places.push((n.int(d, at)?, width, kind));
                room(&self.places)?;
            }
        } else if sign == -1026 {
            let at = 3 * int + 22;
            self.formats
                .push([n.short(d, at)?, n.short(d, at + 2)?, n.short(d, at + 4)?]);
            room(&self.formats)?;
        }
        Ok(())
    }
    /// Whether a name or format is in a block that has not been seen.
    fn lacks_text(&self) -> bool {
        self.names
            .iter()
            .chain(&self.formats)
            .any(|&[block, _, len]| len != 0 && usize::from(block) >= self.blocks.len())
    }
    fn text(&self, [block, at, len]: Text) -> Answer<&[u8]> {
        if len == 0 {
            return Ok(&[]);
        }
        let (start, end) = *self.blocks.get(usize::from(block)).ok_or(CUT)?;
        let start = start + usize::from(at);
        let stop = start + usize::from(len);
        if len > NAME || stop > end {
            return Err(CUT);
        }
        self.words.get(start..stop).ok_or(CUT)
    }
    fn columns(&self) -> Answer<Vec<Column>> {
        let count = self.places.len();
        if count == 0 || self.count != count as u64 || self.names.len() != count {
            return Err("columns are missing");
        }
        let mut columns = Vec::with_capacity(count);
        for (i, &(start, width, kind)) in self.places.iter().enumerate() {
            if start.checked_add(width).is_none_or(|end| end > self.row) {
                return Err("column outside the row");
            }
            // Formats are only for show. Some 32-bit files name a block of text for them that
            // is nowhere, and such a column is shown as a plain number.
            let format = if self.formats.len() == count {
                self.text(self.formats[i]).unwrap_or(&[])
            } else {
                &[]
            };
            columns.push(Column {
                name: named(self.text(self.names[i])?),
                start: start as u32,
                width: width as u32,
                kind: match kind {
                    1 if (2..=8).contains(&width) => numeric(format),
                    2 => Kind::Text,
                    _ => return Err("unknown type of a column"),
                },
            });
        }
        Ok(columns)
    }
}
fn room<T>(list: &[T]) -> Answer<()> {
    if list.len() > COLUMNS {
        Err("too many columns")
    } else {
        Ok(())
    }
}
/// What a number means, from the name of its format.
pub(super) fn numeric(format: &[u8]) -> Kind {
    let name = String::from_utf8_lossy(format).to_ascii_uppercase();
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ' ' | '\0'));
    match name {
        "DATETIME" | "DTWKDATX" | "DATEAMPM" | "MDYAMPM" | "DTDATE" | "DTMONYY" | "DTYEAR"
        | "DTYYQC" | "TOD" | "B8601DN" | "B8601DT" | "B8601DX" | "B8601DZ" | "B8601LX"
        | "E8601DN" | "E8601DT" | "E8601DX" | "E8601DZ" | "E8601LX" | "IS8601DN" | "IS8601DT"
        | "IS8601DZ" | "NLDATM" => Kind::DateTime,
        "TIME" | "TIMEAMPM" | "HHMM" | "HOUR" | "MMSS" | "B8601TM" | "B8601TZ" | "B8601LZ"
        | "E8601TM" | "E8601TZ" | "E8601LZ" | "IS8601TM" | "IS8601TZ" | "NLTIME" => Kind::Time,
        "DATE" | "DAY" | "DOWNAME" | "JULDAY" | "JULIAN" | "MONNAME" | "MONTH" | "MONYY"
        | "NENGO" | "WEEKDATE" | "WEEKDATX" | "WEEKDAY" | "WEEKU" | "WEEKV" | "WEEKW"
        | "WORDDATE" | "WORDDATX" | "YEAR" | "YYMON" | "QTR" | "QTRR" | "B8601DA" | "E8601DA"
        | "IS8601DA" | "NLDATE" | "PDJULG" | "PDJULI" => Kind::Date,
        _ => {
            // These may end with a letter for what stands between the parts.
            let stem = name
                .strip_suffix(['B', 'C', 'D', 'N', 'P', 'S'])
                .unwrap_or(name);
            let known = ["DDMMYY", "MMDDYY", "YYMMDD", "MMYY", "YYMM", "YYQ", "YYQR"];
            if known.contains(&name) || known.contains(&stem) {
                Kind::Date
            } else {
                Kind::Double
            }
        }
    }
}
/// Type, number of blocks and number of subheaders, from the last 8 bytes of a page header.
pub(super) fn page(n: Numbers, d: &[u8]) -> Answer<(u64, usize, usize)> {
    let short = |at| n.short(d, at);
    Ok((short(0)?.into(), short(2)?.into(), short(4)?.into()))
}

/// What the first bytes of a file say about its pages.
struct Frame {
    n: Numbers,
    /// Where the pages start, their size and how many there are.
    start: u64,
    size: u64,
    pages: u64,
}
fn frame(file: &mut Head<'_>) -> Answer<Frame> {
    // A file of another format may be shorter than the header of this one.
    if file.size < 16 || file.upto(16)?[..16] != MAGIC {
        return Err("not a SAS file");
    }
    let head = file.upto(288)?;
    let wide = head[32] == 0x33;
    let shift = if head[35] == 0x33 { 4 } else { 0 };
    let n = Numbers {
        big: head[37] != 1,
        int: if wide { 8 } else { 4 },
    };
    let start = uint(n.big, head, 196 + shift, 4).ok_or(CUT)?;
    let size = uint(n.big, head, 200 + shift, 4).ok_or(CUT)?;
    let pages = n.int(head, 204 + shift)?;
    if !(1024..=1 << 20).contains(&start) || !(1024..=16 << 20).contains(&size) {
        return Err("unknown sizes of header or pages");
    }
    // Without its last pages a file has fewer rows than it says, and no one knows which.
    if pages
        .checked_mul(size)
        .and_then(|n| n.checked_add(start))
        .is_none_or(|end| end > file.size)
    {
        return Err("file is cut short");
    }
    Ok(Frame {
        n,
        start,
        size,
        pages,
    })
}
pub(super) fn layout(file: &mut Head<'_>) -> Answer<Layout> {
    let Frame {
        n,
        start,
        size,
        pages,
    } = frame(file)?;
    let lead = n.lead() as u64;
    let offset = |page: u64| start + page * size;
    let mut table = Table::default();
    let mut early = None;
    let mut next = 0;
    while next < pages && early.is_none() {
        let at = offset(next);
        let (kind, blocks, count) = page(n, &file.peek::<8>(at + lead - 8)?)?;
        match kind & HOLDS {
            0x100 => break,
            0 | 0x200 | 0x400 => {}
            _ => return Err("unknown type of a page"),
        }
        let d = &file.upto(at + size)?[at as usize..][..size as usize];
        let free = describe(&mut table, n, d, lead as usize, count, false)?;
        if kind & HOLDS == 0x200 {
            let rows = blocks.checked_sub(count).ok_or(CUT)? as u64;
            early = Some((at, free, rows));
        }
        next += 1;
    }
    if table.row == 0 || table.row > size {
        return Err("no length of a row");
    }
    let (row, rows) = (table.row, table.rows);
    let early: Vec<Block> = match early {
        Some((at, free, count)) if count > 0 => {
            if count > rows || free.start as u64 + count * row > free.end as u64 {
                return Err("rows do not fit the page that ends the header");
            }
            vec![Block {
                first_row: 0,
                offset: at + free.start as u64,
                rows: count,
            }]
        }
        _ => Vec::new(),
    };
    let start_row = early.first().map_or(0, |b| b.rows);
    // Every row takes one bit more, which marks deleted rows.
    let per_page = (size - lead) * 8 / (row * 8 + 1);
    if !(1..=65_535).contains(&per_page) {
        return Err("no rows fit a page");
    }
    // The pages must hold the rows that the header counts. The last one tells most: with a
    // page of something else between the rows it would not end where it should.
    let rest = rows - start_row;
    let mut after = next;
    if rest > 0 {
        let last = (rest - 1) / per_page;
        if last >= pages - next {
            return Err("more rows than pages for them");
        }
        after = next + last + 1;
        for (page_, want) in [(0, rest.min(per_page)), (last, rest - last * per_page)] {
            let (kind, blocks, count) = page(n, &file.peek::<8>(offset(next + page_) + lead - 8)?)?;
            if kind & HOLDS != 0x100 || count != 0 || blocks as u64 != want {
                return Err("pages of rows are not regular");
            }
        }
    }
    // New names and formats are in the amendments behind the rows.
    while after < pages && table.lacks_text() {
        let Ok(d) = file.piece(offset(after), size as usize) else {
            break;
        };
        let (kind, _, count) = page(n, &d[lead as usize - 8..])?;
        if kind & HOLDS != 0x400 {
            break;
        }
        if describe(&mut table, n, &d, lead as usize, count, true).is_err() {
            break;
        }
        after += 1;
    }
    let columns = table.columns()?;
    Ok(Layout {
        format: Format::Sas,
        size: file.size,
        big_endian: n.big,
        runs: runs(&columns, row as u32)?,
        columns,
        row: row as u32,
        rows,
        start: offset(next),
        start_row,
        page: size as u32,
        lead: lead as u32,
        per_page: per_page as u32,
        early,
        deleted: table.deleted,
        gone: [].into(),
    })
}
/// The rows that the pages mark as deleted, by their numbers among all rows, in ascending
/// order. A page with such rows has a bit in its type, and behind its rows one bit for each
/// of them, the highest of a byte first. How far behind is a number in the head of the
/// page. None if the marks are not where this finds them, or if they are not as many as
/// the header counts: then nobody knows which rows are deleted.
pub(super) fn gone(
    layout: &Layout,
    read: &mut dyn FnMut(&mut [u8], u64) -> crate::Result<()>,
) -> Answer<Option<Vec<u64>>> {
    let (page, lead, row) = (
        u64::from(layout.page),
        layout.lead as usize,
        u64::from(layout.row),
    );
    // Where that number is depends on the width of the numbers of the file.
    let pointer = match lead {
        24 => 12,
        40 => 24,
        _ => return Ok(None),
    };
    if page == 0 || layout.early.len() > 1 || layout.deleted > layout.rows {
        return Ok(None);
    }
    let mut gone = Vec::new();
    let mut head = [0; 40];
    // One page: where it starts, where its rows start, and which rows they are.
    let mut see = |at: u64, rows_at: u64, first: u64, count: u64| -> Answer<bool> {
        if at.checked_add(page).is_none_or(|end| end > layout.size) {
            return Ok(false);
        }
        read(&mut head[..lead], at).map_err(|_| "file cannot be read")?;
        let number = |from, len| uint(layout.big_endian, &head, from, len).unwrap_or(0);
        if number(lead - 8, 2) & 0x80 == 0 {
            return Ok(true);
        }
        let marks = rows_at + count * row + number(pointer, 4);
        let len = count.div_ceil(8);
        if marks + len > at + page {
            return Ok(false);
        }
        let mut bits = vec![0; len as usize];
        read(&mut bits, marks).map_err(|_| "file cannot be read")?;
        let marked = |n: &u64| bits[(n / 8) as usize] & 0x80 >> (n % 8) != 0;
        gone.extend((0..count).filter(marked).map(|n| first + n));
        Ok(true)
    };
    // The rows before the regular pages are on the page before those.
    if let Some(b) = layout.early.first() {
        let Some(at) = layout.start.checked_sub(page) else {
            return Ok(None);
        };
        if !see(at, b.offset, b.first_row, b.rows)? {
            return Ok(None);
        }
    }
    let (mut first, mut at) = (layout.start_row, layout.start);
    while first < layout.rows {
        let count = u64::from(layout.per_page).min(layout.rows - first);
        if !see(at, at + lead as u64, first, count)? {
            return Ok(None);
        }
        first += count;
        at += page
    }
    Ok(Some(gone).filter(|gone| gone.len() as u64 == layout.deleted))
}
/// The columns of a compressed file, and what is needed to find its rows.
pub(super) fn packed(file: &mut Head<'_>) -> Answer<Packed> {
    let Frame {
        n,
        start,
        size,
        pages,
    } = frame(file)?;
    if size > PAGE {
        return Err("compressed, with pages of more than 4 MiB");
    }
    let lead = n.lead();
    let offset = |page: u64| start + page * size;
    let ahead =
        |file: &mut Head<'_>, at: u64| page(n, &file.peek::<8>(offset(at) + lead as u64 - 8)?);
    let mut table = Table {
        packed: Some(Rows::default()),
        ..Table::default()
    };
    let seen = |table: &Table| table.packed.as_ref().is_some_and(|rows| rows.seen);
    let mut first = 0;
    while first < pages {
        let (kind, _, count) = ahead(file, first)?;
        if kind & OTHER == 0 {
            if !matches!(kind & HOLDS, 0 | 0x400) {
                return Err("compressed, but with pages of plain rows");
            }
            let at = offset(first);
            let d = &file.upto(at + size)?[at as usize..][..size as usize];
            table.packed.get_or_insert_default().page = at;
            describe(&mut table, n, d, lead, count, false)?;
            if seen(&table) {
                break;
            }
        }
        first += 1;
    }
    let (row, rows) = (table.row, table.rows);
    if row == 0 || row > size {
        return Err("no length of a row");
    }
    // Every row takes a pointer.
    if rows
        .checked_mul(n.step() as u64)
        .is_none_or(|n| n > file.size)
    {
        return Err("more rows than pages for them");
    }
    let mut end = pages;
    while end > first + 1 {
        let (kind, ..) = ahead(file, end - 1)?;
        if kind & (HOLDS | OTHER) != 0x400 {
            break;
        }
        end -= 1
    }
    let found = table.packed.take().unwrap_or_default();
    table.packed = Some(Rows::default());
    for after in end..pages {
        if !table.lacks_text() {
            break;
        }
        let Ok(d) = file.piece(offset(after), size as usize) else {
            break;
        };
        let (_, _, count) = page(n, &d[lead - 8..])?;
        if describe(&mut table, n, &d, lead, count, true).is_err() {
            break;
        }
    }
    let columns = table.columns()?;
    if columns.iter().any(|c| c.width == 0) {
        return Err("column without bytes");
    }
    Ok(Packed {
        layout: Layout {
            format: Format::Sas,
            size: file.size,
            big_endian: n.big,
            columns,
            row: row as u32,
            rows,
            // No row is where arithmetic finds it.
            start: file.size,
            start_row: 0,
            page: 0,
            lead: 0,
            per_page: 0,
            early: Vec::new(),
            deleted: table.deleted,
            gone: [].into(),
            runs: [].into(),
        },
        scheme: found.scheme.ok_or("compressed in an unknown way")?,
        numbers: n,
        start,
        size,
        pages,
        first,
        parts: found.parts,
        tail: offset(end),
    })
}
/// Take in the `count` subheaders of the page `d`.
/// Returns the room between them and the pointers to them, where rows may be.
fn describe(
    table: &mut Table,
    n: Numbers,
    d: &[u8],
    lead: usize,
    count: usize,
    amends: bool,
) -> Answer<std::ops::Range<usize>> {
    let step = n.step();
    let end = lead + count * step;
    let pointers = d.get(lead..end).ok_or(CUT)?;
    let mut low = d.len();
    for p in pointers.chunks_exact(step) {
        let (at, len) = (n.int(p, 0)?, n.int(p, n.int)?);
        let packed = p[2 * n.int];
        if len == 0 || packed == 1 {
            continue;
        }
        if packed == 4 {
            table.packed.as_mut().ok_or(COMPRESSED)?.seen = true;
            continue;
        }
        let stop = at.checked_add(len).filter(|stop| *stop <= d.len() as u64);
        let (at, stop) = (at as usize, stop.ok_or(CUT)? as usize);
        low = low.min(at);
        let d = &d[at..stop];
        if let Some(rows) = table.packed.as_mut().filter(|_| !amends) {
            if d.len() as u64 == table.row && !n.describes(d) {
                rows.seen = true;
                continue;
            }
            rows.parts
                .push(rows.page + at as u64..rows.page + stop as u64)
        }
        table.add(n, d, amends)?;
    }
    // Rows start at a multiple of 8 bytes.
    Ok(end.next_multiple_of(8)..low)
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::layout::tests::{cell, damage, open, put};
    use super::*;

    const SIZE: usize = 2048;
    /// A small table: a number, a short number, a date and text.
    #[derive(Clone, Copy, Debug)]
    pub struct Sample {
        pub big: bool,
        pub wide: bool,
        pub rows: u64,
        /// Rows on the page that ends the header, or none and no such page.
        pub early: Option<u64>,
        pub amended: bool,
        pub mark: &'static [u8],
    }
    pub const SAMPLE: Sample = Sample {
        big: false,
        wide: true,
        rows: 100,
        early: Some(5),
        amended: true,
        mark: b"",
    };
    /// Name, format, start, width and type. The last bytes of a row belong to none.
    const COLUMNS: [(&str, &str, u64, u64, u8); 4] = [
        ("value", "BEST", 0, 8, 1),
        ("day", "YYMMDDN", 8, 4, 1),
        ("name", "$", 15, 6, 2),
        ("small", "", 12, 3, 1),
    ];
    pub const ROW: usize = 24;
    impl Sample {
        pub fn int(&self) -> usize {
            if self.wide { 8 } else { 4 }
        }
        pub fn lead(&self) -> usize {
            if self.wide { 40 } else { 24 }
        }
        pub fn sign(&self, sign: i64, len: usize) -> Vec<u8> {
            let mut d = vec![0; len];
            put(&mut d, self.big, 0, sign as u64, self.int());
            d
        }
        pub fn row(&self, row: u64) -> [u8; ROW] {
            let mut d = [0; ROW];
            for (start, width, v) in [(0, 8, row as f64 / 4.0), (8, 4, row as f64), (12, 3, 7.0)] {
                let mut all = [0; 8];
                put(&mut all, self.big, 0, v.to_bits(), 8);
                let from = if self.big { 0 } else { 8 - width };
                d[start..start + width].copy_from_slice(&all[from..from + width]);
            }
            d[15..21].copy_from_slice(format!("r{row:<5}").as_bytes());
            d
        }
        fn page(&self, kind: u64, subs: &[Vec<u8>], rows: std::ops::Range<u64>) -> Vec<u8> {
            let (int, lead) = (self.int(), self.lead());
            let mut d = vec![0; SIZE];
            let count = subs.len() as u64;
            let blocks = count + rows.end - rows.start;
            put(&mut d, self.big, lead - 8, kind, 2);
            put(&mut d, self.big, lead - 6, blocks, 2);
            put(&mut d, self.big, lead - 4, count, 2);
            let (mut at, mut end) = (lead, SIZE);
            for sub in subs {
                end = (end - sub.len()) / 8 * 8;
                d[end..end + sub.len()].copy_from_slice(sub);
                put(&mut d, self.big, at, end as u64, int);
                put(&mut d, self.big, at + int, sub.len() as u64, int);
                at += 3 * int;
            }
            at = at.next_multiple_of(8);
            for row in rows {
                d[at..at + ROW].copy_from_slice(&self.row(row));
                at += ROW;
            }
            assert!(at <= end);
            d
        }
        pub fn subs(&self) -> Vec<Vec<u8>> {
            let (big, int) = (self.big, self.int());
            let mark = if self.wide {
                0xf7f7_f7f7 << 32
            } else {
                0xf7f7_f7f7
            };
            let mut size = self.sign(mark, 16 * int);
            put(&mut size, big, 5 * int, ROW as u64, int);
            put(&mut size, big, 6 * int, self.rows, int);
            let mark = if self.wide {
                0xf6f6_f6f6 << 32
            } else {
                0xf6f6_f6f6
            };
            let mut count = self.sign(mark, 3 * int);
            put(&mut count, big, int, 4, int);
            let mut words = self.sign(-3, 200);
            words[int + 12..][..self.mark.len()].copy_from_slice(self.mark);
            let mut names = self.sign(-1, 2 * int + 12 + 4 * 8);
            let mut places = self.sign(-4, 2 * int + 12 + 4 * (int + 8));
            let mut formats = vec![];
            let mut at = 28;
            for (i, (name, format, start, width, kind)) in COLUMNS.into_iter().enumerate() {
                let mut word = |out: &mut [u8], to: usize, word: &str| {
                    words[int + at..][..word.len()].copy_from_slice(word.as_bytes());
                    put(out, big, to + 2, at as u64, 2);
                    put(out, big, to + 4, word.len() as u64, 2);
                    at += word.len().next_multiple_of(4);
                };
                word(&mut names, int + 8 + 8 * i, name);
                let mut d = self.sign(-1026, 3 * int + 34);
                word(&mut d, 3 * int + 22, format);
                formats.push(d);
                let to = int + 8 + (int + 8) * i;
                put(&mut places, big, to, start, int);
                put(&mut places, big, to + int, width, 4);
                places[to + int + 6] = kind;
            }
            let mut subs = vec![size, count, words, names, places];
            subs.extend(formats);
            subs
        }
        pub fn write(&self) -> Vec<u8> {
            let shift = if self.wide { 4 } else { 0 };
            let mut out = vec![0; 1024];
            out[..16].copy_from_slice(&MAGIC);
            out[32] = if self.wide { 0x33 } else { 0x22 };
            out[35] = out[32];
            out[37] = u8::from(!self.big);
            put(&mut out, self.big, 196 + shift, 1024, 4);
            put(&mut out, self.big, 200 + shift, SIZE as u64, 4);
            let subs = self.subs();
            let mut row = 0;
            if let Some(early) = self.early {
                out.extend(self.page(0, &subs[..3], 0..0));
                out.extend(self.page(0x200, &subs[3..], 0..early));
                row = early;
            } else {
                out.extend(self.page(0, &subs, 0..0));
            }
            let per_page = ((SIZE - self.lead()) * 8 / (ROW * 8 + 1)) as u64;
            while row < self.rows {
                let end = self.rows.min(row + per_page);
                out.extend(self.page(0x100, &[], row..end));
                row = end;
            }
            if self.amended {
                out.extend(self.page(0x400, &[], 0..0));
            }
            let pages = ((out.len() - 1024) / SIZE) as u64;
            put(&mut out, self.big, 204 + shift, pages, self.int());
            out
        }
    }
    #[test]
    fn reads_all_kinds_of_files() {
        for bits in 0..16 {
            let sample = Sample {
                big: bits & 1 != 0,
                wide: bits & 2 != 0,
                early: (bits & 4 != 0).then_some(5),
                amended: bits & 8 != 0,
                ..SAMPLE
            };
            let file = sample.write();
            let l = open(&file).unwrap();
            assert_eq!((l.rows, l.row, l.lead as usize), (100, 24, sample.lead()));
            assert_eq!(l.start_row, sample.early.unwrap_or(0));
            assert_eq!(l.big_endian, sample.big);
            let names: Vec<_> = l.columns.iter().map(|c| c.name.as_str()).collect();
            assert_eq!(names, ["value", "day", "name", "small"]);
            assert_eq!(l.columns[1].kind, Kind::Date);
            let runs: Vec<_> = l.runs.iter().map(|r| (r.width, r.count)).collect();
            assert_eq!(runs, [(8, 1), (4, 1), (3, 1), (6, 1), (3, 1)]);
            for row in 0..100 {
                let at = l.offset_of(row).unwrap() as usize;
                assert_eq!(file[at..at + ROW], sample.row(row));
            }
            let show = |c| l.show(&l.columns[c], cell(&l, &file, 61, c));
            assert_eq!([show(0), show(1)], ["15.25", "1960-03-02"]);
            assert_eq!([show(2), show(3)], ["r61", "7"]);
        }
    }
    #[test]
    fn reads_tables_without_pages_of_rows() {
        for rows in [0, 5] {
            let sample = Sample {
                rows,
                early: Some(rows),
                ..SAMPLE
            };
            let l = open(&sample.write()).unwrap();
            assert_eq!((l.rows, l.start_row), (rows, rows));
        }
    }
    #[test]
    fn refuses_what_arithmetic_cannot_find() {
        for mark in [b"SASYZCRL", b"SASYZCR2"] {
            assert!(open(&Sample { mark, ..SAMPLE }.write()).is_none());
        }
        let file = SAMPLE.write();
        let changed = |at: usize, value: u64, len: usize| {
            let mut file = file.clone();
            put(&mut file, false, at, value, len);
            open(&file)
        };
        let first = 1024 + 2 * SIZE + 32;
        assert!(changed(first, 0x180, 2).is_some(), "deleted rows");
        assert!(changed(first, 0x400, 2).is_none(), "no page of rows");
        assert!(changed(first + 2, 3, 2).is_none(), "too few rows");
        assert!(changed(208, 2, 8).is_none(), "too few pages");
        assert!(changed(208, 99, 8).is_none(), "too many pages");
        // More rows than any file has.
        let sign = SAMPLE.sign(0xf7f7_f7f7 << 32, 8);
        let at = (1024..file.len()).find(|at| file[*at..at + 8] == sign[..]);
        for rows in [u64::MAX, u64::MAX - 100, 1 << 63] {
            assert!(changed(at.unwrap() + 48, rows, 8).is_none());
        }
        // An amendment between the pages of rows.
        let mut file = file.clone();
        let page = file[first - 32 + SIZE..][..SIZE].to_vec();
        file.extend(page);
        file[first + SIZE + 1] = 4;
        put(&mut file, false, 208, 5, 8);
        assert!(open(&file).is_none());
    }
    #[test]
    fn finds_names_in_amendments() {
        let mut file = SAMPLE.write();
        let sign = SAMPLE.sign(-1, 8);
        let first = 1024 + SIZE;
        let at = (first + 200..file.len())
            .find(|at| file[*at..at + 8] == sign[..])
            .unwrap();
        put(&mut file, false, at + 16, 1, 2);
        assert!(open(&file).is_none());
        let start = file.len() - SIZE;
        let mut words = SAMPLE.sign(-3, 100);
        words[8 + 28..][..5].copy_from_slice(b"fresh");
        file.truncate(start);
        file.extend(SAMPLE.page(0x400, &[SAMPLE.sign(-1, 60), words], 0..0));
        let l = open(&file).unwrap();
        assert_eq!((l.columns[0].name.as_str(), l.columns.len()), ("fresh", 4));
        assert_eq!(l.columns[1].name, "day");
    }
    #[test]
    fn does_without_formats() {
        let mut file = SAMPLE.write();
        let sign = SAMPLE.sign(-1026, 8);
        // Let every format name a block of text that is not there.
        for at in 0..file.len() - 48 {
            if file[at..at + 8] == sign[..] {
                put(&mut file, false, at + 46, 1, 2);
            }
        }
        assert_eq!(open(&file).unwrap().columns[1].kind, Kind::Double);
    }
    #[test]
    fn survives_damage() {
        for (big, wide) in [(false, true), (true, false)] {
            let file = Sample {
                big,
                wide,
                ..SAMPLE
            }
            .write();
            damage(&file, 1024 + 2 * SIZE + 64);
        }
    }
    #[test]
    fn knows_formats() {
        for (name, kind) in [
            ("DATE", Kind::Date),
            ("yymmdd10.", Kind::Date),
            ("YYMMDDN", Kind::Date),
            ("YYQRS", Kind::Date),
            ("E8601DA", Kind::Date),
            ("DATETIME", Kind::DateTime),
            ("TIME", Kind::Time),
            ("BEST", Kind::Double),
            ("COMMA", Kind::Double),
            ("", Kind::Double),
        ] {
            assert_eq!(numeric(name.as_bytes()), kind, "{name}");
        }
    }
}
