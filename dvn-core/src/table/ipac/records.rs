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
    fn records<T: Text>(&self, text: T, size: u64) -> Records<'_, T> {
        Records {
            header: self,
            count: 0,
            complete: false,
            notes: Vec::new(),
            cursor: Cursor {
                text,
                size,
                at: self.start,
                row: Vec::new(),
            },
            next: 0,
            step: 256,
            places: Vec::new(),
        }
    }

    pub(crate) fn lookup<T: Text>(
        &self,
        text: T,
        size: u64,
        query: &mut crate::table::lookup::Query<'_>,
    ) -> Result<()> {
        query.scan(&mut self.records(text, size), Records::advance)
    }

    pub(crate) fn open<T: Text>(&self, text: T, size: u64, limit: u64) -> Result<Records<'_, T>> {
        let mut rows = self.records(text, size);
        let mut scratch = Vec::with_capacity(self.width);
        while rows.count < limit {
            let at = rows.cursor.at;
            let n = rows.count;
            if !rows.advance(&mut scratch)? {
                break;
            }
            if n.is_multiple_of(rows.step) {
                // At most one MiB of offsets even for very short rows.
                if rows.places.len() == 1 << 17 {
                    rows.places = rows.places.into_iter().step_by(2).collect();
                    rows.step *= 2;
                }
                rows.places.push(at);
            }
        }
        rows.complete = rows.cursor.at == size;
        rows.cursor.at = self.start;
        Ok(rows)
    }
}

impl<T: Text> Records<'_, T> {
    /// Check every field, including those outside the selected key.
    fn advance(&mut self, into: &mut Vec<u8>) -> Result<bool> {
        if self.cursor.at == self.cursor.size {
            return Ok(false);
        }
        if self.count.is_multiple_of(256) {
            crate::watch::check()?;
        }
        let line = self.header.line + self.count;
        into.clear();
        self.header.encode(self.cursor.next(line)?, line, into)?;
        self.count += 1;
        Ok(true)
    }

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
