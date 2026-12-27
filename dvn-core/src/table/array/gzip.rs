//! Reuse the seekable gzip decoder of the R reader. Validate the length
//! and checksum once, keeping only a cursor at the start of the voxels.
use super::{Array, Data, Format, HEADER, SIZE, nifti};
use crate::{
    Result, bad,
    rows::Text,
    table::r_stream::{Cursor, Step, Stop},
};
use std::{io::Read, ops::Range};

pub(super) fn nifti_header(head: &[u8]) -> bool {
    if !head.starts_with(b"\x1f\x8b\x08") {
        return false;
    }
    let mut header = [0; 348];
    flate2::read::GzDecoder::new(head)
        .read_exact(&mut header)
        .is_ok()
        && &header[344..] == b"n+1\0"
}

pub(super) struct Packed<T> {
    text: T,
    start: Cursor,
    here: Cursor,
    at: u64,
}

fn take<T: Text>(cursor: &mut Cursor, text: &mut T, into: &mut [u8]) -> Step<()> {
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

pub(super) fn open<T: Text>(size: u64, mut text: T) -> Step<Array<T>> {
    let mut cursor = Cursor::open(size, &mut text)?;
    let mut head = cursor.array::<352>(&mut text)?.to_vec();
    let end = nifti::offset(&head).map_err(Stop::Why)?;
    if end > HEADER {
        return Err(Stop::Why("the array header exceeds 8 MiB"));
    }
    head.resize(end as usize, 0);
    take(&mut cursor, &mut text, &mut head[352..])?;
    let grid = nifti::read(&head).map_err(Stop::Why)?;
    let start = cursor.copy()?;
    cursor.skip(grid.size().ok_or(Stop::Why(SIZE))?, &mut text)?;
    cursor.end(&mut text)?;
    let packed = Packed {
        text,
        here: start.copy()?,
        start,
        at: 0,
    };
    Array::new(Data::Packed(Box::new(packed)), Format::Nifti, grid, head).map_err(Stop::Why)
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
