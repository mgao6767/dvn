//! Locate physical records without assuming that line endings or the
//! optional padding after the last field are uniform.
use super::Header;
use crate::{
    Error, Result, bad,
    rows::{Text, group},
};
use std::ops::Range;

const LONGEST: usize = 64 << 10;

struct Cursor<T> {
    text: T,
    size: u64,
    at: u64,
    row: Vec<u8>,
}

impl<T: Text> Cursor<T> {
    fn next(&mut self, line: u64) -> Result<&[u8]> {
        self.row.clear();
        while self.at < self.size {
            let bytes = self.text.after(self.at, self.size)?;
            if bytes.is_empty() {
                return Err(bad("a file ended too early"));
            }
            let end = memchr::memchr(b'\n', bytes);
            let n = end.unwrap_or(bytes.len());
            if self.row.len() + n > LONGEST {
                return Err(invalid(line, "the line is too long"));
            }
            self.row.extend_from_slice(&bytes[..n]);
            self.at += n as u64;
            if end.is_some() {
                self.at += 1;
                break;
            }
        }
        Ok(self.row.strip_suffix(b"\r").unwrap_or(&self.row))
    }
}

pub(super) fn invalid(line: u64, why: &str) -> Error {
    Error::invalid(format!("IPAC line {}: {why}", group(line))).named("not-a-table")
}

pub(crate) struct Records<'a, T> {
    pub(super) header: &'a Header,
    pub(super) count: u64,
    pub(super) complete: bool,
    pub(super) notes: Vec<String>,
    cursor: Cursor<T>,
    next: u64,
    step: u64,
    places: Vec<u64>,
}

impl Header {
    pub(crate) fn open<T: Text>(&self, text: T, size: u64, limit: u64) -> Result<Records<'_, T>> {
        let mut cursor = Cursor {
            text,
            size,
            at: self.start,
            row: Vec::new(),
        };
        let mut count = 0u64;
        let mut step = 256;
        let mut places = Vec::new();
        let mut scratch = Vec::with_capacity(self.width);
        while cursor.at < size && count < limit {
            if count.is_multiple_of(256) {
                crate::watch::check()?;
            }
            if count.is_multiple_of(step) {
                // At most one MiB of offsets even for very short rows.
                if places.len() == 1 << 17 {
                    places = places.into_iter().step_by(2).collect();
                    step *= 2;
                }
                places.push(cursor.at);
            }
            let line = self.line + count;
            scratch.clear();
            self.encode(cursor.next(line)?, line, &mut scratch)?;
            count += 1;
        }
        let complete = cursor.at == size;
        cursor.at = self.start;
        Ok(Records {
            header: self,
            count,
            complete,
            notes: Vec::new(),
            cursor,
            next: 0,
            step,
            places,
        })
    }
}

impl<T: Text> Records<'_, T> {
    pub(super) fn read_rows(&mut self, range: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        into.clear();
        if range.is_empty() {
            return Ok(true);
        }
        if range.end > self.count {
            return Ok(false);
        }
        let block = range.start / self.step;
        if self.next > range.start || self.next < block * self.step {
            self.cursor.at = self.places[block as usize];
            self.next = block * self.step;
        }
        while self.next < range.end {
            if self.next.is_multiple_of(256) {
                crate::watch::check()?;
            }
            let line = self.header.line + self.next;
            let row = self.cursor.next(line)?;
            if self.next >= range.start {
                self.header.encode(row, line, into)?;
            }
            self.next += 1;
        }
        Ok(true)
    }
}
