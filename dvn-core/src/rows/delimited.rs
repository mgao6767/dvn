//! Split records and their fields. A doubled quote inside a quoted field
//! keeps it open, even when the two quotes are in different pieces.

const BOM: &[u8] = b"\xef\xbb\xbf";

/// A quote after an ordinary character can be part of a measurement.
/// At the beginning of a piece, the preceding byte is in the last piece.
#[inline]
fn opens(part: &[u8], at: usize, last: Option<u8>, mark: Option<&[u8]>) -> bool {
    let before = if at == 0 { last } else { Some(part[at - 1]) };
    before.is_none_or(|b| b",\t;|\"".contains(&b)) || mark == Some(&part[..at])
}

/// The high bit of each byte of a word that is the same as in the other one.
#[inline]
fn equal_bytes(word: u64, other: u64) -> u64 {
    const LOW: u64 = u64::MAX / 255 * 0x7f;
    let differs = word ^ other;
    !(((differs & LOW) + LOW) | differs | LOW)
}

/// Fields of a line. A separator between double quotes belongs to its field.
#[inline]
pub(crate) fn fields(line: &[u8], comma: u8) -> Split<'_> {
    Split {
        line,
        start: Some(0),
        at: 0,
        found: 0,
        comma: u64::from_ne_bytes([comma; 8]),
        quoted: false,
        records: false,
    }
}

/// It looks at eight bytes at a time.
#[derive(Clone)]
pub(crate) struct Split<'a> {
    line: &'a [u8],
    /// Where the next field starts, if there is one.
    start: Option<usize>,
    /// The bytes up to here were looked at. `found` marks the unquoted separators in
    /// the last eight, the first byte in the lowest bits.
    at: usize,
    found: u64,
    comma: u64,
    quoted: bool,
    records: bool,
}

impl Split<'_> {
    /// Keep the original split whenever it fits. An unmatched quote
    /// can hide a separator in a row such as `1,6",desk`. Accept the
    /// record reader's boundaries only when the row then closes and
    /// has exactly the expected width. A t1 ID always uses fields().
    pub fn with_width(self, width: usize) -> Self {
        if open(self.line) {
            self.counted(width).0
        } else {
            self
        }
    }

    /// A reader validating each row already counts the fields. Check
    /// the final quote state of that pass instead of scanning ahead.
    #[inline]
    pub fn counted(mut self, width: usize) -> (Self, usize) {
        let mut original = self.clone();
        let count = original.count_fields();
        if count != width && original.quoted {
            let mut other = self.clone();
            other.records = true;
            if other.count_fields() == width && !other.quoted {
                self.records = true;
                return (self, width);
            }
        }
        (self, count)
    }

    /// For validation, count the separators in a word all at once.
    /// There is a final field even when it is empty.
    fn count_fields(&mut self) -> usize {
        let mut count = 1;
        while self.word() {
            count += self.found.count_ones() as usize;
        }
        count
    }

    /// Mark separators outside quotes, leaving any padding unmarked.
    #[inline]
    fn word(&mut self) -> bool {
        let rest = self.line.get(self.at..).unwrap_or_default();
        if rest.is_empty() {
            return false;
        }
        let (word, used) = match rest.first_chunk() {
            Some(word) => (*word, u64::MAX),
            None => {
                let mut word = [0; 8];
                word[..rest.len()].copy_from_slice(rest);
                (word, u64::MAX >> (64 - 8 * rest.len()))
            }
        };
        let word = u64::from_le_bytes(word);
        let quotes = equal_bytes(word, u64::from_ne_bytes([b'"'; 8]));
        self.found = equal_bytes(word, self.comma) & used;
        if quotes != 0 {
            self.found &= !self.inside(quotes);
        } else if self.quoted {
            self.found = 0;
        }
        self.at += 8;
        true
    }

    /// Each quote reverses the state from its byte onwards. For the
    /// usual split, three shifts give the parity up to every byte.
    /// The last bit carries the state into the next word.
    #[inline]
    fn inside(&mut self, mut quotes: u64) -> u64 {
        let mut mask = if self.quoted { u64::MAX } else { 0 };
        if self.records {
            while quotes != 0 {
                let bit = quotes.trailing_zeros();
                if mask >> 63 != 0 || opens(self.line, self.at + bit as usize / 8, None, Some(BOM))
                {
                    mask ^= u64::MAX << bit;
                }
                quotes &= quotes - 1;
            }
        } else {
            quotes ^= quotes << 8;
            quotes ^= quotes << 16;
            quotes ^= quotes << 32;
            mask ^= quotes;
        }
        self.quoted = mask >> 63 != 0;
        mask
    }
}

impl<'a> Iterator for Split<'a> {
    type Item = &'a [u8];
    #[inline]
    fn next(&mut self) -> Option<&'a [u8]> {
        let start = self.start?;
        while self.found == 0 {
            if !self.word() {
                self.start = None;
                return Some(&self.line[start..]);
            }
        }
        let n = self.at - 8 + self.found.trailing_zeros() as usize / 8;
        self.found &= self.found - 1;
        self.start = Some(n + 1);
        Some(&self.line[start..n])
    }
}

/// Whether a quote is still open where a line ends. The lines after it then belong to the
/// same field, and what separates fields in them separates nothing.
pub(super) fn open(line: &[u8]) -> bool {
    !memchr::memchr_iter(b'"', line).count().is_multiple_of(2)
}

/// A record may cross a chunk boundary, even between two quotes of a pair.
#[derive(Default)]
pub(crate) struct Record {
    pub quoted: bool,
    pub breaks: u64,
    last: Option<u8>,
    /// What remains if the preceding pieces were exactly a prefix
    /// of the byte order mark. An empty suffix permits a quote next.
    mark: Option<&'static [u8]>,
}

impl Record {
    /// How much of this part ends the record, or None if it goes on.
    pub fn end(&mut self, part: &[u8], table_id: bool) -> Option<usize> {
        let mark = if self.last.is_none() {
            Some(BOM)
        } else {
            self.mark
        };
        for n in memchr::memchr2_iter(b'"', b'\n', part) {
            if part[n] == b'"' {
                // The t1 definition counts every quote, even one in plain text.
                if self.quoted || table_id || opens(part, n, self.last, mark) {
                    self.quoted = !self.quoted
                }
            } else if !self.quoted {
                return Some(n + 1);
            } else {
                self.breaks += 1
            }
        }
        self.mark = mark.and_then(|rest| rest.strip_prefix(part));
        self.last = part.last().copied().or(self.last);
        None
    }
}

/// The first row. If a quote never closes, keep the first line on its own.
pub(super) fn split_first(start: &[u8]) -> &[u8] {
    let mut row = Record::default();
    match row.end(start, false) {
        Some(n) => &start[..n],
        None if row.quoted => start
            .split_inclusive(|&b| b == b'\n')
            .next()
            .unwrap_or_default(),
        None => start,
    }
}
