use super::{
    super::{
        diff::{ASTRAY, Answer, Number, Rows, Value, Version},
        layout::{Column, Format},
    },
    Laid, Packed,
};
use crate::table::reader::{Coverage, Decode, Schema};
use crate::{Result, rows::Text};
use std::borrow::Cow;
use std::ops::Range;

/// Count the rows of some pages of the new version, if `true`, or of the old one. None if
/// there is anything that is not understood.
pub(crate) type Count<'a> = dyn Fn(bool, &Packed, &[Range<u64>]) -> Result<Option<Vec<u64>>> + 'a;

/// The rows of the pages that may differ, numbered from 0 without gaps.
pub(super) struct Reader<'a, T> {
    pub(super) packed: &'a Packed,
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
    pub(super) fn new(packed: &'a Packed, text: &'a mut T) -> Self {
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
    pub(super) fn number(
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

impl<T: Text> Schema for Reader<'_, T> {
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
}

impl<T: Text> Decode for Reader<'_, T> {
    fn value<'a>(&self, column: usize, cell: &'a [u8]) -> Cow<'a, [u8]> {
        self.packed
            .layout
            .value(&self.columns()[column], cell)
            .into()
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
    fn full(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<Value> {
        Ok(self.packed.layout.full(&self.columns()[column], cell))
    }
    fn matches(&self, field: &super::super::lookup::Field<'_>, cell: &[u8]) -> Option<bool> {
        field.fixed(&self.packed.layout, &self.columns()[field.column], cell)
    }
}

impl<T: Text> Coverage for Reader<'_, T> {
    fn marked(&self) -> bool {
        self.marked
    }
}

impl<T: Text> Rows for Reader<'_, T> {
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
    fn offset(&mut self, row: u64) -> Result<Option<u64>> {
        Ok(self.seek(row)?.then(|| {
            let (at, _) = self.places[(row - self.held.start) as usize];
            self.packed.place(self.page) + u64::from(at)
        }))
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
pub(super) enum Source<'a, T> {
    Plain(Version<'a, T>),
    Packed(Reader<'a, T>),
}

impl<'a, T: Text> Source<'a, T> {
    pub(super) fn new((laid, text): (&'a Laid, &'a mut T)) -> Result<Self> {
        Ok(match laid {
            Laid::Plain(layout) => Self::Plain(Version::open(layout, text)?),
            Laid::Packed(packed) => Self::Packed(Reader::new(packed, text)),
        })
    }
    pub(super) fn rows(&mut self) -> &mut dyn Rows {
        match self {
            Self::Plain(rows) => rows,
            Self::Packed(rows) => rows,
        }
    }
}
