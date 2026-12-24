//! What changed between two versions of a Parquet file: rows, and columns by name.
//!
//! A Parquet file ends with a footer that says where the values of each column are. This
//! module reads the two footers and compares the stored bytes of each column. Where they
//! differ, `parquet_rows` decodes the values and tells in which rows they do, and
//! `parquet_table` shows those. If values cannot be read, the columns are listed that
//! differ in their bytes, and why no more is known.
//!
//! The footer is a structure of numbered fields in the compact protocol of Apache Thrift.
//! Only the fields needed here are read. A footer can come from anywhere, so its reader
//! uses no recursion, checks every length, and gives up on anything it does not expect.
use super::{
    diff::Answer,
    parquet_rows::{self, Cells, LARGE, LIMIT, NESTED, READER, SMALL, Stretches, WINDOW},
    parquet_table::{self, Opens},
    show,
};
use crate::{
    Result, bad,
    diff::Span,
    report::{About, Report, Summary},
    rows::show as shown,
    rows::{Text, group, lead},
};
use std::{cmp::Ordering, ops::Range};

const MAGIC: &[u8] = b"PAR1";
/// Largest footer that is read.
const FOOTER: u64 = 16 << 20;
/// Most that the paths of all columns may take. A nested schema can spell far longer paths
/// than its own length.
const PATHS: usize = 64 << 20;
/// Deepest nesting of columns, and of fields that are skipped.
const DEPTH: usize = 64;
/// Most columns named on one line.
const NAMES: usize = 12;
/// Most characters of one name.
const NAME: usize = 80;
/// Stored bytes of a column that one worker decodes at a time, unless one row group has more.
const PART: u64 = 4 << 20;

/// The kinds of values in the compact protocol that are read here.
const LIST: u8 = 9;
pub(super) const STRUCT: u8 = 12;
const BINARY: u8 = 8;
#[cfg(test)]
const I32: u8 = 5;

/// The bytes of a footer. Every method gives None if the footer is damaged.
pub(super) struct Fields<'a> {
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
    fn left(&self) -> u64 {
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
pub(super) struct Node<'a> {
    pub name: &'a [u8],
    /// Physical type, its length, repetition, converted type, scale and precision.
    pub says: [Option<i64>; 6],
    /// The logical type as it is stored.
    pub logical: &'a [u8],
}
pub(super) type Path<'a> = Vec<Node<'a>>;

