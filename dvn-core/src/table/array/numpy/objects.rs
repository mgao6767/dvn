//! Object arrays store a Python pickle. Recognize only the fixed ndarray
//! envelope followed by a list of literals. No imports, calls or object
//! construction. References are indices into a bounded, non-recursive arena.
use super::{Answer, BAD, Contents, LARGE, SIZE, TYPE, Type};
use crate::table::layout::plain;
use std::{borrow::Cow, fmt::Write};

enum Item<'a> {
    Null,
    Text(&'a str),
    Bytes(Cow<'a, [u8]>),
    Scalar(String),
    Sequence(u8, Vec<usize>),
}

struct Reader<'a> {
    rest: &'a [u8],
    frame: Option<usize>,
    memo: Vec<usize>,
    items: Vec<Item<'a>>,
    left: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Answer<&'a [u8]> {
        let (v, rest) = self.rest.split_at_checked(n).ok_or(SIZE)?;
        if self.frame.is_some_and(|end| rest.len() < end) {
            return Err(BAD);
        }
        self.rest = rest;
        Ok(v)
    }

    fn int(&mut self, n: usize) -> Answer<usize> {
        let v = super::uint(false, self.take(n)?, 0, n).ok_or(BAD)?;
        usize::try_from(v).map_err(|_| SIZE)
    }

    fn peek(&mut self) -> Answer<u8> {
        if Some(self.rest.len()) == self.frame {
            self.frame = None;
        }
        if self.rest.first() == Some(&0x95) {
            if self.frame.is_some() {
                return Err(BAD);
            }
            self.take(1)?;
            let n = self.int(8)?;
            self.frame = Some(self.rest.len().checked_sub(n).ok_or(SIZE)?);
        }
        self.rest.first().copied().ok_or(SIZE)
    }

    fn expect(&mut self, bytes: &[u8]) -> Answer<()> {
        for &byte in bytes {
            if self.peek()? != byte {
                return Err(TYPE);
            }
            self.take(1)?;
        }
        Ok(())
    }

    fn remember(&mut self, id: usize) -> Answer<()> {
        let op = self.peek()?;
        let n = match op {
            0x94 => 0,
            b'q' => 1,
            b'r' => 4,
            _ => return Ok(()),
        };
        self.take(1)?;
        if n > 0 && self.int(n)? != self.memo.len() {
            return Err(BAD);
        }
        self.memo.push(id);
        Ok(())
    }

    fn save(&mut self, bytes: &[u8]) -> Answer<()> {
        self.expect(bytes)?;
        self.remember(usize::MAX)
    }

    fn string(&mut self) -> Answer<&'a str> {
        let op = self.take(1)?[0];
        let n = match op {
            0x8c => 1,
            b'X' => 4,
            0x8d => 8,
            _ => return Err(TYPE),
        };
        let len = self.int(n)?;
        str::from_utf8(self.take(len)?).map_err(|_| BAD)
    }

    fn word(&mut self, allowed: &[&str]) -> Answer<()> {
        self.peek()?;
        if !allowed.contains(&self.string()?) {
            return Err(TYPE);
        }
        self.remember(usize::MAX)
    }

    fn integer(&mut self, op: u8) -> Answer<i128> {
        Ok(match op {
            b'K' => self.int(1)? as i128,
            b'M' => self.int(2)? as i128,
            b'J' => self.int(4)? as i32 as i128,
            0x8a | 0x8b => {
                let n = self.int(if op == 0x8a { 1 } else { 4 })?;
                if n > 16 {
                    return Err(TYPE);
                }
                let data = self.take(n)?;
                let mut bytes = [if data.last().is_some_and(|b| *b >= 128) {
                    255
                } else {
                    0
                }; 16];
                bytes[..n].copy_from_slice(data);
                i128::from_le_bytes(bytes)
            }
            _ => return Err(TYPE),
        })
    }

    fn envelope(&mut self, shape: &[u64], first: bool) -> Answer<()> {
        if !matches!(self.rest, [0x80, 2..=5, ..]) {
            return Err(TYPE);
        }
        let version = self.take(2)?[1];
        if version >= 4 {
            self.word(&["numpy.core.multiarray", "numpy._core.multiarray"])?;
            self.word(&["_reconstruct"])?;
            self.save(&[0x93])?;
            self.word(&["numpy"])?;
            self.word(&["ndarray"])?;
            self.save(&[0x93])?;
        } else {
            if self.rest.starts_with(b"cnumpy._") {
                self.save(b"cnumpy._core.multiarray\n_reconstruct\n")?;
            } else {
                self.save(b"cnumpy.core.multiarray\n_reconstruct\n")?;
            }
            self.save(b"cnumpy\nndarray\n")?;
        }
        self.save(b"K\0\x85")?;
        if version == 2 {
            self.save(b"c_codecs\nencode\n")?;
            self.word(&["b"])?;
            self.word(&["latin1"])?;
            self.save(&[0x86])?;
            self.save(b"R")?;
        } else {
            self.save(b"C\x01b")?;
        }
        self.save(&[0x87])?;
        self.save(b"R")?;
        self.expect(b"(K\x01")?;
        if shape.len() > 3 {
            self.expect(b"(")?;
        }
        for &dim in shape {
            let op = self.peek()?;
            self.take(1)?;
            if self.integer(op)? != i128::from(dim) {
                return Err(SIZE);
            }
        }
        self.save(&[match shape.len() {
            0 => b')',
            n @ 1..=3 => 0x84 + n as u8,
            _ => b't',
        }])?;
        if version >= 4 {
            self.expect(b"h\x03")?;
            self.word(&["dtype"])?;
            self.save(&[0x93])?;
        } else {
            self.save(b"cnumpy\ndtype\n")?;
        }
        self.word(&["O8", "O4"])?;
        self.save(b"\x89\x88\x87")?;
        self.save(b"R")?;
        self.expect(b"(K\x03")?;
        self.word(&["|"])?;
        self.save(b"NNNJ\xff\xff\xff\xffJ\xff\xff\xff\xffK?t")?;
        self.expect(&[b'b', if first { 0x88 } else { 0x89 }])
    }

    fn values(&mut self, legacy: bool) -> Answer<usize> {
        let mut stack = Vec::new();
        let mut marks = Vec::new();
        loop {
            self.left = self.left.checked_sub(64).ok_or(LARGE)?;
            let op = self.peek()?;
            self.take(1)?;
            let base = marks.last().copied().unwrap_or(0);
            let item = match op {
                b't' if marks.is_empty() && stack.len() == 1 => {
                    self.remember(usize::MAX)?;
                    self.expect(b"b.")?;
                    if !self.rest.is_empty() {
                        return Err(BAD);
                    }
                    return Ok(stack[0]);
                }
                b'(' => {
                    marks.push(stack.len());
                    continue;
                }
                // Protocol 2 spells bytes as a Latin-1 string. Slots 3
                // and 5 are fixed by the codecs envelope above.
                b'h' if legacy && self.rest.first() == Some(&3) => {
                    self.take(1)?;
                    let text = self.string()?;
                    self.remember(usize::MAX)?;
                    self.save(b"h\x05\x86")?;
                    self.expect(b"R")?;
                    let bytes = text
                        .chars()
                        .map(|c| u8::try_from(c).map_err(|_| BAD))
                        .collect::<Answer<Vec<_>>>()?;
                    Item::Bytes(Cow::Owned(bytes))
                }
                b'h' | b'j' => {
                    let k = self.int(if op == b'h' { 1 } else { 4 })?;
                    let id = *self.memo.get(k).ok_or(BAD)?;
                    if id >= self.items.len() {
                        return Err(TYPE);
                    }
                    stack.push(id);
                    continue;
                }
                b'N' => Item::Null,
                0x88 | 0x89 => Item::Scalar((op == 0x88).to_string()),
                b'G' => {
                    let v = f64::from_be_bytes(self.take(8)?.try_into().unwrap());
                    Item::Scalar(plain(v, v))
                }
                b'K' | b'M' | b'J' | 0x8a | 0x8b => Item::Scalar(self.integer(op)?.to_string()),
                0x8c | b'X' | 0x8d | b'C' | b'B' | 0x8e => {
                    let n = self.int(match op {
                        0x8c | b'C' => 1,
                        b'X' | b'B' => 4,
                        _ => 8,
                    })?;
                    let data = self.take(n)?;
                    if matches!(op, b'C' | b'B' | 0x8e) {
                        Item::Bytes(Cow::Borrowed(data))
                    } else {
                        Item::Text(str::from_utf8(data).map_err(|_| BAD)?)
                    }
                }
                b']' | b'}' | b')' => Item::Sequence(op, Vec::new()),
                b't' | 0x85..=0x87 => {
                    let at = if op == b't' {
                        marks.pop().ok_or(BAD)?
                    } else {
                        stack
                            .len()
                            .checked_sub((op - 0x84) as usize)
                            .filter(|v| *v >= base)
                            .ok_or(BAD)?
                    };
                    Item::Sequence(b')', stack.split_off(at))
                }
                b'a' | b'e' | b's' | b'u' => {
                    let dict = matches!(op, b's' | b'u');
                    let at = if matches!(op, b'e' | b'u') {
                        marks.pop().ok_or(BAD)?
                    } else {
                        stack
                            .len()
                            .checked_sub(if dict { 2 } else { 1 })
                            .ok_or(BAD)?
                    };
                    if at <= marks.last().copied().unwrap_or(0)
                        || dict && (stack.len() - at) % 2 != 0
                    {
                        return Err(BAD);
                    }
                    let Item::Sequence(kind, items) = &mut self.items[stack[at - 1]] else {
                        return Err(BAD);
                    };
                    if *kind != if dict { b'}' } else { b']' } {
                        return Err(BAD);
                    }
                    items.extend(stack.drain(at..));
                    continue;
                }
                _ => return Err(TYPE),
            };
            let id = self.items.len();
            self.items.push(item);
            stack.push(id);
            self.remember(id)?;
        }
    }

    // Charge every visit, including references to an earlier container.
    // This bounds both cycles and expansion of shared subtrees.
    fn render(&self, id: usize, text: &mut String, depth: usize, room: &mut usize) -> Answer<()> {
        if depth > 32 {
            return Err(TYPE);
        }
        let item = &self.items[id];
        let size = match item {
            Item::Text(s) => s.len().saturating_mul(if depth == 0 { 1 } else { 10 }),
            Item::Bytes(b) => b.len().saturating_mul(2),
            Item::Scalar(s) => s.len(),
            _ => 0,
        };
        *room = room.checked_sub(size.saturating_add(8)).ok_or(LARGE)?;
        match item {
            Item::Null => text.push_str("null"),
            Item::Scalar(s) => text.push_str(s),
            Item::Text(s) if depth == 0 => {
                text.push('\0');
                text.push_str(s);
            }
            Item::Text(s) => write!(text, "{s:?}").unwrap(),
            Item::Bytes(bytes) => {
                if depth == 0 {
                    text.push('\x01');
                }
                text.push_str("0x");
                for b in bytes.iter() {
                    write!(text, "{b:02x}").unwrap();
                }
            }
            Item::Sequence(kind, items) => {
                if depth == 0 {
                    text.push('\x01');
                }
                text.push(match kind {
                    b']' => '[',
                    b'}' => '{',
                    _ => '(',
                });
                for (i, &child) in items.iter().enumerate() {
                    if i > 0 {
                        text.push_str(if *kind == b'}' && i % 2 == 1 {
                            ": "
                        } else {
                            ", "
                        });
                    }
                    self.render(child, text, depth + 1, room)?;
                }
                if *kind == b')' && items.len() == 1 {
                    text.push(',');
                }
                text.push(*kind as char);
            }
        }
        Ok(())
    }
}

