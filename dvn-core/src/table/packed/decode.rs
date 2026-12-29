use super::Row;

impl Row<'_> {
    fn next(&mut self, len: usize) -> Option<&mut [u8]> {
        let start = self.at;
        self.at = start.checked_add(len)?;
        self.bytes.get_mut(start..self.at)
    }
    fn fill(&mut self, byte: u8, len: usize) -> Option<()> {
        self.next(len)?.fill(byte);
        Some(())
    }
    fn copy(&mut self, bytes: &[u8]) -> Option<()> {
        self.next(bytes.len())?.copy_from_slice(bytes);
        Some(())
    }
    /// Repeat bytes that stand this far back. They must all be there already.
    fn again(&mut self, back: usize, len: usize) -> Option<()> {
        let from = self.at.checked_sub(back)?;
        if len > back || self.at + len > self.bytes.len() {
            return None;
        }
        self.bytes.copy_within(from..from + len, self.at);
        self.at += len;
        Some(())
    }
}
pub(super) fn byte(d: &mut &[u8]) -> Option<usize> {
    d.split_off_first().map(|b| usize::from(*b))
}

/// The upper half of a byte is a command. The lower one belongs to its length. Other
/// readers take 2 for a copy of 96 bytes and more and do not know 3. Rows come
/// out whole only if both go on where 0 and 1 end.
pub(super) fn runs(mut d: &[u8], out: &mut Row<'_>) -> Option<()> {
    while let Some(first) = byte(&mut d) {
        let low = first & 15;
        let command = first >> 4;
        let len = match command {
            0..=3 => (first & 63) << 8 | byte(&mut d)?,
            4..=7 => low << 8 | byte(&mut d)?,
            _ => low,
        };
        let copied = match command {
            0..=3 => len + 64,
            8 => len + 1,
            9 => len + 17,
            10 => len + 33,
            11 => len + 49,
            _ => 0,
        };
        match command {
            4 => out.fill(byte(&mut d)? as u8, len + 18),
            5 => out.fill(b'@', len + 17),
            6 => out.fill(b' ', len + 17),
            7 => out.fill(0, len + 17),
            12 => out.fill(byte(&mut d)? as u8, len + 3),
            13 => out.fill(b'@', len + 2),
            14 => out.fill(b' ', len + 2),
            15 => out.fill(0, len + 2),
            _ => out.copy(d.split_off(..copied)?),
        }?
    }
    Some(())
}

/// Each bit of two bytes says whether a byte follows as it is or a command.
pub(super) fn ross(mut d: &[u8], out: &mut Row<'_>) -> Option<()> {
    while !d.is_empty() {
        let bits = byte(&mut d)? << 8 | byte(&mut d)?;
        for bit in (0..16).rev() {
            if d.is_empty() {
                break;
            }
            let first = byte(&mut d)?;
            if bits >> bit & 1 == 0 {
                out.fill(first as u8, 1)?;
                continue;
            }
            let (command, low) = (first >> 4, first & 15);
            let next = byte(&mut d)?;
            let far = low + 3 + (next << 4);
            match command {
                0 => out.fill(next as u8, low + 3),
                1 => out.fill(byte(&mut d)? as u8, low + (next << 4) + 19),
                2 => out.again(far, byte(&mut d)? + 16),
                _ => out.again(far, command),
            }?
        }
    }
    Some(())
}