/// The stored values of one column in one row group.
pub(super) struct Chunk {
    pub at: Range<u64>,
    pub codec: i64,
}
pub(super) struct Footer<'a> {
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
fn schema<'a>(r: &mut Fields<'a>, kind: u8) -> Option<Vec<Path<'a>>> {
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
fn chunk(r: &mut Fields<'_>, column: &Path<'_>, end: u64) -> Option<Chunk> {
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
fn values(r: &mut Fields<'_>, column: &Path<'_>, end: u64) -> Option<Chunk> {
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

pub(super) fn read<T: Text>(text: &mut T, range: Range<u64>) -> Result<Vec<u8>> {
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
pub(super) fn load<T: Text>(size: u64, text: &mut T) -> Result<Option<(Vec<u8>, u64)>> {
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

/// A column of both versions.
struct Pair {
    old: usize,
    new: usize,
    /// In how many row groups its stored bytes differ. That does not prove another value:
    /// other pages, levels of compression or statistics give other bytes as well.
    differs: usize,
    /// In how many rows its value differs, or why that cannot be told. None if its bytes and
    /// its type are the same, or if it is not known which rows belong together.
    values: Option<Answer<u64>>,
}
struct Match {
    /// In the order of the new version.
    pairs: Vec<Pair>,
    added: Vec<usize>,
    removed: Vec<usize>,
}
/// Match columns by path, besides those that are `renamed`. If several have the same one,
/// they are taken in their order.
fn pair(old: &[Path<'_>], new: &[Path<'_>], renamed: &[(usize, usize)]) -> Match {
    let names = |a: &Path<'_>, b: &Path<'_>| -> Ordering {
        a.iter().map(|n| n.name).cmp(b.iter().map(|n| n.name))
    };
    let sorted = |all: &[Path<'_>], new: bool| {
        let taken = |n: &usize| renamed.iter().any(|p| *n == if new { p.1 } else { p.0 });
        let mut order: Vec<usize> = (0..all.len()).filter(|n| !taken(n)).collect();
        order.sort_by(|&i, &j| names(&all[i], &all[j]));
        order
    };
    let (x, y) = (sorted(old, false), sorted(new, true));
    let (mut i, mut j) = (0, 0);
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    let both = |&(old, new): &(usize, usize)| Pair {
        old,
        new,
        differs: 0,
        values: None,
    };
    let mut pairs: Vec<Pair> = renamed.iter().map(both).collect();
    while i < x.len() || j < y.len() {
        let order = match (x.get(i), y.get(j)) {
            (Some(&a), Some(&b)) => names(&old[a], &new[b]),
            (Some(_), None) => Ordering::Less,
            _ => Ordering::Greater,
        };
        match order {
            Ordering::Less => removed.push(x[i]),
            Ordering::Greater => added.push(y[j]),
            Ordering::Equal => pairs.push(both(&(x[i], y[j]))),
        }
        i += usize::from(order.is_le());
        j += usize::from(order.is_ge());
    }
    pairs.sort_unstable_by_key(|p| p.new);
    added.sort_unstable();
    removed.sort_unstable();
    Match {
        pairs,
        added,
        removed,
    }
}

/// How far the contents of two versions were compared.
struct Compared {
    /// Row groups at the start of both versions that were compared.
    groups: usize,
    /// How many of them come before the first one that differs.
    same: usize,
    /// Whether the row groups are too different to compare their columns.
    moved: bool,
    /// The rows in which a value differs.
    rows: Stretches,
}
/// Whether two chunks hold the same bytes, stored in the same way.
fn equal<T: Text>(old: &mut T, new: &mut T, x: &Chunk, y: &Chunk) -> Result<bool> {
    let len = x.at.end - x.at.start;
    Ok(x.codec == y.codec
        && len == y.at.end - y.at.start
        && lead(old, new, x.at.clone(), y.at.clone())? == len)
}
/// Compare the columns in the row groups that have the same place and number of rows.
fn compare<T: Text + Send>(
    (a, b): (&Footer<'_>, &Footer<'_>),
    open: &Opens<'_, T>,
    pairs: &mut [Pair],
    limits: (usize, usize),
) -> Result<Compared> {
    let (mut old, mut new) = (open(false)?, open(true)?);
    let aligned = a.groups == b.groups;
    let groups = a.groups.iter().zip(&b.groups);
    let groups = groups.take_while(|(x, y)| x == y).count();
    let mut found = Compared {
        groups,
        same: groups,
        moved: !aligned && groups == 0,
        rows: Stretches::with(WINDOW),
    };
    // The row groups in which the bytes of each column differ.
    let mut which = vec![Vec::new(); pairs.len()];
    for n in 0..groups {
        let mut changed = 0;
        for (pair, which) in pairs.iter_mut().zip(&mut which) {
            let (x, y) = (a.chunk(n, pair.old), b.chunk(n, pair.new));
            if equal(&mut old, &mut new, x, y)? {
                continue;
            }
            found.same = found.same.min(n);
            pair.differs += 1;
            which.push(n);
            changed += 1
        }
        // Where most columns differ, rows may have come in, which shifts all that follow.
        // That says nothing about any one of them.
        if !aligned && 2 * changed > pairs.len() {
            found.moved = true;
            return Ok(found);
        }
    }
    let mut jobs = Vec::new();
    for (k, (pair, which)) in pairs.iter().zip(which).enumerate() {
        // Under another type, equal bytes are other values.
        let all = a.columns[pair.old] != b.columns[pair.new];
        let which = if all { (0..groups).collect() } else { which };
        let place = (k, pair.old, pair.new);
        let (mut some, mut size) = (Vec::new(), 0);
        for n in which {
            let at = &a.chunk(n, pair.old).at;
            size += at.end - at.start;
            some.push(n);
            if size >= PART {
                jobs.push((place, std::mem::take(&mut some)));
                size = 0
            }
        }
        if !some.is_empty() {
            jobs.push((place, some))
        }
    }
    let run = |((_, i, j), groups): &((usize, usize, usize), Vec<usize>), limit| {
        let (old, new) = ((a, open(false)?, *i), (b, open(true)?, *j));
        parquet_rows::compare(old, new, groups.iter().copied(), limit)
    };
    crate::parallel::ordered(
        limits,
        |_| 2 * READER,
        |job| Ok((run(&job, SMALL)?, job)),
        |(mut values, job)| {
            let pair = &mut pairs[job.0.0];
            // The first reason counts, whichever worker was faster.
            if let Some(Err(_)) = pair.values {
                return Ok(());
            }
            if values.as_ref().err() == Some(&LARGE) {
                values = run(&job, LIMIT)?
            }
            pair.values = Some(values.map(|values| {
                let rows = std::mem::take(&mut found.rows);
                found.rows = rows.join(values.rows);
                values.changed + pair.values.and_then(Answer::ok).unwrap_or(0)
            }));
            Ok(())
        },
        |push| jobs.into_iter().try_for_each(push),
    )?;
    Ok(found)
}
/// All rows but those in equal row groups at the start and at the end of both versions.
/// `flat` are the columns that are compared.
fn suspects<T: Text>(
    (a, old): (&Footer<'_>, &mut T),
    (b, new): (&Footer<'_>, &mut T),
    flat: &[(usize, usize)],
) -> Result<Span> {
    let mut rows = (0..a.rows, 0..b.rows);
    if flat.iter().any(|&(i, j)| a.columns[i] != b.columns[j]) {
        return Ok(rows);
    }
    let mut equal = |n: usize, m: usize| -> Result<bool> {
        if a.groups[n] != b.groups[m] {
            return Ok(false);
        }
        for &(i, j) in flat {
            if !self::equal(old, new, a.chunk(n, i), b.chunk(m, j))? {
                return Ok(false);
            }
        }
        Ok(true)
    };
    let least = a.groups.len().min(b.groups.len());
    let mut first = 0;
    while first < least && equal(first, first)? {
        rows.0.start += a.groups[first];
        rows.1.start += b.groups[first];
        first += 1
    }
    let mut last = 0;
    while last < least - first {
        let (n, m) = (a.groups.len() - 1 - last, b.groups.len() - 1 - last);
        if !equal(n, m)? {
            break;
        }
        rows.0.end -= a.groups[n];
        rows.1.end -= b.groups[m];
        last += 1
    }
    Ok(rows)
}

fn count(n: usize, what: &str) -> String {
    let s = if n == 1 { "" } else { "s" };
    format!("{} {what}{s}", group(n as u64))
}
fn name(path: &Path<'_>) -> String {
    let names: Vec<&[u8]> = path.iter().map(|n| n.name).collect();
    shown(&names.join(&b'.'), NAME)
}
/// The first of some names, and how many there are besides.
fn list(all: impl ExactSizeIterator<Item = String>) -> String {
    let more = all.len().saturating_sub(NAMES);
    let mut out = all.take(NAMES).collect::<Vec<_>>().join(", ");
    if more != 0 {
        out.push_str(&format!(" and {} more", group(more as u64)))
    }
    out
}

/// Describe two Parquet files of these sizes, the old and the new one, as
/// `super::diff::describe` does. `memory` is for windows of rows, and `limits` are the
/// threads and the memory for all else. False if either is no Parquet file or cannot be read
/// as one.
pub(crate) fn describe<T: Text + Send>(
    sizes: (u64, u64),
    open: &Opens<'_, T>,
    (limits, memory): ((usize, usize), usize),
    report: &mut Report<'_>,
) -> Result<bool> {
    let (mut old, mut new) = (open(false)?, open(true)?);
    let (Some(x), Some(y)) = (load(sizes.0, &mut old)?, load(sizes.1, &mut new)?) else {
        return Ok(false);
    };
    let (Some(a), Some(b)) = (Footer::read(&x.0, x.1), Footer::read(&y.0, y.1)) else {
        return Ok(false);
    };
    let names = |footer: &Footer<'_>| -> Vec<String> {
        let names = footer.columns.iter().map(parquet_table::named);
        names.map(|name| crate::visible(&name)).collect()
    };
    let renamed = match crate::report::renames(report.opts, &names(&a), &names(&b)) {
        Ok(renamed) => renamed,
        Err(why) => {
            report.refused = Some(why);
            return Ok(false);
        }
    };
    let keyed = !report.opts.key.is_empty();
    let mut found = pair(&a.columns, &b.columns, &renamed);
    let nested = |p: &Pair| Cells::both((&a, p.old), (&b, p.new)).err() == Some(NESTED);
    let (deep, flat): (Vec<usize>, Vec<usize>) =
        (0..found.pairs.len()).partition(|&n| nested(&found.pairs[n]));
    let places = |which: &[usize]| -> Vec<(usize, usize)> {
        let pairs = which.iter().map(|&n| &found.pairs[n]);
        pairs.map(|p| (p.old, p.new)).collect()
    };
    let (all, flat) = (
        places(&(0..found.pairs.len()).collect::<Vec<_>>()),
        places(&flat),
    );
    let mut compared = None;
    let mut why = None;
    // Nested columns whose stored bytes differ.
    let mut differ = Vec::new();
    let parts = if a.groups == b.groups && !keyed {
        let result = compared.insert(compare((&a, &b), open, &mut found.pairs, limits)?);
        differ.extend(deep.iter().filter(|&&n| found.pairs[n].differs != 0));
        let rows = std::mem::take(&mut result.rows).rows;
        let flat = |p: &Pair| matches!(p.values, Some(Err(why)) if why != NESTED);
        // The list of columns says what is wrong with them.
        let known = !found.pairs.iter().any(flat);
        known.then(|| rows.into_iter().map(|rows| (rows.clone(), rows)).collect())
    } else {
        for &n in &deep {
            let (i, j) = all[n];
            let mut same = a.groups.len() == b.groups.len();
            for g in 0..a.groups.len() {
                same = same && equal(&mut old, &mut new, a.chunk(g, i), b.chunk(g, j))?
            }
            if !same {
                differ.push(n)
            }
        }
        Some(vec![match keyed {
            true => (0..a.rows, 0..b.rows),
            false => suspects((&a, &mut old), (&b, &mut new), &flat)?,
        }])
    };
    drop((old, new));
    if let Some(parts) = parts {
        let notes = |rows| notes((&a, &b), &found, (&deep, &differ), rows);
        let room = (limits, memory);
        match parquet_table::describe((&a, &b), open, (&all, parts), &notes, room, report)? {
            Ok(()) => return Ok(true),
            Err(reason) => why = Some(reason),
        }
    }
    let compared = match compared {
        Some(compared) => compared,
        None => compare((&a, &b), open, &mut found.pairs, limits)?,
    };
    let mut lines = lines(&a, &b, &found, &compared);
    if let Some(why) = why
        && (a.rows, b.rows) != (0, 0)
    {
        let why = report.refused.take().unwrap_or(why.into());
        lines.push(format!("changed rows are not listed: {why}"))
    }
    let rows = match a.rows == b.rows {
        true => format!("{} (same)", group(a.rows)),
        false => format!("{} -> {}", group(a.rows), group(b.rows)),
    };
    let columns = count(b.columns.len(), "column");
    let told = match a.columns.len() == b.columns.len() {
        true => format!("rows: {rows}; {columns}"),
        false => format!(
            "rows: {rows}; {} -> {columns}",
            group(a.columns.len() as u64)
        ),
    };
    let shared: Vec<_> = {
        let mut places: Vec<_> = found.pairs.iter().map(|p| (p.old, p.new)).collect();
        places.sort_unstable();
        places
    };
    let columns = show::columns((a.columns.len(), b.columns.len()), &shared);
    let about = |c: show::Column| {
        let path = match c.new {
            Some(n) => &b.columns[n],
            None => &a.columns[c.old.unwrap_or(0)],
        };
        let holds = |footer, n: Option<usize>| {
            n.map(|n| Cells::shown(footer, n).map_or("nested", |cells| cells.holds()))
        };
        let pair = found.pairs.iter().find(|p| Some(p.new) == c.new);
        let about = About {
            name: Some(name(path)),
            types: (holds(&a, c.old), holds(&b, c.new)),
            changed: pair.and_then(|p| p.values?.ok()),
            old_name: pair
                .filter(|p| renamed.contains(&(p.old, p.new)))
                .map(|p| name(&a.columns[p.old])),
            ..About::default()
        };
        (c, about)
    };
    let columns: Vec<_> = columns.into_iter().map(about).collect();
    let chosen = report.choose(&columns);
    let summary = Summary {
        format: "parquet",
        compared: "columns",
        told,
        rows: Some((a.rows, b.rows)),
        columns,
        notes: lines,
        ..Summary::default()
    };
    report.begin(&summary, &chosen, (0, 0))?;
    Ok(true)
}
/// Do a job with the rows of one Parquet file of this size.
pub(crate) fn single<T: Text + Send>(
    size: u64,
    open: &Opens<'_, T>,
    limits: (usize, usize),
    job: &mut dyn FnMut(&mut dyn super::diff::Rows) -> Result<()>,
) -> Result<Answer<()>> {
    let mut text = open(true)?;
    let Some(bytes) = load(size, &mut text)? else {
        return Ok(Err(FOOTLESS));
    };
    drop(text);
    match Footer::read(&bytes.0, bytes.1) {
        Some(footer) => parquet_table::single(&footer, open, limits, job).map(Ok),
        None => Ok(Err(FOOTLESS)),
    }
}
const FOOTLESS: &str = "its footer cannot be read";
/// Columns with the number of row groups in which their stored bytes differ.
fn stored(b: &Footer<'_>, which: &[&Pair], groups: usize, what: &str) -> String {
    let names = which.iter().enumerate().map(|(n, p)| {
        let of = match n {
            0 => count(groups, what),
            _ => group(groups as u64),
        };
        let differs = group(p.differs as u64);
        format!("{} ({differs} of {of})", name(&b.columns[p.new]))
    });
    list(names)
}
/// What is said below a table in which `rows` rows differ. `deep` are the nested columns,
/// and `differ` those of them whose stored bytes do.
fn notes(
    (a, b): (&Footer<'_>, &Footer<'_>),
    found: &Match,
    (deep, differ): (&[usize], &[usize]),
    rows: u64,
) -> Vec<String> {
    let mut notes = Vec::new();
    let aligned = a.groups == b.groups;
    let names = |which: &[&Pair]| list(which.iter().map(|p| name(&b.columns[p.new])));
    let some =
        |f: &dyn Fn(&Pair) -> bool| -> Vec<&Pair> { found.pairs.iter().filter(|p| f(p)).collect() };
    let types = some(&|p| a.columns[p.old] != b.columns[p.new]);
    if !types.is_empty() {
        notes.push(format!("columns of another type: {}", names(&types)))
    }
    for (differs, what) in [
        (true, "and their stored bytes differ"),
        (false, "but their stored bytes are the same"),
    ] {
        let which = deep.iter().filter(|n| differ.contains(n) == differs);
        let which: Vec<&Pair> = which.map(|&n| &found.pairs[n]).collect();
        if !which.is_empty() {
            let names = names(&which);
            notes.push(format!("nested columns are not compared, {what}: {names}"))
        }
    }
    let same = some(&|p| p.differs != 0 && p.values == Some(Ok(0)));
    if !same.is_empty() {
        let names = stored(b, &same, b.groups.len(), "row group");
        notes.push(format!(
            "stored in another way, with the same values: {names}"
        ))
    }
    if rows == 0 {
        let others = !found.added.is_empty()
            || !found.removed.is_empty()
            || !found.pairs.is_sorted_by_key(|p| p.old)
            || !types.is_empty()
            || !differ.is_empty();
        let text = match others {
            true => "all other values in the rows are unchanged",
            false if !aligned => "no row differs, but they are in other row groups than before",
            false if same.is_empty() => "only metadata differs, no column changed",
            false => return notes,
        };
        notes.push(text.into())
    }
    notes
}
fn lines(a: &Footer<'_>, b: &Footer<'_>, found: &Match, compared: &Compared) -> Vec<String> {
    let mut lines = Vec::new();
    let aligned = a.groups == b.groups;
    let all = |of: &[Path<'_>], which: &[usize]| list(which.iter().map(|&n| name(&of[n])));
    if !found.added.is_empty() {
        lines.push(format!("columns added: {}", all(&b.columns, &found.added)))
    }
    if !found.removed.is_empty() {
        let names = all(&a.columns, &found.removed);
        lines.push(format!("columns removed: {names}"))
    }
    if !found.pairs.is_sorted_by_key(|p| p.old) {
        lines.push("columns are in another order".into())
    }
    let differ = |p: &&Pair| a.columns[p.old] != b.columns[p.new];
    let types: Vec<usize> = found.pairs.iter().filter(differ).map(|p| p.new).collect();
    if !types.is_empty() {
        lines.push(format!(
            "columns of another type: {}",
            all(&b.columns, &types)
        ))
    }
    if !compared.moved {
        // Where only the first row groups could be compared, the numbers are about those.
        let what = if aligned {
            "row group"
        } else {
            "compared row group"
        };
        let stored = |which: &[&Pair]| stored(b, which, compared.groups, what);
        let some = |f: &dyn Fn(&Pair) -> bool| -> Vec<&Pair> {
            found.pairs.iter().filter(|p| f(p)).collect()
        };
        let changed = some(&|p| matches!(p.values, Some(Ok(1..))));
        if !changed.is_empty() {
            let names = changed.iter().map(|p| {
                let rows = p.values.and_then(Answer::ok).unwrap_or(0);
                format!(
                    "{} ({})",
                    name(&b.columns[p.new]),
                    count(rows as usize, "row")
                )
            });
            lines.push(format!("values differ in: {}", list(names)))
        }
        let same = some(&|p| p.differs != 0 && p.values == Some(Ok(0)));
        if !same.is_empty() {
            let names = stored(&same);
            lines.push(format!(
                "stored in another way, with the same values: {names}"
            ))
        }
        let mut reasons: Vec<&str> = Vec::new();
        for pair in &found.pairs {
            if let Some(Err(why)) = pair.values
                && !reasons.contains(&why)
            {
                reasons.push(why)
            }
        }
        for why in reasons {
            let which = some(&|p| p.differs != 0 && p.values == Some(Err(why)));
            if !which.is_empty() {
                let names = stored(&which);
                lines.push(format!(
                    "stored bytes differ in: {names} (the values may be the same: {why})"
                ))
            }
            let which = some(&|p| p.differs == 0 && p.values == Some(Err(why)));
            if !which.is_empty() {
                let names = list(which.iter().map(|p| name(&b.columns[p.new])));
                lines.push(format!("values not compared in: {names} ({why})"))
            }
        }
    }
    if !aligned && !found.pairs.is_empty() {
        if compared.same != 0 {
            // A row group with a column more or less is not the same as before.
            let others = match found.added.is_empty() && found.removed.is_empty() {
                true => "",
                false => "in the other columns, ",
            };
            lines.push(match compared.same {
                1 => format!("{others}the first row group is unchanged"),
                n => format!(
                    "{others}the first {} row groups are unchanged",
                    group(n as u64)
                ),
            })
        }
        if !compared.moved {
            lines.push(match compared.groups {
                1 => "only the first row group was compared".into(),
                n => format!(
                    "only the first {} row groups were compared",
                    group(n as u64)
                ),
            })
        }
        if compared.moved && a.rows != 0 && b.rows != 0 {
            // A single row group that grew says nothing about where the new rows are.
            lines.push(match a.groups.len() == 1 && b.groups.len() == 1 {
                true => "the number of rows changed, so columns were not compared".into(),
                false => "the row groups differ, so columns were not compared".into(),
            })
        }
    }
    if lines.is_empty() && aligned {
        lines.push("only metadata differs, no column changed".into())
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::{Id, id};
    use std::sync::atomic::AtomicUsize;

    /// A version in memory, in pieces of a fixed length.
    struct Mem<'a> {
        bytes: &'a [u8],
        read: &'a AtomicUsize,
    }
    const PIECE: u64 = 16;
    impl Text for Mem<'_> {
        fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
            let stop = (at - at % PIECE + PIECE).min(end);
            let len = (stop - at) as usize;
            self.read
                .fetch_add(len, std::sync::atomic::Ordering::Relaxed);
            Ok(&self.bytes[at as usize..stop as usize])
        }
        fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
            unreachable!()
        }
        fn piece(&self, at: u64) -> (Id, u64, u64) {
            let from = at - at % PIECE;
            let stop = (from + PIECE).min(self.bytes.len() as u64);
            let name = id(b'B', &self.bytes[from as usize..stop as usize]);
            (name, at - from, stop - at)
        }
    }

    /// Writes the compact protocol.
    #[derive(Default)]
    struct Out(Vec<u8>, i64);
    impl Out {
        fn head(&mut self, id: i64, kind: u8) -> &mut Self {
            let step = id - std::mem::replace(&mut self.1, id);
            self.0.push((step as u8) << 4 | kind);
            self
        }
        fn number(&mut self, n: u64) -> &mut Self {
            super::super::varint(n, &mut self.0);
            self
        }
        fn int(&mut self, id: i64, n: i64) -> &mut Self {
            self.head(id, 6).number((n << 1 ^ n >> 63) as u64)
        }
        fn raw(&mut self, bytes: &[u8]) -> &mut Self {
            self.0.extend_from_slice(bytes);
            self
        }
        fn text(&mut self, id: i64, s: &[u8]) -> &mut Self {
            self.head(id, BINARY).number(s.len() as u64).raw(s)
        }
        fn list(&mut self, id: i64, of: u8, n: usize) -> &mut Self {
            self.head(id, LIST).raw(&[0xf0 | of]).number(n as u64)
        }
        fn end(&mut self) -> Vec<u8> {
            self.0.push(0);
            std::mem::take(&mut self.0)
        }
    }
    #[derive(Clone)]
    struct Column {
        name: String,
        kind: i64,
        /// The stored bytes in each row group.
        parts: Vec<Vec<u8>>,
    }
    #[derive(Clone)]
    struct File {
        columns: Vec<Column>,
        groups: Vec<u64>,
        codec: i64,
        encoding: u8,
        writer: String,
        /// Written as a field that no reader knows.
        note: Vec<u8>,
        /// Added to every place and length in the footer.
        shift: (i64, i64),
    }
    fn part(seed: usize, group: usize) -> Vec<u8> {
        (0..100)
            .map(|n| (n * 7 + seed * 31 + group * 3) as u8)
            .collect()
    }
    fn column(name: &str, groups: usize) -> Column {
        let seed = name.bytes().map(usize::from).sum();
        Column {
            name: name.into(),
            kind: 2,
            parts: (0..groups).map(|g| part(seed, g)).collect(),
        }
    }
    fn file(names: &[&str], groups: &[u64]) -> File {
        File {
            columns: names.iter().map(|n| column(n, groups.len())).collect(),
            groups: groups.to_vec(),
            codec: 1,
            encoding: 0,
            writer: "test".into(),
            note: Vec::new(),
            shift: (0, 0),
        }
    }
    impl File {
        fn bytes(&self) -> Vec<u8> {
            let mut file = MAGIC.to_vec();
            let mut foot = Out::default();
            foot.int(1, 2).list(2, STRUCT, self.columns.len() + 1);
            let root = Out::default()
                .text(4, b"schema")
                .int(5, self.columns.len() as i64)
                .end();
            foot.raw(&root);
            for c in &self.columns {
                let node = Out::default()
                    .int(1, c.kind)
                    .int(3, 1)
                    .text(4, c.name.as_bytes())
                    .end();
                foot.raw(&node);
            }
            foot.int(3, self.groups.iter().sum::<u64>() as i64);
            foot.list(4, STRUCT, self.groups.len());
            for (n, &rows) in self.groups.iter().enumerate() {
                let mut group = Out::default();
                group.list(1, STRUCT, self.columns.len());
                for c in &self.columns {
                    let mut meta = Out::default();
                    meta.int(1, c.kind)
                        .list(2, I32, 1)
                        .raw(&[self.encoding << 1]);
                    meta.list(3, BINARY, 1).number(c.name.len() as u64);
                    meta.raw(c.name.as_bytes()).int(4, self.codec);
                    meta.int(7, c.parts[n].len() as i64 + self.shift.1);
                    let meta = meta.int(9, file.len() as i64 + self.shift.0).end();
                    let chunk = Out::default().int(2, 0).head(3, STRUCT).raw(&meta).end();
                    group.raw(&chunk);
                    file.extend_from_slice(&c.parts[n]);
                }
                foot.raw(&group.int(2, 0).int(3, rows as i64).end());
            }
            foot.text(6, self.writer.as_bytes()).text(10, &self.note);
            close(file, &foot.end())
        }
    }
    fn close(mut file: Vec<u8>, foot: &[u8]) -> Vec<u8> {
        file.extend_from_slice(foot);
        file.extend_from_slice(&(foot.len() as u32).to_le_bytes());
        file.extend_from_slice(MAGIC);
        file
    }
    /// What is said about two files, and how many bytes were read for it.
    fn say(old: &[u8], new: &[u8]) -> (Option<String>, usize) {
        let read = AtomicUsize::new(0);
        let open = |which: bool| {
            let bytes = if which { new } else { old };
            Ok(Mem { bytes, read: &read })
        };
        let sizes = (old.len() as u64, new.len() as u64);
        let room = ((2, 1 << 28), 16 << 20);
        let (done, head, below) = crate::report::tests::told(10, 100, |report| {
            describe(sizes, &open, room, report).unwrap()
        });
        assert!(done || (head.is_empty() && below.is_empty()));
        let said = done.then(|| format!("{head}\n{below}"));
        (said, read.into_inner())
    }
    #[track_caller]
    /// The stored values of these files are no pages, so only their bytes are compared.
    fn check(old: &File, new: &File, expected: &str) {
        let said = say(&old.bytes(), &new.bytes()).0;
        let expected = expected.replace(
            "the same)",
            &format!("the same: {})", parquet_rows::DAMAGED),
        );
        assert_eq!(said, Some(expected))
    }

    #[test]
    fn columns_that_changed_are_named() {
        let old = file(&["id", "price", "volume"], &[1000, 500]);
        let mut new = old.clone();
        new.columns[1].parts[0][99] ^= 1;
        new.columns[1].parts[1].push(0);
        new.columns[2].parts[1][0] ^= 1;
        check(
            &old,
            &new,
            "rows: 1,500 (same); 3 columns\n  stored bytes differ in: price (2 of 2 row groups), volume (1 of 2) (the values may be the same)\n",
        );
        // The type counts even where the bytes are equal, and it is told apart from them.
        let mut new = old.clone();
        new.columns[0].kind = 5;
        check(
            &old,
            &new,
            &format!(
                "rows: 1,500 (same); 3 columns\n  columns of another type: id\n  values not compared in: id ({})\n",
                parquet_rows::DAMAGED
            ),
        );
        let names: Vec<String> = (0..15).map(|n| format!("c{n}")).collect();
        let names: Vec<&str> = names.iter().map(|n| &n[..]).collect();
        let old = file(&names, &[1]);
        let mut new = old.clone();
        new.columns.iter_mut().for_each(|c| c.parts[0][5] ^= 1);
        let said = say(&old.bytes(), &new.bytes()).0.unwrap();
        assert!(said.contains(": c0 (1 of 1 row group), c1 (1 of 1), "));
        assert!(said.contains(", c11 (1 of 1) and 3 more (the values may be the same: "));
    }
    #[test]
    fn columns_come_go_and_move() {
        let old = file(&["a", "b", "c"], &[10, 5]);
        check(
            &old,
            &file(&["a", "b", "c", "d"], &[10, 5]),
            "rows: 0 added, 0 removed, 0 changed; 15 rows, 4 columns; columns: d added\n       !             +++\n  row  @@   a  b  c  d\n  all other values in the rows are unchanged\n",
        );
        check(
            &old,
            &file(&["c", "\u{1b}[2J", "a"], &[10, 5]),
            "rows: 0 added, 0 removed, 0 changed; 15 rows, 3 columns; columns: \\u{1b}[2J added; b removed\n       !       +++        :  ---\n  row  @@   c  \\u{1b}[2J  a  b\n  all other values in the rows are unchanged\n  to compare them as one column: --rename b 2\n",
        );
        // Two columns of one name are told apart by their order.
        check(
            &file(&["a", "a"], &[1]),
            &file(&["a", "a", "a"], &[1]),
            "rows: 0 added, 0 removed, 0 changed; 1 rows, 3 columns; columns: a added\n       !          +++\n  row  @@   a  a  a\n  all other values in the rows are unchanged\n",
        );
    }
    #[test]
    fn rows_that_were_added() {
        let old = file(&["a", "b", "c"], &[1000, 1000, 500]);
        let mut new = file(&["a", "b", "c"], &[1000, 1000, 700]);
        let why = format!("  changed rows are not listed: {}\n", parquet_rows::DAMAGED);
        let head = "rows: 2,500 -> 2,700; 3 columns\n";
        check(
            &old,
            &new,
            &format!(
                "{head}  the first 2 row groups are unchanged\n  only the first 2 row groups were compared\n{why}"
            ),
        );
        // One column was computed anew as well.
        new.columns[1].parts[1][0] ^= 1;
        check(
            &old,
            &new,
            &format!(
                "{head}  stored bytes differ in: b (1 of 2 compared row groups) (the values may be the same)\n  the first row group is unchanged\n  only the first 2 row groups were compared\n{why}"
            ),
        );
        // Rows came in within the second row group, or within the first.
        let moved = "  the row groups differ, so columns were not compared\n";
        new.columns.iter_mut().for_each(|c| c.parts[1][0] ^= 2);
        check(
            &old,
            &new,
            &format!("{head}  the first row group is unchanged\n{moved}{why}"),
        );
        new.columns.iter_mut().for_each(|c| c.parts[0][0] ^= 2);
        check(&old, &new, &format!("{head}{moved}{why}"));
        new.groups = vec![900, 1100, 700];
        check(&old, &new, &format!("{head}{moved}{why}"));
        check(
            &old,
            &file(&["a", "b", "c", "d"], &[1000, 1000, 700]),
            &format!(
                "rows: 2,500 -> 2,700; 3 -> 4 columns\n  columns added: d\n  in the other columns, the first 2 row groups are unchanged\n  only the first 2 row groups were compared\n{why}"
            ),
        );
        check(
            &file(&["a"], &[5]),
            &file(&["a"], &[6]),
            &format!(
                "rows: 5 -> 6; 1 column\n  the number of rows changed, so columns were not compared\n{why}"
            ),
        );
        check(
            &file(&["a"], &[]),
            &file(&["a"], &[6]),
            "rows: 0 -> 6; 1 column\n  changed rows are not listed: the old version has no rows\n",
        );
    }
    #[test]
    fn other_bytes_are_not_called_other_values() {
        let old = file(&["a", "b"], &[10]);
        let mut new = old.clone();
        new.note = b"another note".to_vec();
        let same = "rows: 0 added, 0 removed, 0 changed; 10 rows, 2 columns\n  only metadata differs, no column changed\n";
        check(&old, &new, same);
        new.writer = "another writer".into();
        check(&old, &new, same);
        new.columns[1].parts[0][7] ^= 1;
        let stored = "rows: 10 (same); 2 columns\n  stored bytes differ in: b (1 of 1 row group) (the values may be the same)\n";
        check(&old, &new, stored);
        new.writer = old.writer.clone();
        new.encoding = 8;
        check(&old, &new, stored);
        new.encoding = 0;
        new.codec = 6;
        check(
            &old,
            &new,
            "rows: 10 (same); 2 columns\n  stored bytes differ in: a (1 of 1 row group), b (1 of 1) (the values may be the same)\n",
        );
    }
    #[test]
    fn stored_pieces_with_the_same_name_are_not_read() {
        let mut old = file(&["a", "b"], &[10]);
        old.columns[0].parts[0] = vec![1; 1 << 16];
        let mut new = old.clone();
        new.columns[1].parts[0][0] ^= 1;
        let (old, new) = (old.bytes(), new.bytes());
        let foot = |b: &[u8]| b.len() - (1 << 16) - 100;
        let (said, read) = say(&old, &new);
        assert!(said.unwrap().contains("stored bytes differ in: b"));
        assert!(read <= foot(&old) + foot(&new) + 1000);
    }
    #[test]
    fn nested_columns_have_paths() {
        // s: { x, y: { z } }, t
        let node = |name: &[u8], kind: Option<i64>, members: i64| {
            let mut out = Out::default();
            if let Some(kind) = kind {
                out.int(1, kind);
            }
            out.text(4, name).int(5, members).end()
        };
        let list = [
            node(b"root", None, 2),
            node(b"s", None, 2),
            node(b"x", Some(1), 0),
            node(b"y", None, 1),
            node(b"z", Some(1), 0),
            node(b"t", Some(1), 0),
        ];
        let read = |list: &[Vec<u8>]| {
            let mut bytes = vec![0xf0 | STRUCT, list.len() as u8];
            bytes.extend(list.concat());
            let columns = schema(
                &mut Fields {
                    bytes: &bytes,
                    at: 0,
                },
                LIST,
            )?;
            Some(columns.iter().map(name).collect::<Vec<_>>())
        };
        assert_eq!(read(&list).unwrap(), ["s.x", "s.y.z", "t"]);
        // A member is missing, or there is one too many.
        assert_eq!(read(&list[..5]), None);
        assert_eq!(read(&[&list[..], &list[5..]].concat()), None);
        assert_eq!(read(&[]), None);
    }
    #[test]
    fn contradictions_are_refused() {
        let good = file(&["a", "b"], &[10, 5]);
        let refused = |new: &[u8]| {
            assert_eq!(say(&good.bytes(), new).0, None);
            assert_eq!(say(new, &good.bytes()).0, None);
        };
        // Before the file, into the footer, over each other, negative, and past any number.
        for shift in [(-1, 0), (1, 0), (0, 1), (0, -101), (i64::MAX - 1000, 0)] {
            let mut new = good.clone();
            new.shift = shift;
            refused(&new.bytes())
        }
        let mut new = good.clone();
        new.writer = "parquet-mr version 1.2.8".into();
        refused(&new.bytes());
        // Encrypted, or with a sum of rows that is wrong.
        let foot = |id: i64, rows: i64| {
            let mut out = Out::default();
            out.list(2, STRUCT, 1);
            out.raw(&Out::default().text(4, b"r").int(5, 0).end());
            out.int(3, rows).list(4, STRUCT, 0);
            close(MAGIC.to_vec(), &out.head(id, STRUCT).raw(&[0]).end())
        };
        assert!(say(&foot(7, 0), &foot(7, 0)).0.is_some());
        refused(&foot(8, 0));
        refused(&foot(7, 1));
        // Not Parquet, too short, and footers longer than the file or than the limit.
        refused(b"");
        refused(b"PAR1PAR1");
        refused(b"PAR1\0\0\0\0PAR2");
        refused(b"PAR1\0\0\0\0PAR1");
        refused(b"PAR1\x01\0\0\0PAR1");
        refused(b"PAR1\xff\xff\xff\xffPAR1");
        refused(&close(MAGIC.to_vec(), &vec![0; FOOTER as usize + 1]));
    }
    #[test]
    fn hostile_nesting_and_lengths_are_refused() {
        let read = |foot: &[u8]| Footer::read(foot, 1 << 40).is_none();
        // Groups in groups.
        let mut out = Out::default();
        out.list(2, STRUCT, 100_001);
        let node = Out::default().text(4, b"g").int(5, 1).end();
        (0..100_000).for_each(|_| {
            out.raw(&node);
        });
        out.raw(&Out::default().int(1, 1).text(4, b"x").end());
        assert!(read(&out.int(3, 0).list(4, STRUCT, 0).end()));
        // Lists in lists, structures in structures, in a field that is skipped.
        for (kind, inner) in [(LIST, 0x10 | LIST), (STRUCT, 0x10 | STRUCT)] {
            let mut out = Out::default();
            assert!(read(&out.head(7, kind).raw(&vec![inner; 100_000]).end()));
        }
        // Lengths that nothing backs.
        for of in 0..16 {
            for id in [2, 4, 5, 7] {
                let mut out = Out::default();
                out.head(id, LIST).raw(&[0xf0 | of]).number(u64::MAX);
                assert!(read(&out.end()));
                let mut out = Out::default();
                out.head(id, 11)
                    .number(u64::MAX / 2 + 1)
                    .raw(&[of << 4 | of]);
                assert!(read(&out.end()));
            }
        }
        // A long name that many columns share.
        let mut out = Out::default();
        out.list(2, STRUCT, 100_002);
        out.raw(&Out::default().text(4, b"r").int(5, 1).end());
        out.raw(
            &Out::default()
                .text(4, &[b'n'; 10_000])
                .int(5, 100_000)
                .end(),
        );
        let node = Out::default().int(1, 1).text(4, b"x").end();
        (0..100_000).for_each(|_| {
            out.raw(&node);
        });
        assert!(read(&out.int(3, 0).list(4, STRUCT, 0).end()));
    }
    #[test]
    fn all_kinds_of_values_are_skipped() {
        let mut out = Out::default();
        out.head(1, 1).head(2, 3).raw(&[9]).int(3, -5);
        out.head(4, 7).raw(&[0; 8]).text(5, b"text");
        out.head(6, 13).raw(&[0; 16]).list(7, 1, 2).raw(&[1, 2]);
        // A map from text to numbers, an empty map, and a set of structures.
        out.head(8, 11)
            .number(2)
            .raw(&[0x85, 1, b'k', 2, 1, b'l', 4]);
        out.head(9, 11).number(0);
        out.head(10, 10).raw(&[0x2c, 0x11, 0, 0x15, 2, 0]);
        // A field whose number is written out.
        let bytes = out.raw(&[5, 0x80, 2, 6]).end();
        let mut r = Fields {
            bytes: &bytes,
            at: 0,
        };
        assert_eq!(r.skip(STRUCT), Some(&bytes[..]));
        assert_eq!(r.left(), 0);
    }
    #[test]
    fn damaged_files_never_panic() {
        let old = file(&["id", "price"], &[1000, 500]).bytes();
        let start = 4 + 400;
        for n in 0..old.len() {
            say(&old, &old[..n]);
            // The same with an end that fits.
            if (start..old.len() - 8).contains(&n) {
                let cut = close(old[..start].to_vec(), &old[start..n]);
                assert_eq!(say(&old, &cut).0, None);
            }
        }
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as usize % n
        };
        for _ in 0..5000 {
            let mut new = old.clone();
            for _ in 0..=next(3) {
                let at = start + next(old.len() - start);
                new[at] = match next(3) {
                    0 => 0xff,
                    1 => new[at] ^ 1 << next(8),
                    _ => next(256) as u8,
                }
            }
            say(&old, &new);
        }
    }
}
