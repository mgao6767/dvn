//! Lines of fields between delimiters, such as CSV.
//!
//! A line is regular if it ends in LF, has the expected number of fields and, where the
//! shape says so, a CR before its LF. The split bytes hold the first field of every regular
//! line, each followed by LF, then the second fields, and so on, and at last all other
//! bytes in their order. A quote hides delimiters up to the next quote or the end of its
//! line. A field that holds a line break therefore makes two odd lines, which costs a
//! little space but lets a chunk start anywhere.
use super::{Split, number, varint};
use crate::{Result, bad, buffer::Buffer, format::Reader};

const COLUMNS: std::ops::RangeInclusive<u64> = 2..=4096;
/// Bytes looked at together.
const BLOCK: usize = 64;
/// Delimiters that `detect` knows, the most likely one first.
const DELIMITERS: [u8; 4] = *b",\t;|";

/// The shape of a stretch of delimited text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Text {
    pub delimiter: u8,
    /// Fields of a regular line: 2 to 4096.
    pub columns: u16,
    /// Regular lines end in CR LF, and the split bytes leave out their CR.
    pub crlf: bool,
}
/// Which lines of a chunk were regular.
pub(crate) struct Side {
    /// Pairs of numbers as stored: odd bytes, and the regular rows after them.
    runs: Vec<u8>,
    odd: usize,
    rows: usize,
    bytes: usize,
}
impl Side {
    /// Regular lines.
    pub fn rows(&self) -> usize {
        self.rows
    }
    pub fn bytes(&self) -> usize {
        self.bytes
    }
}
/// The shape of these bytes, which may start and end within a line. A guess.
pub(crate) fn detect(raw: &[u8]) -> Option<Text> {
    let head = &raw[..raw.len().min(4096)];
    let control = |b: &u8| b.is_ascii_control() && !b"\t\n\r".contains(b);
    if head.iter().any(control) {
        return None;
    }
    let lines = sample(raw);
    if lines.len() < 8 {
        return None;
    }
    let crlf = lines.iter().filter(|l| l.ends_with(b"\r\n")).count() * 2 > lines.len();
    let fields: Vec<_> = lines.iter().map(|line| fields(line)).collect();
    let mut best: Option<Text> = None;
    for (n, delimiter) in DELIMITERS.into_iter().enumerate() {
        let mut counts: Vec<u64> = fields.iter().map(|f| f[n]).collect();
        counts.sort_unstable();
        let median = counts[counts.len() / 2];
        let same = counts.iter().filter(|c| **c == median).count();
        if COLUMNS.contains(&median)
            && same * 5 >= counts.len() * 3
            && best.as_ref().is_none_or(|b| median > b.columns.into())
        {
            best = Some(Text {
                delimiter,
                columns: median as u16,
                crlf,
            })
        }
    }
    best
}
/// Up to 16 whole lines at each of four places, so that one odd stretch does not decide.
fn sample(raw: &[u8]) -> Vec<&[u8]> {
    /// Bytes read at one place, which bounds the time spent on data without lines.
    const REACH: usize = 128 << 10;
    let mut lines = Vec::with_capacity(64);
    let mut done = 0;
    for place in 0..4 {
        let start = done.max(raw.len() / 4 * place);
        let part = &raw[start..raw.len().min(start + REACH)];
        // Only a line feed before it shows that a line is whole.
        let cut = start == 0 || raw[start - 1] != b'\n';
        for (n, line) in part.split_inclusive(|b| *b == b'\n').enumerate() {
            if n == 16 + usize::from(cut) || !line.ends_with(b"\n") {
                break;
            }
            done = done.max(start) + line.len();
            if n > 0 || !cut {
                lines.push(line)
            }
        }
    }
    lines
}
/// Fields of a line for each of the known delimiters.
fn fields(line: &[u8]) -> [u64; 4] {
    let mut fields = [1; 4];
    let mut quoted = false;
    for b in line {
        if *b == b'"' {
            quoted = !quoted
        } else if !quoted && let Some(n) = DELIMITERS.iter().position(|d| d == b) {
            fields[n] += 1
        }
    }
    fields
}
impl Text {
    /// Bytes that a regular line loses.
    fn dropped(&self) -> usize {
        self.crlf.into()
    }
    pub fn split(&self, raw: &[u8]) -> Split {
        let lines = Lines::of(self, raw);
        let columns = usize::from(self.columns);
        let mut out = Buffer::new(raw.len() - lines.rows * self.dropped());
        let mut at = 0;
        for column in 0..columns {
            let last = column + 1 == columns;
            let end = 1 + if last { self.dropped() } else { 0 };
            for row in lines.starts.chunks_exact(columns + 1) {
                let from = row[column] as usize;
                let len = row[column + 1] as usize - end - from;
                put(&mut out, at, raw, from, len, b'\n');
                at += len + 1
            }
        }
        out[at..].copy_from_slice(&lines.odd);
        let mut side = Vec::with_capacity(lines.runs.len() + 4);
        varint(lines.count, &mut side);
        side.extend(lines.runs);
        Split { bytes: out, side }
    }
    /// Read the runs of a chunk of `len` bytes and refuse those that cannot belong to it.
    pub fn side(&self, r: &mut Reader<'_>, len: usize) -> Result<Side> {
        let wrong = || bad("invalid runs of regular lines");
        let count = number(r)?;
        let stored = r.0;
        // A run takes two bytes or more, so a false count ends this loop early.
        let (mut odd, mut rows) = (0u64, 0u64);
        for n in 0..count {
            let (o, r) = (number(r)?, number(r)?);
            if o == 0 && (n != 0 || r == 0) || r == 0 && n + 1 != count {
                return Err(wrong());
            }
            odd = odd.checked_add(o).ok_or_else(wrong)?;
            rows = rows.checked_add(r).ok_or_else(wrong)?;
        }
        let rest = (len as u64).checked_sub(odd).ok_or_else(wrong)?;
        let least = u64::from(self.columns) + self.dropped() as u64;
        let fits = match rows {
            0 => rest == 0,
            // `split` finds no regular lines in more than this.
            _ => len <= u32::MAX as usize && rows.checked_mul(least).is_some_and(|n| n <= rest),
        };
        if !fits {
            return Err(wrong());
        }
        // Neither number is above `len` now.
        let (odd, rows) = (odd as usize, rows as usize);
        Ok(Side {
            runs: stored[..stored.len() - r.0.len()].to_vec(),
            odd,
            rows,
            bytes: len - rows * self.dropped(),
        })
    }
    /// The inverse of `split`. It needs no quotes: line feeds alone end the fields.
    pub fn join(&self, side: &Side, bytes: &[u8]) -> Result<Buffer> {
        let wrong = || bad("columns disagree with the runs of regular lines");
        let columns = usize::from(self.columns);
        let fields = side.rows.checked_mul(columns).ok_or_else(wrong)?;
        let end = bytes.len().checked_sub(side.odd).ok_or_else(wrong)?;
        if bytes.len() != side.bytes || bytes.len() > u32::MAX as usize && fields != 0 {
            return Err(wrong());
        }
        let starts = starts(&bytes[..end], fields).ok_or_else(wrong)?;
        let mut out = Buffer::new(bytes.len() + side.rows * self.dropped());
        let (mut at, mut from, mut row) = (0, end, 0);
        let mut runs = Reader(&side.runs);
        while !runs.0.is_empty() {
            let odd = number(&mut runs)? as usize;
            let regular = number(&mut runs)? as usize;
            out[at..at + odd].copy_from_slice(&bytes[from..from + odd]);
            at += odd;
            from += odd;
            for first in row..row + regular {
                let mut field = first;
                for _ in 0..columns {
                    let start = starts[field] as usize;
                    let len = starts[field + 1] as usize - 1 - start;
                    put(&mut out, at, bytes, start, len, self.delimiter);
                    at += len + 1;
                    field += side.rows
                }
                // The last field got a delimiter too, where the line has to end.
                if self.crlf {
                    out[at - 1] = b'\r';
                    at += 1
                }
                out[at - 1] = b'\n'
            }
            row += regular
        }
        if at != out.len() {
            return Err(wrong());
        }
        Ok(out)
    }
    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend([self.delimiter, self.crlf.into()]);
        varint(self.columns.into(), out)
    }
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        let head = r.take(2)?;
        let columns = number(r)?;
        if b"\n\r\"".contains(&head[0]) || head[1] > 1 || !COLUMNS.contains(&columns) {
            return Err(bad("invalid shape of delimited text"));
        }
        Ok(Self {
            delimiter: head[0],
            columns: columns as u16,
            crlf: head[1] == 1,
        })
    }
}
/// The lines of a chunk.
struct Lines {
    /// For every regular line where each field starts, and where the next line does.
    starts: Vec<u32>,
    rows: usize,
    /// All other lines.
    odd: Vec<u8>,
    /// The runs as stored, and how many they are.
    runs: Vec<u8>,
    count: u64,
    /// The run that is not stored yet.
    run: (usize, usize),
}
impl Lines {
    fn of(shape: &Text, raw: &[u8]) -> Self {
        let mut lines = Self {
            starts: Vec::new(),
            rows: 0,
            odd: Vec::new(),
            runs: Vec::new(),
            count: 0,
            run: (0, 0),
        };
        if raw.len() > u32::MAX as usize {
            // Too long for the index. Chunks never are, but any bytes must come through.
            lines.leave(raw);
        } else {
            lines.find(shape, raw);
        }
        if lines.run != (0, 0) {
            lines.store()
        }
        lines
    }
    fn find(&mut self, shape: &Text, raw: &[u8]) {
        let width = usize::from(shape.columns) + 1;
        self.starts.reserve(raw.len() / 4 + 1);
        self.starts.push(0);
        // Where the current line starts in `starts`, and all ones while a quote is open.
        let (mut line, mut open) = (0, 0u64);
        blocks(raw, |base, block, valid| {
            let ends = marks(block, b'\n') & valid;
            let quotes = marks(block, b'"') & valid;
            let hidden = hidden(quotes, ends, open);
            open = 0u64.wrapping_sub(hidden >> 63);
            let mut found = marks(block, shape.delimiter) & valid & !hidden | ends;
            while found != 0 {
                let bit = found.trailing_zeros();
                found &= found - 1;
                let next = base + bit as usize + 1;
                self.starts.push(next as u32);
                if ends >> bit & 1 == 0 {
                    continue;
                }
                if self.starts.len() == line + width && (!shape.crlf || raw[next - 2] == b'\r') {
                    self.rows += 1;
                    self.run.1 += 1;
                    line += width
                } else {
                    let start = self.starts[line] as usize;
                    self.leave(&raw[start..next]);
                    self.starts.truncate(line)
                }
                self.starts.push(next as u32)
            }
        });
        let start = self.starts[line] as usize;
        self.leave(&raw[start..]);
        self.starts.truncate(line)
    }
    /// Take bytes that belong to no regular line.
    fn leave(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        if self.run.1 != 0 {
            self.store()
        }
        self.run.0 += bytes.len();
        self.odd.extend_from_slice(bytes)
    }
    fn store(&mut self) {
        let (odd, rows) = std::mem::take(&mut self.run);
        varint(odd as u64, &mut self.runs);
        varint(rows as u64, &mut self.runs);
        self.count += 1
    }
}
/// Where every field starts, and the end. None unless line feeds end just this many
/// fields and the last of them ends the bytes.
fn starts(bytes: &[u8], fields: usize) -> Option<Vec<u32>> {
    if fields > bytes.len() {
        return None;
    }
    let mut starts = Vec::with_capacity(fields + 1 + BLOCK);
    starts.push(0);
    blocks(bytes, |base, block, valid| {
        if starts.len() > fields + 1 {
            return;
        }
        let mut found = marks(block, b'\n') & valid;
        while found != 0 {
            starts.push((base + found.trailing_zeros() as usize + 1) as u32);
            found &= found - 1
        }
    });
    let whole = starts.len() == fields + 1 && starts[fields] as usize == bytes.len();
    whole.then_some(starts)
}
/// Copy a field and end it. Most fields are short, and copying a fixed length is faster.
/// What that writes too much is overwritten by the next field, since `out` fills in order.
#[inline(always)]
fn put(out: &mut [u8], at: usize, from: &[u8], start: usize, len: usize, end: u8) {
    if len <= 16
        && let Some(from) = from.get(start..start + 16)
        && let Some(out) = out.get_mut(at..at + 16)
    {
        out.copy_from_slice(from)
    } else {
        out[at..at + len].copy_from_slice(&from[start..start + len])
    }
    out[at + len] = end
}
/// Pass on the bytes in blocks: the offset, the block, and a bit for each byte that
/// counts. Only the last block may have others.
#[inline(always)]
fn blocks(bytes: &[u8], mut each: impl FnMut(usize, &[u8; BLOCK], u64)) {
    let (whole, rest) = bytes.as_chunks::<BLOCK>();
    for (n, block) in whole.iter().enumerate() {
        each(n * BLOCK, block, u64::MAX)
    }
    if !rest.is_empty() {
        let mut block = [0; BLOCK];
        block[..rest.len()].copy_from_slice(rest);
        each(
            whole.len() * BLOCK,
            &block,
            u64::MAX >> (BLOCK - rest.len()),
        )
    }
}
/// One bit for every byte that equals `byte`, the first byte lowest. It works on eight
/// bytes at once in plain arithmetic, so it is as good on every processor.
#[inline(always)]
fn marks(block: &[u8; BLOCK], byte: u8) -> u64 {
    const LOW: u64 = u64::from_ne_bytes([127; 8]);
    let pattern = u64::from_ne_bytes([byte; 8]);
    let mut marks = 0;
    for (n, word) in block.as_chunks::<8>().0.iter().enumerate() {
        let differs = u64::from_le_bytes(*word) ^ pattern;
        // The top bit of each byte that is zero in `differs`.
        let equal = !(((differs & LOW) + LOW) | differs | LOW);
        // The product moves these eight bits next to each other.
        marks |= ((equal >> 7).wrapping_mul(0x0102_0408_1020_4080) >> 56) << (8 * n)
    }
    marks
}
/// One bit for every byte after an open quote. `open` is all ones if the block starts so.
#[inline(always)]
fn hidden(quotes: u64, ends: u64, open: u64) -> u64 {
    // Each bit becomes the parity of the quotes up to it.
    let mut hidden = quotes;
    for shift in [1, 2, 4, 8, 16, 32] {
        hidden ^= hidden << shift
    }
    hidden ^= open;
    // A line feed closes an open quote, which turns around everything after it.
    while hidden & ends != 0 {
        hidden ^= u64::MAX << (hidden & ends).trailing_zeros()
    }
    hidden
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(delimiter: u8, columns: u16, crlf: bool) -> Text {
        Text {
            delimiter,
            columns,
            crlf,
        }
    }
    /// Numbers that only look random.
    struct Dice(u64);
    impl Dice {
        fn roll(&mut self, sides: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 20) as usize % sides
        }
        fn shape(&mut self) -> Text {
            shape(b',', 2 + self.roll(4) as u16, self.roll(2) == 1)
        }
        fn text(&mut self, most: usize) -> Vec<u8> {
            // Few of the rarer bytes, or hardly any line would be regular.
            let alphabet = [&b"a,\n\r\""[..], b"aaa,,,,\n\n", b"aa,,,,\"\"\n"][self.roll(3)];
            let lines = self.roll(2) == 1;
            let mut text = Vec::new();
            for _ in 0..self.roll(most + 1) {
                match alphabet[self.roll(alphabet.len())] {
                    b'\n' if lines => text.extend(b"\r\n"),
                    b => text.push(b),
                }
            }
            text
        }
    }
    /// What `split` must return, written for clarity and not for speed.
    fn slow(shape: &Text, raw: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut columns = vec![Vec::new(); shape.columns.into()];
        let (mut odd, mut runs) = (Vec::new(), vec![(0, 0)]);
        for line in raw.split_inclusive(|b| *b == b'\n') {
            let mut fields = vec![Vec::new()];
            let mut quoted = false;
            for b in line {
                quoted ^= *b == b'"';
                if *b == shape.delimiter && !quoted {
                    fields.push(Vec::new())
                } else {
                    fields.last_mut().unwrap().push(*b)
                }
            }
            let end: &[u8] = if shape.crlf { b"\r\n" } else { b"\n" };
            if fields.len() == columns.len() && line.ends_with(end) {
                let last = fields.last_mut().unwrap();
                last.truncate(last.len() - end.len());
                for (column, field) in columns.iter_mut().zip(fields) {
                    column.extend(field);
                    column.push(b'\n')
                }
                runs.last_mut().unwrap().1 += 1
            } else {
                if runs.last().unwrap().1 != 0 {
                    runs.push((0, 0))
                }
                runs.last_mut().unwrap().0 += line.len() as u64;
                odd.extend(line)
            }
        }
        runs.retain(|run| *run != (0, 0));
        let mut side = Vec::new();
        varint(runs.len() as u64, &mut side);
        for (odd, rows) in runs {
            varint(odd, &mut side);
            varint(rows, &mut side)
        }
        columns.push(odd);
        (columns.concat(), side)
    }
    /// Split and join, and return the number of regular lines.
    fn round(shape: &Text, raw: &[u8]) -> usize {
        let split = shape.split(raw);
        let (bytes, stored) = slow(shape, raw);
        assert_eq!(split.bytes[..], bytes, "{shape:?} {raw:?}");
        assert_eq!(split.side, stored, "{shape:?} {raw:?}");
        let mut r = Reader(&split.side);
        let side = shape.side(&mut r, raw.len()).unwrap();
        r.end().unwrap();
        assert_eq!(side.bytes(), split.bytes.len());
        assert_eq!(shape.join(&side, &split.bytes).unwrap()[..], *raw);
        side.rows
    }

    #[test]
    fn stored_bytes_stay_as_they_are() {
        let commas = shape(b',', 2, false);
        let split = commas.split(b"a,b\nodd\n\"x,y\",2\n,\nz");
        assert_eq!(split.bytes[..], *b"a\n\"x,y\"\n\nb\n2\n\nodd\nz");
        assert_eq!(split.side, [3, 0, 1, 4, 2, 1, 0]);
        let mut stored = Vec::new();
        commas.write(&mut stored);
        assert_eq!(stored, [b',', 0, 2]);

        let windows = shape(b';', 300, true);
        let row = [&[b';'; 299][..], b"x\r\n"].concat();
        let split = windows.split(&[&row[..], b"c;d\n"].concat());
        assert_eq!(split.bytes[..], [&[b'\n'; 299][..], b"x\nc;d\n"].concat());
        assert_eq!(split.side, [2, 0, 1, 4, 0]);
        stored.clear();
        windows.write(&mut stored);
        assert_eq!(stored, [b';', 1, 0xac, 2]);
    }
    #[test]
    fn any_bytes_come_back() {
        let mut dice = Dice(0x1234_5678_9abc_def1);
        let mut rows = 0;
        for n in 0..24_000 {
            let most = if n % 4 == 0 { 300 } else { 24 };
            let text = dice.text(most);
            rows += round(&dice.shape(), &text)
        }
        assert!(rows > 10_000, "only {rows} regular lines");
        for delimiter in [0, b'a', 200, 255] {
            let bytes: Vec<u8> = (0..3000)
                .map(|_| [delimiter, b'\n', 0, 200, 128, 1][dice.roll(6)])
                .collect();
            assert!(round(&shape(delimiter, 2, false), &bytes) > 0)
        }
    }
    #[test]
    fn lines_of_every_kind_come_back() {
        let cases: [(&[u8], usize, usize); 12] = [
            (b"", 0, 0),
            (b"cut\n1,2\n3,4\n5", 2, 0),
            (b"1,\"a,b\"\n2,c\n", 2, 0),
            (b"1,\"a\nb\"\n2,c\n", 2, 0),
            (b"1,2\n1,2,3\n1\n\n4,5\n", 2, 0),
            (b"1,\"2\n3,4\n\"5,6\n7,8\n", 3, 0),
            (b"1,2\r\n3,4\n5,6\r\n", 3, 2),
            (b"1,2\r\r\n\r\n,\r\n", 2, 2),
            (b"no\nfields\n\nhere\n", 0, 0),
            (b"1,2\n3,4", 1, 0),
            (b"1,2\r\n3,4\r", 1, 1),
            (b"\n", 0, 0),
        ];
        for (raw, lf, crlf) in cases {
            assert_eq!(round(&shape(b',', 2, false), raw), lf, "{raw:?}");
            assert_eq!(round(&shape(b',', 2, true), raw), crlf, "{raw:?}")
        }
        // A quote stays open across blocks, and long fields take the other way to copy.
        let long = [&[b'a'; 70][..], b",\"", &[b','; 200], b"\",b\n"].concat();
        assert_eq!(round(&shape(b',', 3, false), &long.repeat(3)), 3);
        // A line feed that is the last byte of a block closes a quote as well.
        let edge = [&b"\""[..], &[b','; 62], b"\n1,2\n"].concat();
        assert_eq!(round(&shape(b',', 2, false), &edge), 1);
    }
    #[test]
    fn damage_is_refused_or_keeps_the_length() {
        let mut dice = Dice(0xfeed_beef_1234_5677);
        let mut joined = 0;
        for _ in 0..20_000 {
            let (shape, raw) = (dice.shape(), dice.text(60));
            let split = shape.split(&raw);
            let (mut bytes, mut stored) = (split.bytes.to_vec(), split.side);
            let mut len = raw.len();
            match dice.roll(5) {
                0 => len = dice.roll(80),
                1 => stored.truncate(dice.roll(stored.len())),
                2 | 3 => {
                    let at = dice.roll(stored.len());
                    stored[at] = [0, 1, 2, 3, 127, 128, 255][dice.roll(7)]
                }
                _ => {}
            }
            if !bytes.is_empty() {
                let at = dice.roll(bytes.len());
                bytes[at] = b"a\n,"[dice.roll(3)]
            }
            let Ok(side) = shape.side(&mut Reader(&stored), len) else {
                continue;
            };
            assert!(side.bytes() <= len);
            // The caller compares the lengths, but `join` must not rely on it.
            let fits = side.bytes() == bytes.len();
            if let Ok(out) = shape.join(&side, &bytes) {
                assert!(fits);
                assert_eq!(out.len(), len);
                joined += 1
            }
            bytes.resize(side.bytes(), b'\n');
            if let Ok(out) = shape.join(&side, &bytes) {
                assert_eq!(out.len(), len)
            }
            // A side that was read for another shape.
            let _ = dice.shape().join(&side, &bytes);
        }
        assert!(joined > 1000, "only {joined} joined")
    }
    #[test]
    fn runs_that_cannot_be_are_refused() {
        let side = |shape: &Text, runs: &[u64], len| {
            let mut stored = Vec::new();
            runs.iter().for_each(|n| varint(*n, &mut stored));
            shape.side(&mut Reader(&stored), len).map(|side| side.rows)
        };
        let (lf, crlf) = (shape(b',', 3, false), shape(b',', 3, true));
        assert_eq!(side(&lf, &[0], 0).unwrap(), 0);
        assert_eq!(side(&lf, &[1, 0, 2], 6).unwrap(), 2);
        assert_eq!(side(&crlf, &[1, 0, 2], 8).unwrap(), 2);
        assert_eq!(side(&lf, &[2, 5, 1, 4, 0], 12).unwrap(), 1);
        let refused: [(&Text, &[u64], usize); 15] = [
            (&lf, &[0], 1),
            (&lf, &[1, 0, 2], 5),
            (&crlf, &[1, 0, 2], 7),
            (&lf, &[1, 0, 0], 0),
            (&lf, &[1, 4, 0], 5),
            (&lf, &[1, 6, 0], 5),
            (&lf, &[2, 1, 0, 1, 1], 9),
            (&lf, &[2, 0, 1, 0, 1], 9),
            (&lf, &[2, 0, 1, 0, 0], 9),
            (&lf, &[2, 0, 1], 9),
            (&lf, &[1, 0, u64::MAX], 9),
            (&lf, &[1, 0, u64::MAX / 3 + 1], 9),
            (&lf, &[2, 1, u64::MAX, 1, 1], 9),
            (&lf, &[2, u64::MAX, 1, 1, 1], 9),
            (&lf, &[u64::MAX, 0, 1], 9),
        ];
        for (shape, runs, len) in refused {
            assert!(side(shape, runs, len).is_err(), "{runs:?} for {len}")
        }
    }
    #[test]
    fn shapes_are_checked() {
        for good in [
            shape(b',', 2, false),
            shape(b'\t', 4096, true),
            shape(0, 9, false),
        ] {
            let mut stored = Vec::new();
            good.write(&mut stored);
            let mut r = Reader(&stored);
            assert_eq!(Text::read(&mut r).unwrap(), good);
            r.end().unwrap();
            assert!(Text::read(&mut Reader(&stored[..stored.len() - 1])).is_err())
        }
        for wrong in [
            &[b'\n', 0, 2][..],
            &[b'\r', 0, 2],
            &[b'"', 0, 2],
            &[b',', 2, 2],
            &[b',', 0, 0],
            &[b',', 0, 1],
            &[b',', 0, 0x81, 32],
            &[b',', 0, 0x82, 0x80, 4],
            &[b',', 0, 0x82, 0],
        ] {
            assert!(Text::read(&mut Reader(wrong)).is_err(), "{wrong:?}")
        }
    }
    #[test]
    fn shapes_are_guessed() {
        let table = |line: fn(usize) -> String| (0..400).map(line).collect::<String>();
        let commas = table(|n| format!("{n},\"b, {n}\",{},x;y\n", n * 7));
        assert_eq!(detect(commas.as_bytes()), Some(shape(b',', 4, false)));
        // It need not start or end with a line, and a stretch of something else is fine.
        let mixed = [&commas[3..], &"free text\n".repeat(200), &commas].concat();
        assert_eq!(detect(mixed.as_bytes()), Some(shape(b',', 4, false)));
        let tabs = table(|n| format!("{n}\ta,b\t\r\n"));
        assert_eq!(detect(tabs.as_bytes()), Some(shape(b'\t', 3, true)));
        let tie = table(|n| format!("{n};a,b\n"));
        assert_eq!(detect(tie.as_bytes()), Some(shape(b',', 2, false)));
        let bars = table(|n| format!("{n}|a|b\n"));
        assert_eq!(detect(bars.as_bytes()), Some(shape(b'|', 3, false)));
        assert_eq!(
            detect("a,b\n".repeat(9).as_bytes()),
            Some(shape(b',', 2, false))
        );
        assert_eq!(detect("a,b\n".repeat(8).as_bytes()), None);

        let wide = |n: usize| [&",".repeat(n - 1), "\n"].concat().repeat(20);
        assert_eq!(
            detect(wide(4096).as_bytes()),
            Some(shape(b',', 4096, false))
        );
        assert_eq!(detect(wide(4097).as_bytes()), None);

        let prose = "It was late, and the lamp was low.\nNobody spoke\n\
                     for a while; then, at last, the door,\nold as it was, opened,\n\
                     and in came the cat.\n\n"
            .repeat(30);
        assert_eq!(detect(prose.as_bytes()), None);
        assert_eq!(detect(include_bytes!("mod.rs")), None);
        assert_eq!(detect(include_bytes!("../buffer.rs")), None);
        let binary: Vec<u8> = (0..9000u32).map(|n| ((n * n) >> 5) as u8).collect();
        assert_eq!(detect(&binary), None);
        assert_eq!(detect(&vec![b'a'; 1 << 20]), None);
        assert_eq!(detect(b""), None);
    }
}
