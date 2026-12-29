//! The layout of SAS files (sas7bdat).
//!
//! A file is a header and pages of one size. The first pages describe the table in pieces
//! called subheaders. The last of these pages may hold the first rows. Then come pages of
//! rows only, and at the end perhaps pages with amendments to the description.
//!
//! In a compressed file each row is a subheader of its own, and the first ones may be on
//! the page that ends the description. Where a row is follows from the pages before it.

mod page;

use super::layout::{Answer, Block, COMPRESSED, CUT, Format, Head, Layout, runs, uint};
use super::packed::{Packed, Scheme};
use page::{Text, frame};

pub(super) use page::{Numbers, numeric, page};

/// What the first bytes of a file say about its pages.
struct Frame {
    n: Numbers,
    /// Where the pages start, their size and how many there are.
    start: u64,
    size: u64,
    pages: u64,
}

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
pub(super) mod tests;
