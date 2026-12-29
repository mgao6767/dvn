//! Locate the pages for a row range and read the selected columns.
use super::{
    super::{
        diff::Answer,
        parquet::{Fields, read},
    },
    DAMAGED, DENSE, HEAD, Head, LARGE, LIMIT, Open, Place, Rows, SPARE, STEP,
    dictionary::{Dictionary, Values},
    nested::Batch,
    pages::{Feed, encoding, unpack},
};
use crate::{Result, rows::Text};
use bytes::Bytes;
use parquet::{
    basic::Encoding,
    column::{page::Page, reader::get_column_reader},
};
use std::ops::Range;

impl<'a, 'f, T: Text> Rows<'a, 'f, T> {
    /// Read whole rows, one after another.
    pub fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<Answer<()>> {
        let width = self.width();
        into.clear();
        into.resize((rows.end - rows.start) as usize * width, 0);
        let mut start = 0;
        for column in 0..self.columns.len() {
            if self.columns[column].shown {
                continue;
            }
            let mut values = Values::new(self.columns[column].stored);
            let before = self.size(column);
            let mut row = rows.start;
            while row < rows.end {
                let left = (rows.end - row).min(STEP as u64) as usize;
                let n = match self.next(column, row, left, &mut values)? {
                    Ok(n) => n,
                    Err(why) => return Ok(Err(why)),
                };
                let done = (row - rows.start) as usize * width + start;
                self.write(
                    column,
                    row..row + n as u64,
                    &values,
                    &mut into[done..],
                    width,
                );
                row += n as u64
            }
            self.settle(column, before);
            start += self.columns[column].width()
        }
        Ok(Ok(()))
    }
    /// Write the cells of the rows that were decoded last. A null is all zeros already.
    fn write(
        &mut self,
        column: usize,
        rows: Range<u64>,
        values: &Values,
        into: &mut [u8],
        width: usize,
    ) {
        let c = &self.columns[column];
        if let Some(batch) = self.batch(column) {
            for (n, row) in rows.enumerate() {
                if let Some(text) = batch.cell(row) {
                    let cell = &mut into[n * width..][..33];
                    cell[0] = 2;
                    cell[1..].copy_from_slice(blake3::hash(text.as_bytes()).as_bytes())
                }
            }
            return;
        }
        let (kind, loose, near) = (c.kind, c.loose, c.near && c.holds() == "number");
        if c.width() == 9 {
            values.each(&self.levels, |n, raw| {
                let cell = &mut into[n * width..][..9];
                cell[0] = 1;
                cell[1..].copy_from_slice(&raw.short(kind))
            });
            return;
        }
        let open = self.places[column].as_mut().and_then(|p| p.open.as_mut());
        let mut dictionary = open.and_then(|open| open.dictionary.as_mut());
        values.each(&self.levels, |n, raw| {
            let hash = || {
                let mut hash = raw.hash(kind, loose);
                if near {
                    hash[24..].copy_from_slice(&raw.size(kind).to_le_bytes())
                }
                hash
            };
            let hash = match &mut dictionary {
                Some(dictionary) => dictionary.hash(raw.bytes(), hash),
                None => hash(),
            };
            let cell = &mut into[n * width..][..33];
            cell[0] = 1;
            cell[1..].copy_from_slice(&hash)
        })
    }
    pub(super) fn batch(&self, column: usize) -> Option<&Batch> {
        self.places[column].as_ref()?.batch.as_ref()
    }
    /// Bytes that are held for a column.
    pub(super) fn size(&self, column: usize) -> usize {
        let open = self.places[column].as_ref().and_then(|p| p.open.as_ref());
        open.map_or(0, Open::size) + self.batch(column).map_or(0, Batch::size)
    }
    /// Keep the page of a column for the next rows, or give it back if too much is held.
    /// The columns that were kept first stay, so that they gain at every step. `before` is
    /// what was held for this one.
    pub(super) fn settle(&mut self, column: usize, before: usize) {
        self.held = self.held - before + self.size(column);
        if self.held > self.most
            && let Some(place) = &mut self.places[column]
        {
            self.held -= place.open.take().map_or(0, |open| open.size());
            if self.held > self.most
                && let Some(batch) = place.batch.take()
            {
                self.held -= batch.size();
                self.places[column] = None
            }
        }
    }
    /// Decode up to `most` values of a column from this row on. Returns how many it were.
    pub(super) fn next(
        &mut self,
        column: usize,
        row: u64,
        most: usize,
        values: &mut Values,
    ) -> Result<Answer<usize>> {
        let mut place = self.places[column].take();
        let group = self.starts.partition_point(|&start| start <= row) - 1;
        if !matches!(&place, Some(p) if p.group == group && p.rows.start <= row) {
            place = Some(match self.enter(column, group) {
                Ok(place) => place,
                Err(why) => return Ok(Err(why)),
            })
        }
        let Some(mut place) = place else {
            return Ok(Err(DAMAGED));
        };
        if let Err(why) = self.reach(column, &mut place, row)? {
            return Ok(Err(why));
        }
        let c = &self.columns[column];
        if place.batch.is_some() {
            let count = (place.rows.end - row).min(most as u64);
            self.places[column] = Some(place);
            return Ok(Ok(count as usize));
        }
        let read = place.open.as_mut().map_or(Err(DAMAGED), |open| {
            open.skip(c, row)?;
            open.read(c, most, values, &mut self.levels)
        });
        self.places[column] = Some(place);
        Ok(read)
    }
    fn enter(&self, column: usize, group: usize) -> Answer<Place> {
        if group >= self.footer.groups.len() {
            return Err(DAMAGED);
        }
        let at = self
            .footer
            .chunk(group, self.columns[column].column)
            .at
            .clone();
        let (first, stop) = (self.starts[group], self.starts[group + 1]);
        if stop - first > (at.end - at.start).saturating_mul(DENSE) {
            return Err(DAMAGED);
        }
        Ok(Place {
            group,
            at: at.start,
            end: at.end,
            rows: first..first,
            page: None,
            dictionary: None,
            open: None,
            batch: None,
        })
    }
    /// Go on to the page that holds a row, and open it.
    fn reach(&mut self, column: usize, place: &mut Place, row: u64) -> Result<Answer<()>> {
        while place.rows.end <= row {
            let (head, len) = match self.head(place.at..place.end)? {
                Ok(found) => found,
                Err(why) => return Ok(Err(why)),
            };
            let from = place.at + len;
            place.at = match from.checked_add(head.stored) {
                Some(at) if at <= place.end => at,
                _ => return Ok(Err(DAMAGED)),
            };
            match head.kind {
                2 if place.dictionary.is_some() => return Ok(Err(DAMAGED)),
                2 => place.dictionary = Some((head, from)),
                0 | 3 => {
                    if self.columns[column].shape.is_some() {
                        place.page = Some((head, from));
                        if let Err(why) = self.open(column, place)? {
                            return Ok(Err(why));
                        }
                        let end = self.starts[place.group + 1];
                        if let Err(why) =
                            place.collect(&self.columns[column], end, self.limit as usize)
                        {
                            return Ok(Err(why));
                        }
                        continue;
                    }
                    let first = place.rows.end;
                    if head.values > self.starts[place.group + 1] - first {
                        return Ok(Err(DAMAGED));
                    }
                    place.rows = first..first + head.values;
                    place.page = Some((head, from))
                }
                _ => {}
            }
        }
        if place.batch.is_some() || matches!(&place.open, Some(open) if open.rows == place.rows) {
            return Ok(Ok(()));
        }
        self.open(column, place)
    }
    fn head(&mut self, bytes: Range<u64>) -> Result<Answer<(Head, u64)>> {
        let mut len = 256;
        loop {
            let end = bytes.end.min(bytes.start + len);
            let part = read(&mut self.text, bytes.start..end)?;
            let mut r = Fields {
                bytes: &part,
                at: 0,
            };
            if let Some(head) = Head::read(&mut r) {
                return Ok(Ok((head, r.at as u64)));
            }
            if end == bytes.end || len >= HEAD {
                return Ok(Err(DAMAGED));
            }
            len *= 16
        }
    }
    /// The unpacked bytes of a page.
    fn load(&mut self, codec: i64, head: &Head, at: u64) -> Result<Answer<Bytes>> {
        if head.stored > self.limit || head.size > self.limit {
            return Ok(Err(LARGE));
        }
        let bytes = read(&mut self.text, at..at + head.stored)?;
        if codec == 0 || !head.packed {
            return Ok(Ok(bytes.into()));
        }
        let plain = head.second.map_or(0, |s| s.1.saturating_add(s.2));
        let plain = plain.min(LIMIT + 1) as usize;
        let mut out = vec![0; head.size as usize];
        let (Some((levels, packed)), Some((into, rest))) = (
            bytes.split_at_checked(plain),
            out.split_at_mut_checked(plain),
        ) else {
            return Ok(Err(DAMAGED));
        };
        into.copy_from_slice(levels);
        // A page of nulls alone holds no values that could be packed.
        if !rest.is_empty()
            && let Err(why) = unpack(codec, packed, rest, &mut self.zstd)
        {
            return Ok(Err(why));
        }
        Ok(Ok(out.into()))
    }
    fn open(&mut self, column: usize, place: &mut Place) -> Result<Answer<()>> {
        let codec = self
            .footer
            .chunk(place.group, self.columns[column].column)
            .codec;
        let Some((head, at)) = place.page.clone() else {
            return Ok(Err(DAMAGED));
        };
        let mut open = place.open.take();
        let mut dictionary = open.as_mut().and_then(|open| open.dictionary.take());
        let known = dictionary.is_some();
        if head.size > SPARE as u64 {
            // Two large pages are never held at a time.
            open = None
        }
        if let Some((head, at)) = &place.dictionary
            && !known
            && matches!(
                place.page,
                Some((
                    Head {
                        encoding: 2 | 8,
                        ..
                    },
                    _
                ))
            )
        {
            // Every value takes some bytes in the file and 32 in memory.
            let least = match self.columns[column].length {
                0 => 4,
                length => length as u64,
            };
            if !matches!(head.encoding, 0 | 2) || head.values.saturating_mul(least) > head.size {
                return Ok(Err(DAMAGED));
            }
            if head.size.saturating_add(32 * head.values) > self.limit {
                return Ok(Err(LARGE));
            }
            let bytes = match self.load(codec, head, *at)? {
                Ok(bytes) => bytes,
                Err(why) => return Ok(Err(why)),
            };
            dictionary = Some(Dictionary::new(
                &self.columns[column],
                bytes,
                head.values as u32,
            ))
        }
        let bytes = match self.load(codec, &head, at)? {
            Ok(bytes) => bytes,
            Err(why) => return Ok(Err(why)),
        };
        let c = &self.columns[column];
        Ok((|| {
            let (step, count) = head.check(c, &bytes, dictionary.is_some(), self.limit)?;
            let (values, encoding) = (head.values as u32, encoding(head.encoding)?);
            let page = match head.second {
                None => Page::DataPage {
                    buf: bytes,
                    num_values: values,
                    encoding,
                    def_level_encoding: Encoding::RLE,
                    rep_level_encoding: Encoding::RLE,
                    statistics: None,
                },
                Some((nulls, defined, repeated)) => Page::DataPageV2 {
                    buf: bytes,
                    num_values: values,
                    encoding,
                    num_nulls: nulls as u32,
                    num_rows: head.rows.ok_or(DAMAGED)? as u32,
                    def_levels_byte_len: defined as u32,
                    rep_levels_byte_len: repeated as u32,
                    is_compressed: false,
                    statistics: None,
                },
            };
            let feed = Feed::default();
            let mut next = Open {
                reader: get_column_reader(c.say.clone(), Box::new(feed.clone())),
                feed,
                page,
                rows: place.rows.clone(),
                row: 0,
                step,
                seen: None,
                count,
                text: 0,
                dictionary,
            };
            match open {
                // The crate has read the page before to its end and knows the dictionary.
                Some(last)
                    if c.shape.is_none()
                        && last.row == last.rows.end
                        && known == next.dictionary.is_some() =>
                {
                    next.reader = last.reader;
                    next.feed = last.feed;
                    next.feed.with(|pages| pages.push_back(next.page.clone()));
                    next.begin()
                }
                _ => next.restart(c),
            }
            place.open = Some(next);
            Ok(())
        })())
    }
}
