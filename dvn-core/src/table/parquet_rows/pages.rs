//! Read bounded Parquet pages and check lengths before decompressing them.
use super::{
    super::{diff::Answer, parquet::Fields},
    Cells, DAMAGED, Head, LARGE, PACKED, SPARE, STEP,
    dictionary::Values,
    say,
    values::numbers,
};
use bytes::Bytes;
use parquet::{
    basic::{Encoding, Type as Physical},
    column::{
        page::{Page, PageMetadata, PageReader},
        reader::{ColumnReader, get_column_reader},
    },
    errors::Result as Decoded,
};
use std::{
    collections::VecDeque,
    io::Read,
    sync::{Arc, Mutex, PoisonError},
};
use zstd_safe::DCtx;

impl Head {
    pub(super) fn read(r: &mut Fields<'_>) -> Option<Self> {
        let mut top = [None; 3];
        let mut says = None;
        let mut last = 0;
        while let Some((id, kind)) = r.field(&mut last)? {
            match id {
                1..=3 => top[id as usize - 1] = Some(r.int(kind)?),
                5 | 7 | 8 => says = Some((id, numbers(r, kind)?)),
                _ => {
                    r.skip(kind)?;
                }
            }
        }
        let [kind, size, stored] = top;
        let size_of = |n: Option<i64>| n.and_then(|n| u64::try_from(n).ok());
        let mut head = Self {
            kind: kind?,
            size: size_of(size)?,
            stored: size_of(stored)?,
            values: 0,
            encoding: 0,
            second: None,
            rows: None,
            levels: (3, 3),
            packed: true,
        };
        match (head.kind, says) {
            (0, Some((5, says))) => {
                head.values = size_of(says[0])?;
                head.encoding = says[1]?;
                head.levels = (says[2]?, says[3]?)
            }
            (2, Some((7, says))) => {
                head.values = size_of(says[0])?;
                head.encoding = says[1]?
            }
            (3, Some((8, says))) => {
                head.values = size_of(says[0])?;
                head.rows = Some(size_of(says[2]).filter(|&rows| rows <= head.values)?);
                head.encoding = says[3]?;
                head.second = Some((size_of(says[1])?, size_of(says[4])?, size_of(says[5])?));
                head.packed = says[6] != Some(0)
            }
            (0 | 2 | 3, _) => return None,
            _ => {}
        }
        (head.values <= i32::MAX as u64).then_some(head)
    }
    /// Check the unpacked bytes of a page of values, as far as the crate would take their
    /// word. Returns how many values may be decoded at a time and, when the
    /// length implies it, the count of non-null values to check after decoding.
    pub(super) fn check(
        &self,
        c: &Cells,
        bytes: &Bytes,
        dictionary: bool,
        limit: u64,
    ) -> Answer<(usize, Option<usize>)> {
        let nulls = self.second.map_or(0, |s| s.0);
        let most = self.values.checked_sub(nulls).ok_or(DAMAGED)?;
        let repeated = c.say.max_rep_level() > 0;
        let mut from = 0;
        match self.second {
            Some((_, defined, rep)) => {
                if (!repeated && rep != 0) || (!c.optional && defined != 0) {
                    return Err(DAMAGED);
                }
                from = usize::try_from(defined.checked_add(rep).ok_or(DAMAGED)?)
                    .map_err(|_| DAMAGED)?;
            }
            None if c.optional && self.levels.0 != 3 || repeated && self.levels.1 != 3 => {
                return Err(DAMAGED);
            }
            None => {
                for _ in 0..usize::from(c.optional) + usize::from(repeated) {
                    let n = bytes
                        .get(from..)
                        .and_then(|b| b.first_chunk())
                        .ok_or(DAMAGED)?;
                    from = (from + 4)
                        .checked_add(u32::from_le_bytes(*n) as usize)
                        .ok_or(DAMAGED)?;
                }
            }
        }
        let values = bytes.get(from..).ok_or(DAMAGED)?;
        let part = |from: usize| bytes.slice_ref(&values[from..]);
        // For a list of records the definition levels settle which
        // positions the page's null count includes. Keep the encoded
        // count to check against the values actually read.
        let records = c.shape.as_ref().and_then(|s| s.record_level()).is_some();
        let exact = !c.optional || self.second.is_some() && !records;
        let counted = |bytes: &[u8]| {
            let (count, end) = differences(bytes).ok_or(DAMAGED)?;
            match count > most || exact && count != most {
                true => Err(DAMAGED),
                // Two lengths of each value are held in memory.
                false if count > limit / 16 => Err(LARGE),
                false => Ok((count, end)),
            }
        };
        let text = matches!(
            c.stored,
            Physical::BYTE_ARRAY | Physical::FIXED_LEN_BYTE_ARRAY
        );
        let mut expected = None;
        let mut longest = c.length.max(1);
        match (self.encoding, c.stored) {
            (0, _) if records && c.length != 0 => {
                if !values.len().is_multiple_of(c.length) {
                    return Err(DAMAGED);
                }
                expected = Some(values.len() / c.length);
            }
            (0, _) => {}
            (2 | 8, Physical::BOOLEAN) => return Err(DAMAGED),
            (2 | 8, _) if dictionary => {}
            (3, Physical::BOOLEAN) => {}
            (5, Physical::INT32 | Physical::INT64) => {
                let (count, _) = counted(values)?;
                expected = (!exact).then_some(count as usize);
            }
            (6, _) if text => {
                let (count, end) = counted(values)?;
                expected = (!exact).then_some(count as usize);
                lengths(None, part(0), count, values.len() - end)?;
            }
            (7, _) if text => {
                let (count, end) = counted(values)?;
                expected = (!exact).then_some(count as usize);
                let (others, last) = counted(&values[end..])?;
                if others != count {
                    return Err(DAMAGED);
                }
                let room = values.len() - end - last;
                longest = lengths(Some(part(0)), part(end), count, room)?.max(1)
            }
            (9, _) if c.length != 0 && values.len().is_multiple_of(c.length) => {
                let count = (values.len() / c.length) as u64;
                expected = Some(count as usize);
                if count > most || exact && count != most {
                    return Err(DAMAGED);
                }
            }
            _ => return Err(DAMAGED),
        }
        Ok(((SPARE / longest).clamp(1, STEP), expected))
    }
}

