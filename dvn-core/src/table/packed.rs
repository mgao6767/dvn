//! The rows of compressed SAS files.
//!
//! Every row is packed on its own, and the pointers at the start of its page say where it
//! is. Which number a row has follows only from counting the rows of all pages before it.
//! So pages are compared first: those within stretches of equal bytes hold equal rows and
//! are left out. The rows of the others are counted from 0 on, without gaps, and compared as
//! those of any other table. The pages that were left out are only counted, up to the
//! last row that is listed, to give the rows their numbers.
use super::{
    diff::{self, ASTRAY, Answer, Number, Plan, Rows, Value, Version},
    layout::{COMPRESSED, Column, Format, Head, Layout},
    sas::{self, Numbers},
    show::Mark,
};
use crate::{Result, diff::Span, list::Entry, report::Report, rows::Text};
use std::ops::Range;

/// How the rows of a file are packed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Scheme {
    /// Runs of one byte (COMPRESS=CHAR).
    Runs,
    /// Ross Data Compression: runs, and copies of what stands before (COMPRESS=BINARY).
    Ross,
}
/// What is known of a compressed file from its start and its last pages.
#[derive(Debug)]
pub(crate) struct Packed {
    /// The columns and the length of a row. It finds no row.
    pub(super) layout: Layout,
    pub(super) scheme: Scheme,
    pub(super) numbers: Numbers,
    /// Where the pages start, their size and how many there are.
    pub(super) start: u64,
    pub(super) size: u64,
    pub(super) pages: u64,
    /// The first page with a row. Only this one and those before it describe the table.
    pub(super) first: u64,
    /// Where those say something about the table.
    pub(super) parts: Vec<Range<u64>>,
    /// Where the pages start that amend the description, behind all rows.
    pub(super) tail: u64,
}
/// Where the rows of a table are.
pub(crate) enum Laid {
    Plain(Layout),
    Packed(Packed),
}
impl Laid {
    /// As `Layout::open`, and for compressed files as well.
    pub fn open(
        size: u64,
        mut read: impl FnMut(&mut [u8], u64) -> Result<()>,
    ) -> std::result::Result<Self, &'static str> {
        match Layout::open(size, &mut read) {
            Err(COMPRESSED) => sas::packed(&mut Head::new(size, &mut read)).map(Self::Packed),
            // The rows that SAS marks as deleted are left out, if their marks are found.
            Ok(mut layout) if layout.deleted != 0 => {
                if let Some(gone) = sas::gone(&layout, &mut read)? {
                    layout.rows -= gone.len() as u64;
                    layout.deleted = 0;
                    layout.gone = gone.into();
                }
                Ok(Self::Plain(layout))
            }
            // No header of a transport file says that it holds one table.
            Ok(layout) if layout.format == Format::Xpt => {
                super::xpt::alone(&layout, &mut read)?;
                Ok(Self::Plain(layout))
            }
            found => found.map(Self::Plain),
        }
    }
}

/// Bytes of the pages after which the number of the next row is kept. To find a row, no
/// more than this is read before it.
const STRIDE: u64 = 256 << 10;

/// Read a stretch. False if the file ends before it does.
fn fill<T: Text>(text: &mut T, bytes: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
    into.clear();
    let mut at = bytes.start;
    while at < bytes.end {
        let part = text.after(at, bytes.end)?;
        if part.is_empty() {
            return Ok(false);
        }
        into.extend_from_slice(part);
        at += part.len() as u64
    }
    Ok(true)
}
impl Packed {
    fn place(&self, page: u64) -> u64 {
        self.start + page * self.size
    }
    /// Find the rows of a page: where they start in it, and how long they are. `d` is the
    /// page, or as much of it as holds all pointers. Returns whether the page marks rows as
    /// deleted, or None if there is anything on it that is not understood.
    fn find(&self, page: u64, d: &[u8], rows: &mut Vec<(u32, u32)>) -> Option<bool> {
        rows.clear();
        let (n, row) = (self.numbers, u64::from(self.layout.row));
        let (lead, step) = (n.lead(), n.step());
        let (kind, _, count) = sas::page(n, d.get(lead - 8..)?).ok()?;
        if kind & 0x8000 != 0 || page < self.first {
            return Some(false);
        }
        let amends = match kind & 0x0f00 {
            0 => false,
            0x400 => true,
            _ => return None,
        };
        let end = lead + count * step;
        let mut taken = 0;
        for p in d.get(lead..end)?.chunks_exact(step) {
            let (at, len) = (n.int(p, 0).ok()?, n.int(p, n.int).ok()?);
            let packed = p[2 * n.int];
            // What is left of the room on the page has a pointer as well.
            if len == 0 || packed == 1 {
                continue;
            }
            let stop = at.checked_add(len).filter(|stop| *stop <= self.size)?;
            if at < end as u64 {
                return None;
            }
            match packed {
                0 if amends => continue,
                0 if page == self.first && n.describes(d.get(at as usize..stop as usize)?) => {
                    continue;
                }
                0 if len == row => {}
                4 if len <= row && !amends => {}
                _ => return None,
            }
            // Many pointers to the same bytes would make a small file hold any number of rows.
            taken += len;
            if taken > self.size {
                return None;
            }
            rows.push((at as u32, len as u32))
        }
        Some(kind & 0x80 != 0)
    }
    /// The same for a page that is read into `d`, as a whole or only as far as needed.
    fn load<T: Text>(
        &self,
        text: &mut T,
        page: u64,
        whole: bool,
        d: &mut Vec<u8>,
        rows: &mut Vec<(u32, u32)>,
    ) -> Result<Option<bool>> {
        let at = self.place(page);
        let lead = self.numbers.lead() as u64;
        let mut len = self.size;
        if !whole && page != self.first {
            if !fill(text, at..at + lead, d)? {
                return Ok(None);
            }
            let Ok((_, _, count)) = sas::page(self.numbers, &d[lead as usize - 8..]) else {
                return Ok(None);
            };
            len = len.min(lead + (count * self.numbers.step()) as u64)
        }
        match fill(text, at..at + len, d)? {
            true => Ok(self.find(page, d, rows)),
            false => Ok(None),
        }
    }
    /// Count the rows of some pages. None if there is anything that is not understood.
    pub fn count<T: Text>(&self, text: &mut T, pages: Range<u64>) -> Result<Option<u64>> {
        let (mut d, mut rows, mut all) = (Vec::new(), Vec::new(), 0);
        for page in pages {
            if self.load(text, page, false, &mut d, &mut rows)?.is_none() {
                return Ok(None);
            }
            all += rows.len() as u64
        }
        Ok(Some(all))
    }
    /// The bytes of the file that some pages take.
    pub fn bytes(&self, pages: &Range<u64>) -> Range<u64> {
        self.place(pages.start)..self.place(pages.end)
    }
    /// The same pages in pieces of about `STRIDE`.
    fn strides(&self, pages: Range<u64>) -> impl Iterator<Item = Range<u64>> + use<> {
        let step = (STRIDE / self.size).max(1);
        let end = pages.end;
        pages
            .step_by(step as usize)
            .map(move |at| at..end.min(at + step))
    }
    /// Whether equal pages hold equal rows, if equal rows have equal values.
    fn like(&self, other: &Self) -> bool {
        self.scheme == other.scheme && self.numbers == other.numbers && self.size == other.size
    }
    /// The pages in which rows may differ. Those between them are equal, one by one.
    fn suspects(&self, new: &Self, ranges: &[Span]) -> Vec<Span> {
        let mut out = Vec::new();
        let (mut p, mut q) = (self.first, new.first);
        let end = (
            self.layout.size..self.layout.size,
            new.layout.size..new.layout.size,
        );
        let mut from = (0, 0);
        for (x, y) in ranges.iter().chain([&end]) {
            if let Some((u, v)) = self.same(new, from.0..x.start, from.1..y.start)
                && u.start >= p
                && v.start >= q
            {
                out.push((p..u.start, q..v.start));
                (p, q) = (u.end, v.end)
            }
            from = (x.end, y.end)
        }
        out.push((p..self.pages.max(p), q..new.pages.max(q)));
        out
    }
    /// The whole pages within two stretches of equal bytes, if they are at the same places
    /// in both. How the first page with rows is read depends on where it is, so it is never
    /// one of them.
    fn same(&self, new: &Self, x: Range<u64>, y: Range<u64>) -> Option<Span> {
        let len = x.end.checked_sub(x.start)?;
        if y.end.checked_sub(y.start)? != len {
            return None;
        }
        // From the start of the stretch to that of a page.
        let ahead = |side: &Self, start: u64| {
            let first = side.place(side.first + 1);
            match start.checked_sub(first) {
                Some(past) => past.next_multiple_of(side.size) - past,
                None => first - start,
            }
        };
        let skip = ahead(self, x.start).max(ahead(new, y.start));
        let (a, b) = (x.start + skip, y.start + skip);
        let page = |side: &Self, at: u64| {
            let past = at - side.start;
            past.is_multiple_of(side.size).then_some(past / side.size)
        };
        let (a, b) = (page(self, a)?, page(new, b)?);
        let count = (len.checked_sub(skip)? / self.size)
            .min(self.pages.checked_sub(a)?)
            .min(new.pages.checked_sub(b)?);
        (count > 0).then_some((a..a + count, b..b + count))
    }
    /// Unpack a row. None unless it fills `out` and nothing is left.
    fn unpack(&self, d: &[u8], out: &mut [u8]) -> Option<()> {
        if d.len() == out.len() {
            out.copy_from_slice(d);
            return Some(());
        }
        let mut out = Row { bytes: out, at: 0 };
        match self.scheme {
            Scheme::Runs => runs(d, &mut out)?,
            Scheme::Ross => ross(d, &mut out)?,
        }
        (out.at == out.bytes.len()).then_some(())
    }
}

