use super::{DEPTH, FOOTER, MAGIC, PATHS};
use crate::{Result, bad, rows::Text};
use std::ops::Range;

/// The kinds of values in the compact protocol that are read here.
pub(super) const LIST: u8 = 9;
pub(in crate::table) const STRUCT: u8 = 12;
pub(super) const BINARY: u8 = 8;

#[cfg(test)]
pub(super) const I32: u8 = 5;

/// The bytes of a footer. Every method gives None if the footer is damaged.
pub(in crate::table) struct Fields<'a> {
    pub bytes: &'a [u8],
    pub at: usize,
}

/// Something that is being skipped.
#[derive(Clone, Copy)]
enum Open {
    Struct,
    /// So many values are left. They alternate between two kinds, as in a map, and the
    /// last one is of the first kind.
    Items(u64, [u8; 2]),
}

impl<'a> Fields<'a> {
    pub fn take(&mut self, n: u64) -> Option<&'a [u8]> {
        let end = self.at.checked_add(usize::try_from(n).ok()?)?;
        let bytes = self.bytes.get(self.at..end)?;
        self.at = end;
        Some(bytes)
    }
    fn byte(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    pub(super) fn left(&self) -> u64 {
        (self.bytes.len() - self.at) as u64
    }
    pub fn number(&mut self) -> Option<u64> {
        let mut n = 0;
        for shift in (0..64).step_by(7) {
            let b = self.byte()?;
            if shift == 63 && b > 1 {
                return None;
            }
            n |= u64::from(b & 127) << shift;
            if b < 128 {
                return Some(n);
            }
        }
        None
    }
    fn signed(&mut self) -> Option<i64> {
        let n = self.number()?;
        Some((n >> 1) as i64 ^ -((n & 1) as i64))
    }
    /// Number and kind of the next field, or an inner None at the end of the structure.
    /// Writers go through the fields in order, so a field that comes twice is an error.
    pub fn field(&mut self, last: &mut i64) -> Option<Option<(i64, u8)>> {
        let b = self.byte()?;
        if b == 0 {
            return Some(None);
        }
        let id = match b >> 4 {
            0 => self.signed()?,
            step => last.checked_add(i64::from(step))?,
        };
        if id <= *last {
            return None;
        }
        *last = id;
        Some(Some((id, b & 15)))
    }
    pub fn int(&mut self, kind: u8) -> Option<i64> {
        if !(4..=6).contains(&kind) {
            return None;
        }
        self.signed()
    }
    /// A number that cannot be negative.
    fn size(&mut self, kind: u8) -> Option<u64> {
        self.int(kind)?.try_into().ok()
    }
    fn text(&mut self, kind: u8) -> Option<&'a [u8]> {
        if kind != BINARY {
            return None;
        }
        let n = self.number()?;
        self.take(n)
    }
    /// Length of a list and the kind of its values. A value takes at least a byte, so no
    /// list is longer than the rest of the footer.
    fn items(&mut self) -> Option<(u64, u8)> {
        let b = self.byte()?;
        let n = match b >> 4 {
            15 => self.number()?,
            n => u64::from(n),
        };
        (n <= self.left()).then_some((n, b & 15))
    }
    /// Length of a list of the expected kind. Some writers give no kind to an empty one.
    fn list(&mut self, kind: u8, of: u8) -> Option<u64> {
        if kind != LIST {
            return None;
        }
        let (n, found) = self.items()?;
        (n == 0 || found == of).then_some(n)
    }
    /// Pass over a value, whatever is in it. The bytes it takes are returned.
    pub fn skip(&mut self, kind: u8) -> Option<&'a [u8]> {
        let from = self.at;
        // In a structure, a truth value is told by its kind alone.
        if matches!(kind, 1 | 2) {
            return Some(&[]);
        }
        let mut open = [Open::Struct; DEPTH];
        let mut depth = 0;
        let mut kind = kind;
        loop {
            let inner = match kind {
                1..=3 => self.take(1).map(|_| None)?,
                4..=6 => self.number().map(|_| None)?,
                7 => self.take(8).map(|_| None)?,
                BINARY => self.text(kind).map(|_| None)?,
                LIST | 10 => {
                    let (n, of) = self.items()?;
                    Some(Open::Items(n, [of; 2]))
                }
                11 => {
                    let n = self.number()?;
                    let kinds = if n == 0 { 0 } else { self.byte()? };
                    // A pair takes at least two bytes.
                    if n > self.left() / 2 {
                        return None;
                    }
                    Some(Open::Items(2 * n, [kinds & 15, kinds >> 4]))
                }
                STRUCT => Some(Open::Struct),
                13 => self.take(16).map(|_| None)?,
                _ => return None,
            };
            if let Some(inner) = inner {
                *open.get_mut(depth)? = inner;
                depth += 1;
            }
            kind = loop {
                if depth == 0 {
                    return Some(&self.bytes[from..self.at]);
                }
                match &mut open[depth - 1] {
                    Open::Items(0, _) => depth -= 1,
                    Open::Items(left, kinds) => {
                        *left -= 1;
                        break kinds[(*left % 2) as usize];
                    }
                    Open::Struct => match self.byte()? {
                        0 => depth -= 1,
                        b => {
                            if b >> 4 == 0 {
                                self.number()?;
                            }
                            if !matches!(b & 15, 1 | 2) {
                                break b & 15;
                            }
                        }
                    },
                }
            }
        }
    }
}

