use super::{super::varint, BLOCK, Lines, Text};

impl Lines {
    pub(super) fn of(shape: &Text, raw: &[u8]) -> Self {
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
pub(super) fn starts(bytes: &[u8], fields: usize) -> Option<Vec<u32>> {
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
pub(super) fn put(out: &mut [u8], at: usize, from: &[u8], start: usize, len: usize, end: u8) {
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