/// A row that is being filled.
struct Row<'a> {
    bytes: &'a mut [u8],
    at: usize,
}
impl Row<'_> {
    fn next(&mut self, len: usize) -> Option<&mut [u8]> {
        let start = self.at;
        self.at = start.checked_add(len)?;
        self.bytes.get_mut(start..self.at)
    }
    fn fill(&mut self, byte: u8, len: usize) -> Option<()> {
        self.next(len)?.fill(byte);
        Some(())
    }
    fn copy(&mut self, bytes: &[u8]) -> Option<()> {
        self.next(bytes.len())?.copy_from_slice(bytes);
        Some(())
    }
    /// Repeat bytes that stand this far back. They must all be there already.
    fn again(&mut self, back: usize, len: usize) -> Option<()> {
        let from = self.at.checked_sub(back)?;
        if len > back || self.at + len > self.bytes.len() {
            return None;
        }
        self.bytes.copy_within(from..from + len, self.at);
        self.at += len;
        Some(())
    }
}
fn byte(d: &mut &[u8]) -> Option<usize> {
    d.split_off_first().map(|b| usize::from(*b))
}
/// The upper half of a byte is a command. The lower one belongs to its length. Other
/// readers take 2 for a copy of 96 bytes and more and do not know 3. Rows come
/// out whole only if both go on where 0 and 1 end.
fn runs(mut d: &[u8], out: &mut Row<'_>) -> Option<()> {
    while let Some(first) = byte(&mut d) {
        let low = first & 15;
        let command = first >> 4;
        let len = match command {
            0..=3 => (first & 63) << 8 | byte(&mut d)?,
            4..=7 => low << 8 | byte(&mut d)?,
            _ => low,
        };
        let copied = match command {
            0..=3 => len + 64,
            8 => len + 1,
            9 => len + 17,
            10 => len + 33,
            11 => len + 49,
            _ => 0,
        };
        match command {
            4 => out.fill(byte(&mut d)? as u8, len + 18),
            5 => out.fill(b'@', len + 17),
            6 => out.fill(b' ', len + 17),
            7 => out.fill(0, len + 17),
            12 => out.fill(byte(&mut d)? as u8, len + 3),
            13 => out.fill(b'@', len + 2),
            14 => out.fill(b' ', len + 2),
            15 => out.fill(0, len + 2),
            _ => out.copy(d.split_off(..copied)?),
        }?
    }
    Some(())
}
/// Each bit of two bytes says whether a byte follows as it is or a command.
fn ross(mut d: &[u8], out: &mut Row<'_>) -> Option<()> {
    while !d.is_empty() {
        let bits = byte(&mut d)? << 8 | byte(&mut d)?;
        for bit in (0..16).rev() {
            if d.is_empty() {
                break;
            }
            let first = byte(&mut d)?;
            if bits >> bit & 1 == 0 {
                out.fill(first as u8, 1)?;
                continue;
            }
            let (command, low) = (first >> 4, first & 15);
            let next = byte(&mut d)?;
            let far = low + 3 + (next << 4);
            match command {
                0 => out.fill(next as u8, low + 3),
                1 => out.fill(byte(&mut d)? as u8, low + (next << 4) + 19),
                2 => out.again(far, byte(&mut d)? + 16),
                _ => out.again(far, command),
            }?
        }
    }
    Some(())
}

/// Count the rows of some pages of the new version, if `true`, or of the old one. None if
/// there is anything that is not understood.
pub(crate) type Count<'a> = dyn Fn(bool, &Packed, &[Range<u64>]) -> Result<Option<Vec<u64>>> + 'a;