pub(super) fn read(
    out: &mut Contents,
    name: &str,
    shape: Vec<u64>,
    first: bool,
    raw: &[u8],
) -> Answer<()> {
    let mut reader = Reader {
        rest: raw,
        frame: None,
        memo: Vec::new(),
        items: Vec::new(),
        left: out.room,
    };
    reader.envelope(&shape, first)?;
    let root = reader.values(raw[1] == 2)?;
    let Item::Sequence(b']', values) = &reader.items[root] else {
        return Err(TYPE);
    };
    if shape.iter().try_fold(1u64, |n, d| n.checked_mul(*d)) != Some(values.len() as u64) {
        return Err(SIZE);
    }
    let mut room = out.room - out.bytes.len();
    let mut strings = Vec::new();
    for &id in values {
        if matches!(reader.items[id], Item::Null) {
            strings.push(None);
        } else {
            let mut text = String::new();
            reader.render(id, &mut text, 0, &mut room)?;
            strings.push(Some(text));
        }
    }
    // NumPy's object list always follows C order, even for Fortran arrays.
    out.strings(
        if name.is_empty() {
            "value".into()
        } else {
            name.into()
        },
        shape,
        strings,
    )?;
    out.parts.last_mut().unwrap().grid.kind = Type::Object;
    Ok(())
}
