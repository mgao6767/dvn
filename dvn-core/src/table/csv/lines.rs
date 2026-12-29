//! Read a delimited record across pieces and count its physical lines.
use super::Step;
use crate::{
    bad,
    rows::{Record, Text},
};
use std::ops::Range;

/// Bytes that no row is longer than.
const LONGEST: usize = 4 << 20;
const NO_TEXT: &str = "the file is not lines of text";

pub(super) struct Line {
    pub(super) range: Range<usize>,
    pub(super) breaks: u64,
}

/// Rows of a file, one after another from any place.
pub(super) struct Lines<T> {
    pub(super) text: T,
    pub(super) size: u64,
    pub(super) table_id: bool,
    /// The bytes that follow `buffer` in the file.
    at: u64,
    pub(super) buffer: Vec<u8>,
    used: usize,
}
impl<T: Text> Lines<T> {
    pub(super) fn new(text: T, size: u64, table_id: bool) -> Self {
        Self {
            text,
            size,
            table_id,
            at: 0,
            buffer: Vec::new(),
            used: 0,
        }
    }
    pub(super) fn place(&self) -> u64 {
        self.at - (self.buffer.len() - self.used) as u64
    }
    pub(super) fn seek(&mut self, to: u64) {
        self.buffer.clear();
        (self.at, self.used) = (to, 0)
    }
    /// Inspect the first two records without consuming them. Keep both
    /// in the buffer even when a quote or a line break straddles pieces.
    pub(super) fn header(&mut self) -> Step<(&[u8], &[u8])> {
        match self.read(0)? {
            Ok(Some(_)) => {}
            Ok(None) => return Ok(Err(NO_TEXT.into())),
            Err(why) => return Ok(Err(why)),
        }
        let first = self.used;
        let at = self.at;
        if let Err(why) = self.read(0)? {
            return Ok(Err(why));
        }
        // Preserve the t1 binary check. When the second row needs
        // another piece, its sample begins after the first row.
        let from = if self.at == at { 0 } else { first };
        let sample = &self.buffer[from..];
        let start = &self.buffer[..self.used];
        self.used = 0;
        if sample[..sample.len().min(64 << 10)].contains(&0) || start.contains(&0) {
            return Ok(Err(NO_TEXT.into()));
        }
        Ok(Ok((&start[..first], start)))
    }

    pub(super) fn next(&mut self) -> Step<Option<Line>> {
        self.read(self.used)
    }

    /// On refill, discard only the prefix the caller no longer needs.
    fn read(&mut self, mut discard: usize) -> Step<Option<Line>> {
        let mut seen = self.used;
        let mut record = Record::default();
        loop {
            if let Some(n) = record.end(&self.buffer[seen..], self.table_id) {
                let row = self.used..seen + n;
                self.used = row.end;
                return Ok(Ok(Some(Line {
                    range: row,
                    breaks: record.breaks + 1,
                })));
            }
            seen = self.buffer.len();
            if self.at >= self.size {
                let row = self.used..seen;
                self.used = seen;
                return Ok(match row.is_empty() {
                    true => Ok(None),
                    false if record.quoted => Err("a quote is never closed".into()),
                    false => Ok(Some(Line {
                        range: row,
                        breaks: record.breaks,
                    })),
                });
            }
            if seen - self.used > LONGEST {
                return Ok(Err(match record.quoted {
                    true => "a quote is not closed within 4 MiB".into(),
                    false => "a line is longer than 4 MiB".into(),
                }));
            }
            if discard != 0 {
                self.buffer.drain(..discard);
                seen -= discard;
                self.used -= discard;
                discard = 0;
            }
            let part = self.text.after(self.at, self.size)?;
            if part.is_empty() {
                return Err(bad("a file ended too early"));
            }
            self.buffer.extend_from_slice(part);
            self.at += part.len() as u64
        }
    }
}