/// The rows of the pages that may differ, numbered from 0 without gaps.
struct Reader<'a, T> {
    packed: &'a Packed,
    text: &'a mut T,
    /// The number of the first row in each of these stretches of pages.
    strides: Vec<(u64, Range<u64>)>,
    /// The stretch and the page that was read last, the numbers of its rows, and where they
    /// are in it.
    stride: usize,
    page: u64,
    held: Range<u64>,
    places: Vec<(u32, u32)>,
    bytes: Vec<u8>,
    marked: bool,
}
impl<'a, T: Text> Reader<'a, T> {
    fn new(packed: &'a Packed, text: &'a mut T) -> Self {
        Self {
            packed,
            text,
            strides: Vec::new(),
            stride: 0,
            page: 0,
            held: 0..0,
            places: Vec::new(),
            bytes: Vec::new(),
            // The header knows of deleted rows before a page with some is read.
            marked: packed.layout.deleted != 0,
        }
    }
    /// Number the rows of these pages, and return how many each part has.
    fn number(
        &mut self,
        parts: impl Iterator<Item = Range<u64>>,
        count: impl Fn(&Packed, &[Range<u64>]) -> Result<Option<Vec<u64>>>,
    ) -> Result<Option<Vec<u64>>> {
        let (mut strides, mut lens) = (Vec::new(), Vec::new());
        for pages in parts {
            let before = strides.len();
            strides.extend(self.packed.strides(pages));
            lens.push(strides.len() - before)
        }
        let Some(counts) = count(self.packed, &strides)? else {
            return Ok(None);
        };
        let mut next = 0;
        self.strides = strides
            .into_iter()
            .zip(&counts)
            .map(|(pages, rows)| {
                let first = next;
                next += rows;
                (first, pages)
            })
            .collect();
        let mut counts = counts.iter();
        let part = |len| counts.by_ref().take(len).sum();
        Ok(Some(lens.into_iter().map(part).collect()))
    }
    fn load(&mut self, stride: usize, page: u64, first: u64) -> Result<bool> {
        let (bytes, places) = (&mut self.bytes, &mut self.places);
        self.held = 0..0;
        let Some(marked) = self.packed.load(self.text, page, true, bytes, places)? else {
            return Ok(false);
        };
        self.marked |= marked;
        (self.stride, self.page) = (stride, page);
        self.held = first..first + places.len() as u64;
        Ok(true)
    }
    /// Hold the page of a row. False if there is none.
    fn seek(&mut self, row: u64) -> Result<bool> {
        if self.held.contains(&row) {
            return Ok(true);
        }
        // Mostly this is the next row.
        if self.held.is_empty() || row != self.held.end {
            let after = self.strides.partition_point(|(first, _)| *first <= row);
            let Some(stride) = after.checked_sub(1) else {
                return Ok(false);
            };
            let (first, pages) = self.strides[stride].clone();
            if !self.load(stride, pages.start, first)? {
                return Ok(false);
            }
        }
        while !self.held.contains(&row) {
            let first = self.held.end;
            let (mut stride, mut page) = (self.stride, self.page + 1);
            if page >= self.strides[stride].1.end {
                stride += 1;
                let Some((_, pages)) = self.strides.get(stride) else {
                    return Ok(false);
                };
                page = pages.start
            }
            if !self.load(stride, page, first)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
impl<T: Text> Rows for Reader<'_, T> {
    fn columns(&self) -> &[Column] {
        &self.packed.layout.columns
    }
    fn width(&self) -> usize {
        self.packed.layout.row as usize
    }
    fn count(&self) -> u64 {
        self.packed.layout.rows
    }
    fn coding(&self) -> (Format, bool) {
        (Format::Sas, self.packed.layout.big_endian)
    }
    fn read(&mut self, mut rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        while !rows.is_empty() {
            if !self.seek(rows.start)? {
                return Ok(false);
            }
            let from = (rows.start - self.held.start) as usize;
            let end = rows.end.min(self.held.end);
            for &(at, len) in &self.places[from..][..(end - rows.start) as usize] {
                let start = into.len();
                into.resize(start + self.packed.layout.row as usize, 0);
                let row = &self.bytes[at as usize..][..len as usize];
                if self.packed.unpack(row, &mut into[start..]).is_none() {
                    return Ok(false);
                }
            }
            rows.start = end
        }
        Ok(true)
    }
    fn value(&self, column: usize, cell: &[u8]) -> Vec<u8> {
        self.packed.layout.value(&self.columns()[column], cell)
    }
    fn amount(&self, column: usize, cell: &[u8]) -> Option<Number> {
        let layout = &self.packed.layout;
        layout
            .number(&layout.columns[column], cell)
            .map(Number::Real)
    }
    fn show(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<String> {
        Ok(self.packed.layout.show(&self.columns()[column], cell))
    }
    fn exact(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<String> {
        Ok(self.packed.layout.exact(&self.columns()[column], cell))
    }
    fn matches(&self, field: &super::lookup::Field<'_>, cell: &[u8]) -> Option<bool> {
        field.fixed(&self.packed.layout, &self.columns()[field.column], cell)
    }
    fn full(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<Value> {
        Ok(self.packed.layout.full(&self.columns()[column], cell))
    }
    fn offset(&mut self, row: u64) -> Result<Option<u64>> {
        Ok(self.seek(row)?.then(|| {
            let (at, _) = self.places[(row - self.held.start) as usize];
            self.packed.place(self.page) + u64::from(at)
        }))
    }
    fn marked(&self) -> bool {
        self.marked
    }
}
/// The rows of one table. Those of a compressed one are found up to the number `last`, for
/// which its pages are read up to there. `other` is another view of the same text.
pub(crate) fn single<'a, T: Text>(
    laid: &'a Laid,
    text: &'a mut T,
    other: &mut T,
    last: u64,
) -> Result<Answer<Box<dyn Rows + 'a>>> {
    let packed = match laid {
        Laid::Plain(layout) => {
            let rows = Version::open(layout, text)?;
            return Ok(match layout.rows == 0 || rows.sound() {
                true => Ok(Box::new(rows)),
                false => Err(ASTRAY),
            });
        }
        Laid::Packed(packed) => packed,
    };
    let mut rows = Reader::new(packed, text);
    let other = std::cell::RefCell::new(other);
    let all = rows.count();
    let mut pages = 64;
    loop {
        let end = packed.pages.min(packed.first.saturating_add(pages));
        let count = |packed: &Packed, pages: &[Range<u64>]| {
            let other = &mut **other.borrow_mut();
            let counts = pages.iter().map(|p| packed.count(other, p.clone()));
            counts.collect::<Result<Option<Vec<_>>>>()
        };
        let found = rows.number(std::iter::once(packed.first..end), count)?;
        let Some(found) = found.map(|counts| counts.iter().sum::<u64>()) else {
            return Ok(Err(ASTRAY));
        };
        if found >= last.min(all) {
            return Ok(Ok(Box::new(rows)));
        }
        if end == packed.pages {
            return Ok(Err(ASTRAY));
        }
        pages *= 4
    }
}
enum Source<'a, T> {
    Plain(Version<'a, T>),
    Packed(Reader<'a, T>),
}
impl<'a, T: Text> Source<'a, T> {
    fn new((laid, text): (&'a Laid, &'a mut T)) -> Result<Self> {
        Ok(match laid {
            Laid::Plain(layout) => Self::Plain(Version::open(layout, text)?),
            Laid::Packed(packed) => Self::Packed(Reader::new(packed, text)),
        })
    }
    fn rows(&mut self) -> &mut dyn Rows {
        match self {
            Self::Plain(rows) => rows,
            Self::Packed(rows) => rows,
        }
    }
}
/// As `diff::describe`, for versions of which one or both may be compressed. No more than
/// `most` bytes are read only to number the rows that are listed.
pub(crate) fn describe<T: Text>(
    old: (&Laid, &mut T),
    new: (&Laid, &mut T),
    ranges: &[Span],
    (memory, most, readers): (usize, u64, Option<&diff::Readers<'_, T>>),
    count: &Count<'_>,
    report: &mut Report<'_>,
) -> Result<Answer<()>> {
    let both = match (old.0, new.0) {
        (Laid::Plain(a), Laid::Plain(b)) => {
            return diff::describe((a, old.1), (b, new.1), ranges, memory, readers, report);
        }
        (Laid::Packed(a), Laid::Packed(b)) => Some((a, b)),
        _ => None,
    };
    let outside = match both {
        Some((a, b)) => outside((a, &mut *old.1), (b, &mut *new.1))?,
        None => (true, true),
    };
    let (mut old, mut new) = (Source::new(old)?, Source::new(new)?);
    if let Err(why) = diff::filled(old.rows(), new.rows()) {
        return Ok(Err(why));
    }
    // The pages to be compared. Where one version has none, all its rows are.
    let suspects = match both {
        Some((a, b)) if a.like(b) && diff::still(old.rows(), new.rows(), report.opts) => {
            a.suspects(b, ranges)
        }
        _ => {
            let all = |side: &Source<'_, T>| match side {
                Source::Packed(side) => side.packed.first..side.packed.pages,
                Source::Plain(_) => 0..0,
            };
            vec![(all(&old), all(&new))]
        }
    };
    let rows = |side: &mut Source<'_, T>, which: bool| match side {
        Source::Plain(side) => Ok(side.sound().then(|| vec![side.count()])),
        Source::Packed(side) => side.number(
            suspects
                .iter()
                .map(|(x, y)| if which { y } else { x }.clone()),
            |packed, pages| count(which, packed, pages),
        ),
    };
    let (Some(was), Some(now)) = (rows(&mut old, false)?, rows(&mut new, true)?) else {
        return Ok(Err(ASTRAY));
    };
    // The equal pages before each part, in the new version, and those after the last one.
    let mut equal = Vec::with_capacity(suspects.len());
    if let Some((_, b)) = both {
        let mut from = b.first;
        for (_, y) in &suspects {
            equal.push(from..y.start);
            from = y.end
        }
    }
    let rest = |side: &mut dyn Rows, counts: &[u64]| side.count().checked_sub(counts.iter().sum());
    let left = rest(old.rows(), &was);
    // Equal pages hold as many rows in both versions, and without any there are none left.
    if left.is_none()
        || left != rest(new.rows(), &now)
        || equal.iter().all(|pages| pages.is_empty()) && left != Some(0)
    {
        return Ok(Err(ASTRAY));
    }
    let (mut i, mut j) = (0, 0);
    let parts: Vec<Span> = was
        .iter()
        .zip(&now)
        .map(|(a, b)| {
            let part = (i..i + a, j..j + b);
            (i, j) = (part.0.end, part.1.end);
            part
        })
        .collect();
    // Equal pages part what is before them from what is behind them only if they hold rows.
    // Between other pages there may be a few without any, such as an index.
    let few = |pages: &Range<u64>| pages.end - pages.start <= 2;
    let doubts: Vec<_> = equal
        .iter()
        .skip(1)
        .enumerate()
        .filter(|(_, pages)| few(pages))
        .collect();
    let mut joined = vec![false; parts.len()];
    if let Some((_, b)) = both
        && !doubts.is_empty()
    {
        let pages: Vec<_> = doubts.iter().map(|(_, pages)| (*pages).clone()).collect();
        let Some(counts) = count(true, b, &pages)? else {
            return Ok(Err(ASTRAY));
        };
        for ((n, _), rows) in doubts.iter().zip(counts) {
            joined[*n] = rows == 0
        }
    }
    let mut spans: Vec<Span> = Vec::new();
    for (n, (x, y)) in parts.iter().enumerate() {
        match spans.last_mut() {
            Some(last) if joined[n - 1] => (last.0.end, last.1.end) = (x.end, y.end),
            _ => spans.push((x.clone(), y.clone())),
        }
    }
    spans.retain(|(x, y)| !x.is_empty() || !y.is_empty());
    // The equal rows before each part, once they were counted.
    let mut known: Option<Vec<u64>> = None;
    let mut numbers = |entries: &[Entry], last: &Entry| {
        let part = |entry: &Entry| {
            let row = diff::own(entry);
            let start = |part: &Span| match entry.mark {
                Mark::Removed => part.0.start,
                _ => part.1.start,
            };
            parts.partition_point(|part| start(part) <= row) - 1
        };
        let Some((_, b)) = both else {
            return diff::counted(entries, last);
        };
        if let Some(sums) = &known {
            return Ok(Ok(Some(entries.iter().map(|e| sums[part(e)]).collect())));
        }
        let ahead = &equal[..=part(last)];
        let bytes: u64 = ahead.iter().map(|p| (p.end - p.start) * b.size).sum();
        if bytes > most {
            return Ok(Ok(None));
        }
        let mut strides = Vec::new();
        let mut ends = Vec::with_capacity(ahead.len());
        for pages in ahead {
            strides.extend(b.strides(pages.clone()));
            ends.push(strides.len())
        }
        let Some(counts) = count(true, b, &strides)? else {
            return Ok(Err(ASTRAY));
        };
        let (mut before, mut from) = (0, 0);
        let mut sums = Vec::with_capacity(ends.len());
        for end in ends {
            before += counts[from..end].iter().sum::<u64>();
            sums.push(before);
            from = end
        }
        if Some(before) > left {
            return Ok(Err(ASTRAY));
        }
        let found = entries.iter().map(|e| sums[part(e)]).collect();
        known = Some(sums);
        Ok(Ok(Some(found)))
    };
    let plan = Plan {
        parts: spans,
        outside,
        numbers: &mut numbers,
    };
    diff::compare(old.rows(), new.rows(), plan, memory, None, report)
}
/// Whether the versions differ in what stands before their rows, and in what follows them.
/// Pages of rows and the indexes between them are neither.
fn outside<T: Text>(old: (&Packed, &mut T), new: (&Packed, &mut T)) -> Result<(bool, bool)> {
    let ((a, was), (b, now)) = (old, new);
    let mut before =
        a.parts.len() != b.parts.len() || diff::differ(was, now, 0..a.start, 0..b.start)?;
    for (x, y) in a.parts.iter().zip(&b.parts) {
        before = before || diff::differ(was, now, x.clone(), y.clone())?
    }
    let (x, y) = (a.tail..a.layout.size, b.tail..b.layout.size);
    Ok((before, diff::differ(was, now, x, y)?))
}

#[cfg(test)]
mod tests {
    use super::super::{
        layout::tests::put,
        sas::tests::{ROW, SAMPLE, Sample},
    };
    use super::*;
    use crate::format::{Id, id};

    const SIZE: usize = 2048;
    const PIECE: u64 = 700;
    /// Bytes in pieces, and which of them were read.
    struct Mem<'a>(&'a [u8], Vec<bool>);
    impl Text for Mem<'_> {
        fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
            let piece = at / PIECE;
            let stop = ((piece + 1) * PIECE).min(end) as usize;
            self.1[piece as usize] = true;
            Ok(&self.0[at as usize..stop])
        }
        fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
            unreachable!()
        }
        fn piece(&self, at: u64) -> (Id, u64, u64) {
            let from = at / PIECE * PIECE;
            let stop = (from + PIECE).min(self.0.len() as u64);
            let name = id(b'B', &self.0[from as usize..stop as usize]);
            (name, at - from, stop - at)
        }
    }
    fn mem(file: &[u8]) -> Mem<'_> {
        Mem(file, vec![false; file.len() / PIECE as usize + 1])
    }

    /// Bytes until one is repeated at least `least` times, and that run.
    fn split(d: &[u8], least: usize) -> (&[u8], &[u8]) {
        let mut at = 0;
        while at < d.len() {
            let run = d[at..].iter().take_while(|b| **b == d[at]).count();
            if run >= least {
                return (&d[..at], &d[at..at + run]);
            }
            at += run
        }
        (d, &[])
    }
    fn pack_runs(mut d: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        while !d.is_empty() {
            let (mut plain, mut run) = split(d, 3);
            d = &d[plain.len() + run.len()..];
            while !plain.is_empty() {
                let (head, n) = match plain.len() {
                    n @ 1..=16 => (vec![(0x80 + n - 1) as u8], n),
                    n @ 17..=32 => (vec![(0x90 + n - 17) as u8], n),
                    n @ 33..=48 => (vec![(0xa0 + n - 33) as u8], n),
                    n @ 49..=64 => (vec![(0xb0 + n - 49) as u8], n),
                    n => {
                        let n = n.min(16_447);
                        (vec![((n - 64) >> 8) as u8, (n - 64) as u8], n)
                    }
                };
                out.extend(head);
                out.extend(&plain[..n]);
                plain = &plain[n..]
            }
            while !run.is_empty() {
                let (byte, n) = (run[0], run.len());
                let short = match byte {
                    b'@' => Some((13, 5)),
                    b' ' => Some((14, 6)),
                    0 => Some((15, 7)),
                    _ => None,
                };
                let n = match short {
                    Some((command, _)) if n <= 17 => {
                        out.push((command << 4 | (n - 2)) as u8);
                        n
                    }
                    Some((_, command)) => {
                        let n = n.min(4112);
                        out.extend([(command << 4 | (n - 17) >> 8) as u8, (n - 17) as u8]);
                        n
                    }
                    // A single byte that is left over.
                    None if n < 3 => {
                        out.push((0x80 + n - 1) as u8);
                        out.extend(&run[..n]);
                        n
                    }
                    None if n <= 18 => {
                        out.extend([(0xc0 + n - 3) as u8, byte]);
                        n
                    }
                    None => {
                        let n = n.min(4113);
                        out.extend([(4 << 4 | (n - 18) >> 8) as u8, (n - 18) as u8, byte]);
                        n
                    }
                };
                run = &run[n..];
                // The commands for these bytes take two at least.
                if let ([byte], Some(_)) = (run, short) {
                    out.extend([0x80, *byte]);
                    run = &[]
                }
            }
        }
        out
    }
    fn pack_ross(d: &[u8]) -> Vec<u8> {
        let (mut items, mut at) = (Vec::<(bool, Vec<u8>)>::new(), 0);
        while at < d.len() {
            let run = d[at..].iter().take_while(|b| **b == d[at]).count();
            if run >= 3 {
                let n = run.min(4114);
                items.push((
                    true,
                    match n {
                        ..=18 => vec![(n - 3) as u8, d[at]],
                        _ => vec![0x10 | ((n - 19) & 15) as u8, ((n - 19) >> 4) as u8, d[at]],
                    },
                ));
                at += n;
                continue;
            }
            // The longest copy of what stands before, which must not reach here.
            let copy = (3..=at.min(4098))
                .map(|back| {
                    let old = &d[at - back..at];
                    let same = old.iter().zip(&d[at..]).take_while(|(a, b)| a == b);
                    (same.take(271).count(), back)
                })
                .max_by_key(|&(n, back)| (n, std::cmp::Reverse(back)));
            match copy {
                Some((n @ 3.., back)) => {
                    let far = back - 3;
                    let (low, high) = ((far & 15) as u8, (far >> 4) as u8);
                    items.push((
                        true,
                        match n {
                            ..=15 => vec![(n as u8) << 4 | low, high],
                            _ => vec![0x20 | low, high, (n - 16) as u8],
                        },
                    ));
                    at += n
                }
                _ => {
                    items.push((false, vec![d[at]]));
                    at += 1
                }
            }
        }
        let mut out = Vec::new();
        for group in items.chunks(16) {
            let bits = group.iter().enumerate();
            let bits = bits.fold(0u16, |b, (n, (command, _))| {
                b | u16::from(*command) << (15 - n)
            });
            out.extend(bits.to_be_bytes());
            group.iter().for_each(|(_, d)| out.extend(d))
        }
        out
    }
    fn unpacked(scheme: Scheme, d: &[u8], len: usize) -> Option<Vec<u8>> {
        let mut bytes = vec![0; len];
        let mut out = Row {
            bytes: &mut bytes,
            at: 0,
        };
        match scheme {
            Scheme::Runs => runs(d, &mut out)?,
            Scheme::Ross => ross(d, &mut out)?,
        }
        (out.at == len).then_some(bytes)
    }

    /// Which rows are stored as they are.
    type Plainly = fn(usize) -> bool;
    /// A compressed file with these rows. Pages are filled as far as they go, so a row that
    /// takes another length moves all rows behind it.
    fn file(s: &Sample, rows: &[[u8; ROW]], plainly: Plainly) -> Vec<u8> {
        let (big, int, lead) = (s.big, s.int(), s.lead());
        let s = Sample {
            rows: rows.len() as u64,
            ..*s
        };
        let pack = match s.mark {
            b"SASYZCRL" => pack_runs,
            _ => pack_ross,
        };
        let mut items: Vec<(u8, Vec<u8>)> = s.subs().into_iter().map(|d| (0, d)).collect();
        items.extend(rows.iter().enumerate().map(|(n, row)| {
            let packed = pack(row);
            match plainly(n) || packed.len() >= ROW {
                true => (0, row.to_vec()),
                false => (4, packed),
            }
        }));
        let mut pages: Vec<Vec<u8>> = Vec::new();
        let page = |kind: u64, items: &[(u8, Vec<u8>)]| {
            let mut d = vec![0; SIZE];
            put(&mut d, big, lead - 8, kind, 2);
            put(&mut d, big, lead - 6, items.len() as u64 + 1, 2);
            put(&mut d, big, lead - 4, items.len() as u64 + 1, 2);
            let mut end = SIZE;
            for (n, (packed, item)) in items.iter().enumerate() {
                end -= item.len();
                if *packed == 0 {
                    end = end / 8 * 8
                }
                d[end..end + item.len()].copy_from_slice(item);
                let at = lead + 3 * int * n;
                put(&mut d, big, at, end as u64, int);
                put(&mut d, big, at + int, item.len() as u64, int);
                (d[at + 2 * int], d[at + 2 * int + 1]) = (*packed, 1);
            }
            // The room that is left.
            let at = lead + 3 * int * items.len();
            let free = at + 3 * int;
            put(&mut d, big, at, free as u64, int);
            put(&mut d, big, at + int, (end - free) as u64, int);
            (d[at + 2 * int], d[at + 2 * int + 1]) = (1, 1);
            d
        };
        let mut rest = &items[..];
        while !rest.is_empty() {
            let mut room = SIZE - lead - 3 * int;
            let fits = rest.iter().take_while(|(_, item)| {
                let need = item.len() + 7 + 3 * int;
                let fits = need <= room;
                room = room.saturating_sub(need);
                fits
            });
            let n = fits.count();
            pages.push(page(0, &rest[..n]));
            rest = &rest[n..];
            // An index, as SAS has it between the other pages.
            if pages.len() % 4 == 2 {
                let mut index = vec![0xa5; SIZE];
                put(&mut index, big, lead - 8, 0x9000, 2);
                pages.push(index)
            }
        }
        if s.amended {
            pages.push(page(0x400, &[(0, s.sign(-3, 80))]))
        }
        let shift = if s.wide { 4 } else { 0 };
        let mut out = vec![0; 1024];
        out[12..16].copy_from_slice(&[0xc2, 0xea, 0x81, 0x60]);
        out[32] = if s.wide { 0x33 } else { 0x22 };
        out[35] = out[32];
        out[37] = u8::from(!big);
        put(&mut out, big, 196 + shift, 1024, 4);
        put(&mut out, big, 200 + shift, SIZE as u64, 4);
        put(&mut out, big, 204 + shift, pages.len() as u64, int);
        out.extend(pages.concat());
        out
    }
    fn open(file: &[u8]) -> std::result::Result<Laid, &'static str> {
        Laid::open(file.len() as u64, |out, at| {
            out.copy_from_slice(&file[at as usize..][..out.len()]);
            Ok(())
        })
    }
    fn packed(file: &[u8]) -> Packed {
        match open(file).unwrap() {
            Laid::Packed(packed) => packed,
            Laid::Plain(_) => panic!("not compressed"),
        }
    }
    /// What `diff` says, and which pieces of the files it read.
    #[allow(clippy::type_complexity)]
    fn told(
        a: &[u8],
        b: &[u8],
        ranges: &[Span],
        limit: usize,
        most: u64,
    ) -> std::result::Result<(String, String, [Vec<bool>; 2]), &'static str> {
        let (old, new) = (open(a)?, open(b)?);
        let (mut x, mut y) = (mem(a), mem(b));
        let count = |which: bool, packed: &Packed, pages: &[Range<u64>]| {
            let mut text = mem(if which { b } else { a });
            let count = |pages: &Range<u64>| packed.count(&mut text, pages.clone());
            pages.iter().map(count).collect()
        };
        let (done, line, out) = crate::report::tests::told(limit as u64, 120, |report| {
            let (old, new) = ((&old, &mut x), (&new, &mut y));
            describe(old, new, ranges, (1 << 20, most, None), &count, report).unwrap()
        });
        assert!(done.is_ok() || (line.is_empty() && out.is_empty()));
        done.map(|()| (line, out, [x.1, y.1]))
    }
    /// The stretches between equal blocks of 64 bytes at the same places.
    fn ranges(a: &[u8], b: &[u8]) -> Vec<Span> {
        let mut out: Vec<Span> = Vec::new();
        let both = a.len().min(b.len());
        for at in (0..both).step_by(64) {
            let end = (at + 64).min(both);
            if a[at..end] != b[at..end] {
                match out.last_mut() {
                    Some(last) if last.0.end == at as u64 => {
                        (last.0.end, last.1.end) = (end as u64, end as u64)
                    }
                    _ => out.push((at as u64..end as u64, at as u64..end as u64)),
                }
            }
        }
        if a.len() != b.len() {
            out.push((both as u64..a.len() as u64, both as u64..b.len() as u64))
        }
        out
    }
    fn all_kinds() -> impl Iterator<Item = Sample> {
        (0..16).map(|bits| Sample {
            big: bits & 1 != 0,
            wide: bits & 2 != 0,
            mark: if bits & 4 != 0 {
                b"SASYZCRL"
            } else {
                b"SASYZCR2"
            },
            amended: bits & 8 != 0,
            ..SAMPLE
        })
    }
    const MIXED: Plainly = |n| n % 7 == 3;

    #[test]
    fn unpacks_every_command() {
        let abc: Vec<u8> = (0..17_000).map(|n| (n * 7 % 251) as u8).collect();
        let runs = |d: &[&[u8]], want: &[u8]| {
            let d = d.concat();
            assert_eq!(unpacked(Scheme::Runs, &d, want.len()).unwrap(), want);
            // Too much, too little, or an end in the middle of a command.
            assert_eq!(unpacked(Scheme::Runs, &d, want.len() + 1), None);
            assert_eq!(unpacked(Scheme::Runs, &d, want.len() - 1), None);
            assert_eq!(unpacked(Scheme::Runs, &d[..d.len() - 1], want.len()), None);
        };
        for (head, len) in [
            (&[0x00, 0][..], 64),
            (&[0x02, 5], 64 + 512 + 5),
            (&[0x0f, 0xff], 4159),
            (&[0x10, 0], 4160),
            (&[0x1f, 0xff], 8255),
            (&[0x20, 0], 8256),
            (&[0x2f, 0xff], 12_351),
            (&[0x30, 0], 12_352),
            (&[0x3f, 0xff], 16_447),
            (&[0x80], 1),
            (&[0x8f], 16),
            (&[0x90], 17),
            (&[0x9f], 32),
            (&[0xa0], 33),
            (&[0xaf], 48),
            (&[0xb0], 49),
            (&[0xbf], 64),
        ] {
            runs(&[head, &abc[..len]], &abc[..len])
        }
        for (d, byte, len) in [
            (&[0x40, 0, 9][..], 9, 18),
            (&[0x4f, 0xff, 9], 9, 4113),
            (&[0x50, 0], b'@', 17),
            (&[0x5f, 0xff], b'@', 4112),
            (&[0x60, 0], b' ', 17),
            (&[0x61, 2], b' ', 275),
            (&[0x6f, 0xff], b' ', 4112),
            (&[0x70, 0], 0, 17),
            (&[0x7f, 0xff], 0, 4112),
            (&[0xc0, 9], 9, 3),
            (&[0xcf, 9], 9, 18),
            (&[0xd0], b'@', 2),
            (&[0xdf], b'@', 17),
            (&[0xe0], b' ', 2),
            (&[0xef], b' ', 17),
            (&[0xf0], 0, 2),
            (&[0xff], 0, 17),
        ] {
            runs(&[d], &vec![byte; len])
        }
        runs(&[&[0x81, 1, 2, 0xf0, 0xc1, 7]], &[1, 2, 0, 0, 7, 7, 7, 7]);
        let ross = |d: &[u8], want: &[u8]| {
            assert_eq!(unpacked(Scheme::Ross, d, want.len()).unwrap(), want);
            assert_eq!(unpacked(Scheme::Ross, d, want.len() + 1), None);
            assert_eq!(unpacked(Scheme::Ross, d, want.len() - 1), None);
            assert_eq!(unpacked(Scheme::Ross, &d[..d.len() - 1], want.len()), None);
        };
        ross(&[0, 0, 1, 2, 3], &[1, 2, 3]);
        ross(&[0x80, 0, 0x00, 9], &[9; 3]);
        ross(&[0x80, 0, 0x0f, 9], &[9; 18]);
        ross(&[0x80, 0, 0x10, 0, 9], &[9; 19]);
        ross(&[0x80, 0, 0x1f, 0xff, 9], &[9; 4114]);
        // Three bytes, then the same again, and 15 of 18 bytes that are further back.
        ross(&[0x10, 0, 1, 2, 3, 0x30, 0], &[1, 2, 3, 1, 2, 3]);
        let long = [
            &[0, 0][..],
            &abc[..16],
            &[0x20, 0],
            &abc[16..18],
            &[0xff, 0],
        ]
        .concat();
        ross(&long, &[&abc[..18], &abc[..15]].concat());
        // The longest copy, and the furthest.
        let d = [&[0xc0, 0][..], &[0x1f, 0xff, 9], &[0x2f, 0xff, 0xff]].concat();
        ross(&d, &[9; 4114 + 271]);
        // Copies of what is not there, or not there yet.
        for back in [&[0x31, 0][..], &[0x40, 0], &[0x20, 0, 0], &[0xff, 0xff]] {
            let d = [&[0x10, 0, 1, 2, 3][..], back].concat();
            (0..30).for_each(|len| assert_eq!(unpacked(Scheme::Ross, &d, len), None));
        }
    }
    #[test]
    fn unpacks_what_the_writers_pack() {
        for seed in 0..100u32 {
            let mut x = blake3::Hasher::new()
                .update(&seed.to_le_bytes())
                .finalize_xof();
            let mut d = Vec::new();
            while d.len() < 20_000 && (d.is_empty() || seed % 5 != 0) {
                let mut b = [0; 6];
                x.fill(&mut b);
                let len = (1 + usize::from(b[1])) << (b[2] % 8);
                match b[0] % 8 {
                    0 => d.resize(d.len() + len, [0, b' ', b'@', b[3]][usize::from(b[3] % 4)]),
                    1..3 if !d.is_empty() => {
                        let from = usize::from(b[4]) << 5 | usize::from(b[5]);
                        let from = from % d.len();
                        d.extend_from_within(from..(from + len % 300).min(d.len()))
                    }
                    _ => {
                        let start = d.len();
                        d.resize(start + (len % 18_000).max(1), 0);
                        x.fill(&mut d[start..])
                    }
                }
            }
            for (scheme, pack) in [
                (Scheme::Runs, pack_runs as fn(&[u8]) -> Vec<u8>),
                (Scheme::Ross, pack_ross),
            ] {
                // The search for copies takes long.
                let d = match scheme {
                    Scheme::Runs => &d[..],
                    Scheme::Ross => &d[..d.len().min(if seed % 20 == 1 { 6000 } else { 800 })],
                };
                assert!(unpacked(scheme, &pack(d), d.len()).unwrap() == d, "{seed}");
            }
        }
    }
    #[test]
    fn finds_all_rows_of_all_kinds_of_files() {
        let rows: Vec<_> = (0..500).map(|n| SAMPLE.row(n)).collect();
        for s in all_kinds() {
            let rows: Vec<_> = (0..rows.len() as u64).map(|n| s.row(n)).collect();
            for plainly in [(|_| false) as Plainly, |_| true, MIXED] {
                let file = file(&s, &rows, plainly);
                assert!(super::super::layout::tests::open(&file).is_none());
                let packed = packed(&file);
                assert_eq!(
                    packed.count(&mut mem(&file), 0..packed.pages).unwrap(),
                    Some(500)
                );
                assert_eq!(packed.tail < packed.layout.size, s.amended);
                let mut text = mem(&file);
                let mut reader = Reader::new(&packed, &mut text);
                let counts =
                    reader.number(std::iter::once(packed.first..packed.pages), |p, pages| {
                        let mut text = mem(&file);
                        let pages = pages.iter();
                        pages.map(|part| p.count(&mut text, part.clone())).collect()
                    });
                assert_eq!(counts.unwrap(), Some(vec![500]));
                let mut found = Vec::new();
                assert!(reader.read(0..500, &mut found).unwrap());
                assert!(found == rows.concat());
                for (from, to) in [(499, 500), (0, 1), (77, 300), (76, 78), (200, 200)] {
                    assert!(reader.read(from..to, &mut found).unwrap());
                    assert!(found == rows[from as usize..to as usize].concat());
                }
                assert!(!reader.read(499..501, &mut found).unwrap());
            }
        }
    }
    #[test]
    fn shows_changed_rows() {
        for s in all_kinds() {
            let old: Vec<_> = (0..900).map(|n| s.row(n)).collect();
            let mut new = old.clone();
            new[0][15..21].copy_from_slice(b"      ");
            new[451][15..21].copy_from_slice(b"@@@@@@");
            new[700][15..21].copy_from_slice(b"other ");
            new.remove(800);
            let (a, b) = (file(&s, &old, MIXED), file(&s, &new, MIXED));
            let whole = [(0..a.len() as u64, 0..b.len() as u64)];
            for near in [&ranges(&a, &b)[..], &whole] {
                let (line, below, _) = told(&a, &b, near, 100, 1 << 30).unwrap();
                assert_eq!(
                    line,
                    "rows: 0 added, 1 removed, 3 changed; 900 -> 899 rows, 4 columns"
                );
                assert_eq!(
                    below,
                    "  row  @@    value  day         name          small\n\
                     \x20   1  ->        0  1960-01-01  r0->\"\"            7\n\
                     \x20 452  ->   112.75  1961-03-27  r451->@@@@@@      7\n\
                     \x20 701  ->      175  1961-12-01  r700->other       7\n\
                     \x20 801  ---     200  1962-03-11  r800              7\n  \
                     the file also differs outside its rows (labels, dates), which is not compared\n",
                    "{s:?}",
                );
            }
        }
    }
    #[test]
    fn leaves_out_equal_pages_and_still_knows_the_numbers() {
        for s in all_kinds() {
            let old: Vec<_> = (0..6000).map(|n| s.row(n)).collect();
            let mut new = old.clone();
            // Rows of the same length when packed, so nothing moves.
            new[2000][15..21].copy_from_slice(b"x2000 ");
            new[4500][15..21].copy_from_slice(b"x4500 ");
            let (a, b) = (file(&s, &old, MIXED), file(&s, &new, MIXED));
            let near = ranges(&a, &b);
            assert_eq!(near.len(), 2);
            let (line, below, read) = told(&a, &b, &near, 100, 1 << 30).unwrap();
            assert!(line.starts_with("rows: 0 added, 0 removed, 2 changed; 6,000 rows"));
            let shown = "@@   value   day         name          small\n";
            let rows = [
                "->        500  1965-06-23  r2000->x2000      7\n",
                "->       1125  1972-04-27  r4500->x4500      7\n",
            ];
            let want = |label: &str, places: [&str; 2]| {
                format!(
                    "  {label:>7}  {}  {:>7}  {}  {:>7}  {}",
                    shown.replace("value ", " value"),
                    places[0],
                    rows[0],
                    places[1],
                    rows[1]
                )
            };
            let squeeze = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
            assert_eq!(squeeze(&below), squeeze(&want("row", ["2,001", "4,501"])));
            let pieces = |read: &[bool]| read.iter().filter(|read| **read).count();
            for read in &read {
                assert!(
                    pieces(read) * 5 < read.len(),
                    "{} of {}",
                    pieces(read),
                    read.len()
                );
            }
            // Where counting would take too long, the list says where the rows are.
            let (again, below, _) = told(&a, &b, &near, 100, 1000).unwrap();
            assert_eq!(again, line);
            let lines: Vec<Vec<&str>> = below
                .lines()
                .map(|l| l.split_whitespace().collect())
                .collect();
            assert_eq!(lines[0][0], "byte");
            for (line, row) in lines[1..].iter().zip([2000, 4500]) {
                let at: usize = line[0].replace(',', "").parse().unwrap();
                let packed = packed(&b);
                let same = |len: usize| packed.unpack(&b[at..at + len], &mut [0; ROW]).is_some();
                assert!((1..=ROW).any(same) && line.contains(&format!("r{row}->x{row}").as_str()));
            }
            // A row before all others needs no counting.
            new[0][15..21].copy_from_slice(b"x0    ");
            let b = file(&s, &new, MIXED);
            let (_, below, _) = told(&a, &b, &ranges(&a, &b), 1, 0).unwrap();
            assert!(below.starts_with("  row  @@") && below.contains("\n    1  ->"));
        }
    }
    #[test]
    fn compares_compressed_with_other_files() {
        for s in all_kinds() {
            let old: Vec<_> = (0..100).map(|n| s.row(n)).collect();
            let mut new = old.clone();
            new[60][15..21].copy_from_slice(b"other ");
            let plain = Sample { mark: b"", ..s }.write();
            let same = file(&s, &old, MIXED);
            let b = file(&s, &new, MIXED);
            let whole = |a: &[u8], b: &[u8]| [(0..a.len() as u64, 0..b.len() as u64)];
            let (line, below, _) = told(&plain, &b, &whole(&plain, &b), 9, 0).unwrap();
            assert_eq!(
                line,
                "rows: 0 added, 0 removed, 1 changed; 100 rows, 4 columns"
            );
            let list = "  row  @@   value  day         name        small\n   \
                        61  ->      15  1960-03-01  r60->other      7\n  ";
            let rest =
                "the file also differs outside its rows (labels, dates), which is not compared\n";
            assert_eq!(below, format!("{list}{rest}"));
            let (_, below, _) = told(&b, &plain, &whole(&b, &plain), 9, 0).unwrap();
            assert!(below.contains("other->r60"));
            let (line, below, _) = told(&plain, &same, &whole(&plain, &same), 9, 0).unwrap();
            assert!(line.starts_with("rows: 0 added, 0 removed, 0 changed;"));
            assert_eq!(below, "  no row differs, but other parts of the file do\n");
            // The other scheme, and the other width and order of numbers.
            let other = Sample {
                mark: if s.mark == b"SASYZCRL" {
                    b"SASYZCR2"
                } else {
                    b"SASYZCRL"
                },
                big: !s.big,
                wide: !s.wide,
                ..s
            };
            for other in [
                Sample {
                    mark: other.mark,
                    ..s
                },
                Sample {
                    wide: other.wide,
                    ..s
                },
                other,
            ] {
                let rows: Vec<_> = (0..100).map(|n| other.row(n)).collect();
                let a = file(&other, &rows, MIXED);
                let (line, _, _) = told(&a, &same, &whole(&a, &same), 9, 0).unwrap();
                assert!(
                    line.starts_with("rows: 0 added, 0 removed, 0 changed;"),
                    "{line}"
                );
                let (line, _, _) = told(&a, &b, &whole(&a, &b), 9, 0).unwrap();
                assert!(
                    line.starts_with("rows: 0 added, 0 removed, 1 changed;"),
                    "{line}"
                );
            }
        }
    }
    #[test]
    fn mentions_rows_marked_as_deleted() {
        let s = Sample {
            mark: b"SASYZCRL",
            ..SAMPLE
        };
        let rows: Vec<_> = (0..900).map(|n| s.row(n)).collect();
        let a = file(&s, &rows, MIXED);
        let mut b = a.clone();
        let page = 1024 + 5 * SIZE + s.lead() - 8;
        assert_eq!(b[page..page + 2], [0, 0]);
        b[page] = 0x80;
        let (line, below, _) = told(&a, &b, &ranges(&a, &b), 9, 1 << 30).unwrap();
        assert!(line.starts_with("rows: 0 added, 0 removed, 0 changed;"));
        assert_eq!(
            below,
            "  the new version marks rows as deleted, and diff does not tell those from the others\n  \
             all other values in the rows are unchanged\n"
        );
    }
    #[test]
    fn refuses_what_it_does_not_understand() {
        let s = Sample {
            mark: b"SASYZCRL",
            ..SAMPLE
        };
        let rows: Vec<_> = (0..900).map(|n| s.row(n)).collect();
        let a = file(&s, &rows, MIXED);
        let first = 1024 + 5 * SIZE;
        let refused = |at: usize, value: u8| {
            let mut b = a.clone();
            assert_ne!(b[at], value);
            b[at] = value;
            told(&a, &b, &ranges(&a, &b), 9, 1 << 30).err()
        };
        assert_eq!(refused(first + 33, 1), Some(ASTRAY), "a page of plain rows");
        assert_eq!(refused(first + 33, 4), Some(ASTRAY), "rows on an amendment");
        assert_eq!(refused(first + 36, 3), Some(ASTRAY), "fewer rows");
        assert_eq!(
            refused(first + 40 + 16, 5),
            Some(ASTRAY),
            "an unknown pointer"
        );
        assert_eq!(
            refused(first + 40 + 16, 1),
            Some(ASTRAY),
            "a row that is not there"
        );
        assert_eq!(
            refused(first + 40 + 8, 25),
            Some(ASTRAY),
            "a row that is too long"
        );
        // Rows that share their bytes.
        let mut b = a.clone();
        for n in 0..30 {
            put(&mut b, false, first + 40 + 24 * n, 1500, 8);
            put(&mut b, false, first + 48 + 24 * n, 500, 8);
        }
        assert_eq!(
            told(&a, &b, &ranges(&a, &b), 9, 1 << 30).err(),
            Some(ASTRAY)
        );
    }
    #[test]
    fn survives_damage() {
        for (s, step) in all_kinds()
            .filter(|s| s.amended)
            .zip([53, 59, 61, 67, 71, 73, 79, 83])
        {
            let old: Vec<_> = (0..260).map(|n| s.row(n)).collect();
            let mut new = old.clone();
            new[70][15..21].copy_from_slice(b"other ");
            let (a, b) = (file(&s, &old, MIXED), file(&s, &new, MIXED));
            let check = |d: &[u8]| {
                let _ = told(&a, d, &ranges(&a, d), 9, 1 << 30);
                let whole = [(0..d.len() as u64, 0..a.len() as u64)];
                let _ = told(d, &a, &whole, 9, 0);
            };
            for len in (0..b.len()).step_by(step * 5) {
                check(&b[..len])
            }
            let mut d = b.clone();
            for at in (step % 3..b.len()).step_by(step) {
                let old = d[at];
                for new in [0, 0xff, old ^ 1, old ^ 0x80] {
                    d[at] = new;
                    if new != old {
                        check(&d)
                    }
                }
                d[at] = old
            }
        }
    }
}