/// How many numbers a list of packed differences holds, and where it ends.
pub(super) fn differences(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut r = Fields { bytes, at: 0 };
    let (block, parts, count) = (r.number()?, r.number()?, r.number()?);
    r.number()?;
    let each = block.checked_div(parts).filter(|&n| n != 0)?;
    let mut left = count.saturating_sub(1);
    while left != 0 {
        r.number()?;
        for &width in r.take(parts)? {
            // What the rest of the last block says has no meaning.
            if left != 0 {
                r.take(each.checked_mul(width.into())? / 8)?;
                left = left.saturating_sub(each)
            }
        }
    }
    Some((count, r.at))
}

/// Check the lengths of so many texts, which the crate would believe. `fronts` says how much
/// each text repeats of the one before, and `rests` how much follows in `room` bytes.
/// Returns the longest one.
pub(super) fn lengths(
    fronts: Option<Bytes>,
    rests: Bytes,
    count: u64,
    mut room: usize,
) -> Answer<usize> {
    let say = say(Physical::INT32, 4, 0, 0)?;
    let list = |bytes| {
        let feed = Feed::default();
        feed.with(|pages| {
            pages.push_back(Page::DataPage {
                buf: bytes,
                num_values: count as u32,
                encoding: Encoding::DELTA_BINARY_PACKED,
                def_level_encoding: Encoding::RLE,
                rep_level_encoding: Encoding::RLE,
                statistics: None,
            })
        });
        (get_column_reader(say.clone(), Box::new(feed)), Vec::new())
    };
    let (mut fronts, mut rests) = (fronts.map(list), list(rests));
    let mut levels = Vec::new();
    let mut next = |(from, into): &mut (ColumnReader, Vec<i32>), n: usize| {
        let mut values = Values::Short(std::mem::take(into));
        let read = guarded(|| values.read(from, n, &mut levels, None))?;
        match values {
            Values::Short(values) if read.0 == n && values.len() == n => *into = values,
            _ => return Err(DAMAGED),
        }
        Ok(())
    };
    let (mut last, mut longest) = (0, 0);
    let mut left = count as usize;
    while left != 0 {
        let n = left.min(STEP);
        next(&mut rests, n)?;
        if let Some(fronts) = &mut fronts {
            next(fronts, n)?
        }
        for (k, &rest) in rests.1.iter().enumerate() {
            let front = fronts.as_ref().map_or(0, |fronts| fronts.1[k]);
            let (Ok(front), Ok(rest)) = (usize::try_from(front), usize::try_from(rest)) else {
                return Err(DAMAGED);
            };
            if front > last || rest > room {
                return Err(DAMAGED);
            }
            room -= rest;
            last = front + rest;
            longest = longest.max(last)
        }
        left -= n
    }
    Ok(longest)
}
pub(super) fn encoding(n: i64) -> Answer<Encoding> {
    Ok(match n {
        0 => Encoding::PLAIN,
        2 => Encoding::PLAIN_DICTIONARY,
        3 => Encoding::RLE,
        5 => Encoding::DELTA_BINARY_PACKED,
        6 => Encoding::DELTA_LENGTH_BYTE_ARRAY,
        7 => Encoding::DELTA_BYTE_ARRAY,
        8 => Encoding::RLE_DICTIONARY,
        9 => Encoding::BYTE_STREAM_SPLIT,
        _ => return Err(DAMAGED),
    })
}

