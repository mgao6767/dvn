//! Reuse the seekable gzip decoder of the R reader. Validate the length
//! and checksum once, keeping only a cursor at the start of the voxels.
use super::{Array, Data, Format, HEADER, SIZE, mrc, nifti};
use crate::{
    Result, bad,
    rows::Text,
    table::r_stream::{Cursor, Step, Stop},
};
use std::{io::Read, ops::Range};

pub(super) fn format(head: &[u8]) -> Option<Format> {
    if !head.starts_with(b"\x1f\x8b\x08") {
        return None;
    }
    let mut header = [0; 348];
    flate2::read::GzDecoder::new(head)
        .read_exact(&mut header)
        .ok()?;
    if header.starts_with(b"SIMPLE  = ") {
        Some(Format::Fits)
    } else if nifti::starts(&header) {
        Some(Format::Nifti)
    } else if mrc::starts(&header) {
        Some(Format::Mrc)
    } else {
        None
    }
}

pub(super) struct Packed<T> {
    text: T,
    start: Cursor,
    here: Cursor,
    at: u64,
}

pub(super) fn take<T: Text>(cursor: &mut Cursor, text: &mut T, into: &mut [u8]) -> Step<()> {
    let mut rest = into;
    while !rest.is_empty() {
        let part = cursor.some(text)?;
        let n = part.len().min(rest.len());
        rest[..n].copy_from_slice(&part[..n]);
        cursor.eat(n);
        rest = &mut rest[n..];
    }
    Ok(())
}

pub(super) fn open<T: Text>(format: Format, size: u64, mut text: T) -> Step<Array<T>> {
    let mut cursor = Cursor::open(size, &mut text)?;
    let (first, offset, read): (usize, super::Header<u64>, super::Header<super::Grid>) =
        match format {
            Format::Mrc => (1024, mrc::offset, mrc::read),
            _ => (352, nifti::offset, nifti::read),
        };
    let mut head = vec![0; first];
    take(&mut cursor, &mut text, &mut head)?;
    let end = offset(&head).map_err(Stop::Why)?;
    if end > HEADER {
        return Err(Stop::Why("the array header exceeds 8 MiB"));
    }
    head.resize(end as usize, 0);
    take(&mut cursor, &mut text, &mut head[first..])?;
    let grid = read(&head).map_err(Stop::Why)?;
    let start = cursor.copy()?;
    cursor.skip(grid.stored().ok_or(Stop::Why(SIZE))?, &mut text)?;
    cursor.end(&mut text)?;
    let packed = Packed {
        text,
        here: start.copy()?,
        start,
        at: 0,
    };
    Array::new(Data::Packed(Box::new(packed)), format, grid, head).map_err(Stop::Why)
}

impl<T: Text> Packed<T> {
    pub fn read(&mut self, range: Range<u64>, into: &mut Vec<u8>) -> Result<()> {
        let mut read = || -> Step<()> {
            if range.start < self.at {
                self.here = self.start.copy()?;
                self.at = 0;
            }
            self.here.skip(range.start - self.at, &mut self.text)?;
            into.resize((range.end - range.start) as usize, 0);
            take(&mut self.here, &mut self.text, into)?;
            self.at = range.end;
            Ok(())
        };
        read().map_err(|why| match why {
            Stop::Why(why) => bad(why),
            Stop::Fail(error) => error,
        })
    }
}
