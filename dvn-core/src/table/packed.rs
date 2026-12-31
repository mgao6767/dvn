//! The rows of compressed SAS files.
//!
//! Every row is packed on its own, and the pointers at the start of its page say where it
//! is. Which number a row has follows only from counting the rows of all pages before it.
//! So pages are compared first: those within stretches of equal bytes hold equal rows and
//! are left out. The rows of the others are counted from 0 on, without gaps, and compared as
//! those of any other table. The pages that were left out are only counted, up to the
//! last row that is listed, to give the rows their numbers.

mod decode;
mod reader;

use super::{
    diff::{self, ASTRAY, Answer, Plan, Rows},
    layout::{COMPRESSED, Format, Head, Layout},
    reader::Schema,
    sas::{self, Numbers},
    show::Mark,
};
use crate::{Result, diff::Span, list::Entry, report::Report, rows::Text};
use decode::{ross, runs};
use reader::Source;
use std::ops::Range;

pub(crate) use reader::{Count, single};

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
    /// A header can decline a format, but failure to read its bytes must
    /// propagate to both preview and diff with the original diagnostic.
    pub(crate) fn read(text: &mut impl Text, size: u64) -> Result<Answer<Self>> {
        let mut failed = None;
        let layout = Self::open(size, |into, at| {
            text.fill(into, at, size).map_err(|error| {
                failed = Some(error);
                crate::bad("the table cannot be read")
            })
        });
        match failed {
            Some(error) => Err(error),
            None => Ok(layout),
        }
    }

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
        d.clear();
        if !whole && page != self.first {
            if !text.append_range(at..at + lead, d)? {
                return Ok(None);
            }
            let Ok((_, _, count)) = sas::page(self.numbers, &d[lead as usize - 8..]) else {
                return Ok(None);
            };
            len = len.min(lead + (count * self.numbers.step()) as u64)
        }
        match text.append_range(at + d.len() as u64..at + len, d)? {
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
mod tests;