/// Unpack a page into exactly the bytes that it should fill.
pub(super) fn unpack(
    codec: i64,
    bytes: &[u8],
    out: &mut [u8],
    zstd: &mut Option<DCtx<'static>>,
) -> Answer<()> {
    let filled = match codec {
        1 => snap::raw::Decoder::new().decompress(bytes, out).ok(),
        2 => {
            let mut unpacked = flate2::read::MultiGzDecoder::new(bytes);
            let whole = unpacked.read_exact(out).is_ok();
            // Nothing may follow, and the checksum at the end is read with this.
            (whole && matches!(unpacked.read(&mut [0]), Ok(0))).then_some(out.len())
        }
        4 => {
            use brotli_decompressor::{
                BrotliDecompressStream, BrotliResult, BrotliState, StandardAlloc,
            };
            // Only the standard window. A stream must occupy the whole page and
            // fit the output buffer the header allowed it.
            let mut state =
                BrotliState::new_strict(StandardAlloc {}, StandardAlloc {}, StandardAlloc {});
            let (mut left, mut written) = (bytes.len(), 0);
            let result = BrotliDecompressStream(
                &mut left,
                &mut 0,
                bytes,
                &mut out.len(),
                &mut written,
                out,
                &mut 0,
                &mut state,
            );
            (left == 0 && matches!(result, BrotliResult::ResultSuccess)).then_some(written)
        }
        5 => framed(bytes, out).or_else(|| lz4_flex::block::decompress_into(bytes, out).ok()),
        6 => {
            if zstd.is_none() {
                *zstd = DCtx::try_create()
            }
            zstd.as_mut().and_then(|z| z.decompress(out, bytes).ok())
        }
        7 => lz4_flex::block::decompress_into(bytes, out).ok(),
        _ => return Err(PACKED),
    };
    match filled == Some(out.len()) {
        true => Ok(()),
        false => Err(DAMAGED),
    }
}

/// The older of two ways to store LZ4, that of Hadoop: blocks behind their two lengths.
fn framed(mut bytes: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut done = 0;
    while let Some((head, rest)) = bytes.split_first_chunk::<8>() {
        let [a, b, c, d, lengths @ ..] = *head;
        let size = u32::from_be_bytes([a, b, c, d]) as usize;
        let (block, rest) = rest.split_at_checked(u32::from_be_bytes(lengths) as usize)?;
        let into = out.get_mut(done..)?.get_mut(..size)?;
        if lz4_flex::block::decompress_into(block, into).ok()? != size {
            return None;
        }
        done += size;
        bytes = rest
    }
    bytes.is_empty().then_some(done)
}

/// Pages on their way to the crate, which wants to own where they come from.
#[derive(Clone, Default)]
pub(super) struct Feed(Arc<Mutex<VecDeque<Page>>>);

impl Feed {
    pub(super) fn with<R>(&self, f: impl FnOnce(&mut VecDeque<Page>) -> R) -> R {
        f(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

impl Iterator for Feed {
    type Item = Decoded<Page>;
    fn next(&mut self) -> Option<Self::Item> {
        self.get_next_page().transpose()
    }
}

impl PageReader for Feed {
    fn get_next_page(&mut self) -> Decoded<Option<Page>> {
        Ok(self.with(VecDeque::pop_front))
    }
    fn peek_next_page(&mut self) -> Decoded<Option<PageMetadata>> {
        Ok(self.with(|pages| {
            pages.front().map(|page| PageMetadata {
                num_rows: None,
                num_levels: page.is_data_page().then_some(page.num_values() as usize),
                is_dict: page.is_dictionary_page(),
            })
        }))
    }
    fn skip_next_page(&mut self) -> Decoded<()> {
        self.with(VecDeque::pop_front);
        Ok(())
    }
}

/// Run the crate, which may panic at what it reads.
pub(super) fn guarded<R>(f: impl FnOnce() -> Decoded<R>) -> Answer<R> {
    match super::super::contained(f) {
        Some(Ok(value)) => Ok(value),
        _ => Err(DAMAGED),
    }
}