/// One step of the path to a column.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::table) struct Node<'a> {
    pub name: &'a [u8],
    /// Physical type, its length, repetition, converted type, scale and precision.
    pub says: [Option<i64>; 6],
    /// The logical type as it is stored.
    pub logical: &'a [u8],
}
pub(in crate::table) type Path<'a> = Vec<Node<'a>>;

/// The stored values of one column in one row group.
pub(in crate::table) struct Chunk {
    pub at: Range<u64>,
    pub codec: i64,
}
pub(in crate::table) struct Footer<'a> {
    pub rows: u64,
    /// Rows of each row group.
    pub groups: Vec<u64>,
    pub columns: Vec<Path<'a>>,
    /// Of the first row group, then of the next, each in the order of the columns.
    chunks: Vec<Chunk>,
}

impl<'a> Footer<'a> {
    /// Read a footer that starts at `end` in its file. None if it is damaged, encrypted or
    /// contradicts itself.
    pub fn read(bytes: &'a [u8], end: u64) -> Option<Self> {
        let r = &mut Fields { bytes, at: 0 };
        let (mut rows, mut columns, mut groups) = (None, None, None);
        let (mut chunks, mut writer) = (Vec::new(), &[][..]);
        let mut last = 0;
        while let Some((id, kind)) = r.field(&mut last)? {
            match id {
                2 => columns = Some(schema(r, kind)?),
                3 => rows = Some(r.size(kind)?),
                4 => {
                    let columns = columns.as_deref()?;
                    let mut counts = Vec::new();
                    for _ in 0..r.list(kind, STRUCT)? {
                        counts.push(row_group(r, columns, end, &mut chunks)?)
                    }
                    groups = Some(counts)
                }
                6 => writer = r.text(kind)?,
                // Encrypted, or signed as part of an encrypted file.
                8 | 9 => return None,
                _ => {
                    r.skip(kind)?;
                }
            }
        }
        let (rows, columns, groups) = (rows?, columns?, groups?);
        let sum = groups.iter().try_fold(0u64, |sum, &n| sum.checked_add(n))?;
        if r.left() != 0 || sum != rows || short(writer) || overlap(&chunks) {
            return None;
        }
        Some(Self {
            rows,
            groups,
            columns,
            chunks,
        })
    }
    pub fn chunk(&self, group: usize, column: usize) -> &Chunk {
        &self.chunks[group * self.columns.len() + column]
    }
}

/// Whether a writer stated the length of a column too low. Those were the versions of
/// parquet-mr before 1.2.9, and what they left out would not be compared.
fn short(writer: &[u8]) -> bool {
    matches!(
        writer.strip_prefix(b"parquet-mr version 1."),
        Some([b'0'..=b'2', b'.', ..])
    )
}
fn overlap(chunks: &[Chunk]) -> bool {
    let mut ranges: Vec<_> = chunks.iter().map(|c| (c.at.start, c.at.end)).collect();
    ranges.retain(|r| r.0 != r.1);
    ranges.sort_unstable();
    ranges.windows(2).any(|w| w[0].1 > w[1].0)
}

/// The paths of all columns. The schema is a tree, stored as a list in which a group is
/// followed by its members.
pub(super) fn schema<'a>(r: &mut Fields<'a>, kind: u8) -> Option<Vec<Path<'a>>> {
    let mut columns = Vec::new();
    let mut path = Path::new();
    // How many members are still to come, for the root and for each group in the path.
    let mut open: Vec<u64> = Vec::new();
    let mut total = 0;
    for n in 0..r.list(kind, STRUCT)? {
        let (node, members) = element(r)?;
        if n == 0 {
            open.push(members);
            continue;
        }
        while open.last() == Some(&0) {
            open.pop();
            path.pop();
        }
        *open.last_mut()? -= 1;
        path.push(node);
        if node.says[0].is_none() {
            if path.len() == DEPTH {
                return None;
            }
            open.push(members);
            continue;
        }
        if members != 0 {
            return None;
        }
        total += path.iter().map(|n| n.name.len()).sum::<usize>() + size_of_val(&path[..]);
        if total > PATHS {
            return None;
        }
        columns.push(path.clone());
        path.pop();
    }
    (!open.is_empty() && open.iter().all(|&n| n == 0)).then_some(columns)
}

/// One entry of the schema, and how many members it has.
fn element<'a>(r: &mut Fields<'a>) -> Option<(Node<'a>, u64)> {
    let (mut name, mut members) = (None, 0);
    let mut says = [None; 6];
    let mut logical = &[][..];
    let mut last = 0;
    while let Some((id, kind)) = r.field(&mut last)? {
        match id {
            1..=3 => says[id as usize - 1] = Some(r.int(kind)?),
            4 => name = Some(r.text(kind)?),
            5 => members = r.size(kind)?,
            6..=8 => says[id as usize - 3] = Some(r.int(kind)?),
            10 => logical = r.skip(kind)?,
            _ => {
                r.skip(kind)?;
            }
        }
    }
    let name = name?;
    Some((
        Node {
            name,
            says,
            logical,
        },
        members,
    ))
}

/// Read a row group, which holds one chunk for each column, in their order. Returns its
/// number of rows.
fn row_group(
    r: &mut Fields<'_>,
    columns: &[Path<'_>],
    end: u64,
    chunks: &mut Vec<Chunk>,
) -> Option<u64> {
    let (mut rows, mut found) = (None, None);
    let mut last = 0;
    while let Some((id, kind)) = r.field(&mut last)? {
        match id {
            1 => {
                let n = r.list(kind, STRUCT)?;
                if n != columns.len() as u64 {
                    return None;
                }
                for column in columns {
                    chunks.push(chunk(r, column, end)?)
                }
                found = Some(())
            }
            3 => rows = Some(r.size(kind)?),
            _ => {
                r.skip(kind)?;
            }
        }
    }
    found?;
    rows
}
pub(super) fn chunk(r: &mut Fields<'_>, column: &Path<'_>, end: u64) -> Option<Chunk> {
    let mut chunk = None;
    let mut last = 0;
    while let Some((id, kind)) = r.field(&mut last)? {
        match id {
            3 if kind == STRUCT => chunk = Some(values(r, column, end)?),
            // The values are in another file, or they are encrypted.
            1 | 3 | 8 | 9 => return None,
            _ => {
                r.skip(kind)?;
            }
        }
    }
    chunk
}

/// Where the values of a column are and how they are stored.
pub(super) fn values(r: &mut Fields<'_>, column: &Path<'_>, end: u64) -> Option<Chunk> {
    let (mut kind_of, mut named, mut codec) = (None, None, None);
    let (mut len, mut data, mut dictionary) = (None, None, None);
    let mut last = 0;
    while let Some((id, kind)) = r.field(&mut last)? {
        match id {
            1 => kind_of = Some(r.int(kind)?),
            3 => {
                if r.list(kind, BINARY)? != column.len() as u64 {
                    return None;
                }
                for node in column {
                    if r.text(BINARY)? != node.name {
                        return None;
                    }
                }
                named = Some(())
            }
            4 => codec = Some(r.int(kind)?),
            7 => len = Some(r.size(kind)?),
            9 => data = Some(r.size(kind)?),
            11 => dictionary = Some(r.size(kind)?),
            _ => {
                r.skip(kind)?;
            }
        }
    }
    named?;
    if kind_of? != column.last()?.says[0]? {
        return None;
    }
    let (len, data) = (len?, data?);
    // Some writers state a dictionary at 0 where there is none, and so for the values.
    let start = match (dictionary.unwrap_or(0), data) {
        (at, 0) | (0, at) => at,
        (at, data) => data.min(at),
    };
    let at = match len {
        0 => 0..0,
        _ => start..start.checked_add(len)?,
    };
    if len != 0 && (at.start < MAGIC.len() as u64 || at.end > end) {
        return None;
    }
    Some(Chunk { at, codec: codec? })
}
pub(in crate::table) fn read<T: Text>(text: &mut T, range: Range<u64>) -> Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity((range.end - range.start) as usize);
    let mut at = range.start;
    while at < range.end {
        let part = text.after(at, range.end)?;
        if part.is_empty() {
            return Err(bad("a file ends before its length"));
        }
        bytes.extend_from_slice(part);
        at += part.len() as u64;
    }
    Ok(bytes)
}

/// The footer of a Parquet file and where it starts, or None if this is no such file.
pub(in crate::table) fn load<T: Text>(size: u64, text: &mut T) -> Result<Option<(Vec<u8>, u64)>> {
    if size < 12 || read(text, 0..4)? != MAGIC {
        return Ok(None);
    }
    let tail = read(text, size - 8..size)?;
    let (len, magic) = tail.split_at(4);
    let len = u64::from(u32::from_le_bytes([len[0], len[1], len[2], len[3]]));
    if magic != MAGIC || len > FOOTER.min(size - 12) {
        return Ok(None);
    }
    let start = size - 8 - len;
    Ok(Some((read(text, start..size - 8)?, start)))
}
