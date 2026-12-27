//! Rows that differ between two versions of a file of lines.
//!
//! The chunks say where two versions differ. Inside those places this module compares
//! whole lines, through windows of a bounded size, so memory does not grow with the file.
//!
//! What it reports can be checked: take the old file, drop the removed lines and put in
//! the added ones, and the new file comes out. Everything between two reported lines has
//! been compared byte for byte. A report may hold more lines than the smallest one would,
//! for instance when a block of lines moved a long way. It never leaves a difference out.
//!
//! Where the first lines name other columns than before, lines are compared by the columns
//! that both versions have. Two rows are then equal if they agree in all of those, and the
//! columns that came or went are named once instead of with every row.

use crate::{
    DiffOptions, Result,
    diff::{Gap, Hashed, Seen, Span, align, common_suffix},
    format::Id,
    found::Held,
    guide::{self, Ask, Known, Notes},
    list::{Entry, Found, Kept, Pick},
    parallel::{More, Spare},
    report::{self, About, Counts, Listed, Report, Summary},
    table::show::{self, Both, Cell, Column, Left, Mark, Shown, Table, VALUE},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

/// How much one comparison holds at a time.
#[derive(Clone, Copy)]
pub(crate) struct Frame {
    /// Bytes of the first window. It doubles while no line in it finds a partner.
    pub first: usize,
    /// Every comparison has memory for windows of this length, and waits for that of longer
    /// ones.
    pub near: usize,
    /// Bytes of the largest window. A longer line is not taken for a row.
    pub most: usize,
    /// Most lines of one window.
    pub lines: usize,
    /// Bytes of a part that is compared on its own. A longer range is cut into parts.
    pub stride: u64,
    /// Bytes of old lines that are looked for in the new version to find a cut.
    pub needle: usize,
    /// How far from where they are expected those lines are looked for.
    pub reach: u64,
}
pub(crate) const FRAME: Frame = Frame {
    first: 8 << 10,
    near: 512 << 10,
    most: 4 << 20,
    lines: 1 << 16,
    stride: 8 << 20,
    needle: 2048,
    reach: 256 << 10,
};

/// One version of a file, read a piece at a time.
pub(crate) trait Text {
    /// Bytes from `at` to the end of its piece, or to `end`.
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]>;
    /// Bytes before `at`, back to the start of their piece, or to `begin`.
    fn before(&mut self, at: u64, begin: u64) -> Result<&[u8]>;
    /// The piece that holds `at`: its name, how far into it `at` is, and what is left of it.
    /// Two pieces of one name hold the same bytes.
    fn piece(&self, at: u64) -> (Id, u64, u64);
}

/// A line that only one version has, or a line and what it became. The side that has no
/// line is empty, and its range says where the line would be.
pub(crate) struct Row<'a> {
    pub old: Range<u64>,
    pub new: Range<u64>,
    pub was: &'a [u8],
    pub now: &'a [u8],
}

#[inline]
pub(crate) fn mix(bytes: &[u8]) -> u64 {
    const K: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut h = (bytes.len() as u64).wrapping_mul(K);
    let (words, rest) = bytes.as_chunks::<8>();
    for word in words {
        h = (h ^ u64::from_le_bytes(*word)).wrapping_mul(K);
        h ^= h >> 32;
    }
    let mut last = [0; 8];
    last[..rest.len()].copy_from_slice(rest);
    h = (h ^ u64::from_le_bytes(last)).wrapping_mul(K);
    h ^ (h >> 29)
}
/// A line without the bytes that end it.
#[inline]
fn content(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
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
    }
}
/// It looks at eight bytes at a time.
pub(crate) struct Split<'a> {
    line: &'a [u8],
    /// Where the next field starts, if there is one.
    start: Option<usize>,
    /// The bytes up to here were looked at. `found` marks the separators and the quotes in
    /// the last eight, the first byte in the lowest bits.
    at: usize,
    found: u64,
    comma: u64,
    quoted: bool,
}
impl<'a> Iterator for Split<'a> {
    type Item = &'a [u8];
    #[inline]
    fn next(&mut self) -> Option<&'a [u8]> {
        let start = self.start?;
        loop {
            while self.found != 0 {
                let n = self.at - 8 + self.found.trailing_zeros() as usize / 8;
                self.found &= self.found - 1;
                if self.line[n] == b'"' {
                    self.quoted = !self.quoted
                } else if !self.quoted {
                    self.start = Some(n + 1);
                    return Some(&self.line[start..n]);
                }
            }
            let rest = self.line.get(self.at..).unwrap_or_default();
            if rest.is_empty() {
                self.start = None;
                return Some(&self.line[start..]);
            }
            let (word, inside) = match rest.first_chunk() {
                Some(word) => (*word, u64::MAX),
                None => {
                    let mut word = [0; 8];
                    word[..rest.len()].copy_from_slice(rest);
                    (word, u64::MAX >> (64 - 8 * rest.len()))
                }
            };
            let word = u64::from_le_bytes(word);
            let quotes = equal_bytes(word, u64::from_ne_bytes([b'"'; 8]));
            self.found = (equal_bytes(word, self.comma) | quotes) & inside;
            self.at += 8
        }
    }
}
/// Whether a quote is still open where a line ends. The lines after it then belong to the
/// same field, and what separates fields in them separates nothing.
pub(crate) fn open(line: &[u8]) -> bool {
    !memchr::memchr_iter(b'"', line).count().is_multiple_of(2)
}

/// The columns that two versions of a table have in common, by name.
pub(crate) struct Shared {
    comma: u8,
    /// Where each of them is in the old and in the new version, in the order of the old one.
    places: Vec<(usize, usize)>,
    /// All columns of the old and of the new version.
    counts: (usize, usize),
    /// Whether all of them are where they were and rows have as many fields as before, as
    /// if columns were only renamed. Only then do equal lines hold equal rows.
    pub still: bool,
}
impl Shared {
    /// None if the names are the same, or if they cannot tell which column is which.
    pub fn find(comma: Option<u8>, was: &[Vec<u8>], names: &[Vec<u8>]) -> Option<Self> {
        let comma = comma?;
        if was == names {
            return None;
        }
        let unique = |names: &[Vec<u8>]| names.iter().collect::<BTreeSet<_>>().len() == names.len();
        if !unique(was) || !unique(names) {
            return None;
        }
        let new: BTreeMap<_, _> = names
            .iter()
            .enumerate()
            .map(|(n, name)| (name, n))
            .collect();
        let places: Vec<_> = was
            .iter()
            .enumerate()
            .filter_map(|(n, name)| Some((n, *new.get(name)?)))
            .collect();
        let counts = (was.len(), names.len());
        let still = counts.0 == counts.1 && places.iter().all(|(old, new)| old == new);
        (!places.is_empty()).then_some(Self {
            comma,
            places,
            counts,
            still,
        })
    }
}

type Names = Vec<Vec<u8>>;
/// How the lines of two versions are split and what their fields are called.
pub(crate) struct Form {
    pub comma: Option<u8>,
    /// The columns by which rows are compared, if the names differ.
    pub shared: Option<Shared>,
    /// The names of the columns in the old and in the new version. None are given if a
    /// first line does not tell them.
    pub names: (Names, Names),
    /// Where the columns that both versions have are, in the order of the old one.
    places: Vec<(usize, usize)>,
    /// Fields that a row has in the old and in the new version.
    counts: (usize, usize),
    /// Whether rows are shown as lines, because their fields are no columns.
    whole: bool,
    /// Whether that is so because a quote is open where a line ends.
    quote: bool,
}
impl Form {
    /// What the first two lines of both versions tell. A version without lines has the form
    /// of the other one. `wanted` are columns that were asked for: a first line that has one
    /// of them holds names, even if nothing else shows it.
    pub fn read(old: &[u8], new: &[u8], wanted: &[&String]) -> Self {
        let sniff = |start| {
            let (comma, names) = sniff_records(start);
            let Some(split) = comma.filter(|_| names.is_empty()) else {
                return (comma, names);
            };
            let line = fields(content(split_first(start)), split).map(<[u8]>::to_vec);
            let line: Vec<_> = line.collect();
            match report::names_among(wanted.iter().copied(), &line) {
                true => (comma, line),
                false => (comma, names),
            }
        };
        let ((mut was_comma, mut was), (mut comma, mut names)) = (sniff(old), sniff(new));
        let first = |start| content(split_first(start));
        if new.is_empty() {
            comma = was_comma
        } else if old.is_empty() {
            was_comma = comma
        }
        let start = if new.is_empty() { old } else { new };
        let json = matches!(start.trim_ascii_start().first(), Some(b'{' | b'['));
        // Where only one version seems to have names, the other one may have the same line.
        if was.is_empty() != names.is_empty() && first(old) == first(new) {
            was = if was.is_empty() { names } else { was };
            names = was.clone()
        } else if was.is_empty() || names.is_empty() || json {
            was.clear();
            names.clear()
        }
        let count = |start| comma.map_or(0, |c| fields(first(start), c).count());
        let mut counts = (count(old), count(new));
        if old.is_empty() {
            counts.0 = counts.1
        } else if new.is_empty() {
            counts.1 = counts.0
        }
        let mut form = Self {
            comma,
            shared: None,
            names: (was, names),
            places: Vec::new(),
            counts,
            whole: comma.is_none() || comma != was_comma || json,
            quote: false,
        };
        if !form.whole {
            form.shared = Shared::find(comma, &form.names.0, &form.names.1);
            form.whole =
                form.shared.is_none() && (form.names.0 != form.names.1 || counts.0 != counts.1)
        }
        form.places = match &form.shared {
            Some(shared) => shared.places.clone(),
            None if form.whole => Vec::new(),
            None => (0..counts.0).map(|n| (n, n)).collect(),
        };
        form
    }
    /// The form of the same lines if they cannot be compared by their columns.
    pub fn quoted(self) -> Self {
        Self {
            shared: None,
            places: Vec::new(),
            whole: true,
            quote: true,
            ..self
        }
    }
    /// Whether a name holds an open quote, so that the first line may not end the names.
    pub fn open(&self) -> bool {
        let (was, names) = &self.names;
        was.iter().chain(names).any(|name| open(name))
    }
    /// The fields of a line, if they are the columns of its version.
    fn split<'a>(&self, line: &'a [u8], count: usize) -> Option<Vec<&'a [u8]>> {
        let comma = self.comma.filter(|_| !self.whole)?;
        let mut all = Vec::with_capacity(count);
        all.extend(fields(content(line), comma));
        (all.len() == count).then_some(all)
    }
    /// The columns that only one version has, for the line that names the file.
    pub fn told(&self) -> String {
        let only = |from: &Names, other: &Names| {
            let other: BTreeSet<_> = other.iter().collect();
            listed(
                from.iter()
                    .filter(|n| !other.contains(n))
                    .map(|n| n.as_slice()),
            )
        };
        let (was, now) = &self.names;
        came_and_went(only(now, was), only(was, now))
    }
    /// How to compare the column that came with the one that went, if there is one each.
    fn hint(&self) -> Option<String> {
        self.shared.as_ref()?;
        let only = |from: &Names, other: &Names| {
            let mut only = from.iter().enumerate().filter(|(_, n)| !other.contains(n));
            let (n, name) = only.next()?;
            only.next().is_none().then(|| (show(name, usize::MAX), n))
        };
        let (was, names) = &self.names;
        let (old, new) = (only(was, names)?, only(names, was)?);
        Some(report::hint((&old.0, old.1), (&new.0, new.1)))
    }
    /// Whether the first line names the columns.
    pub fn has_names(&self) -> bool {
        !self.names.1.is_empty()
    }
    pub fn columns(&self) -> Vec<Column> {
        match self.whole {
            true => Vec::new(),
            false => show::columns(self.counts, &self.places),
        }
    }
    /// The name of a column, if the first line tells it.
    pub fn name(&self, column: &Column) -> Option<&[u8]> {
        let (was, names) = &self.names;
        let name = match *column {
            Column { new: Some(n), .. } => names.get(n),
            Column { old, .. } => old.and_then(|n| was.get(n)),
        };
        name.map(|name| name.as_slice())
    }
    /// The columns of which one has to differ in a change that is listed.
    pub fn pick(&self, opts: &DiffOptions) -> Pick {
        let columns = self.columns();
        let named = |c: &Column| report::Called {
            name: self.name(c).map(|name| show(name, usize::MAX)),
            old: None,
        };
        let names: Vec<_> = columns.iter().map(named).collect();
        let within = Report::within(opts, &names)
            .map(|all| all.into_iter().filter_map(|c| columns[c].new).collect());
        Pick::new(opts, within)
    }
    pub fn format(&self) -> &'static str {
        match self.comma {
            Some(b'\t') => "tsv",
            Some(_) if !self.whole || !self.names.1.is_empty() => "csv",
            _ => "text",
        }
    }
}
/// A record may cross a chunk boundary, even between two quotes of a pair.
#[derive(Default)]
pub(crate) struct Record {
    pub quoted: bool,
    pub breaks: u64,
    last: Option<u8>,
}
impl Record {
    /// How much of this part ends the record, or None if it goes on.
    pub fn end(&mut self, part: &[u8], table_id: bool) -> Option<usize> {
        for n in memchr::memchr2_iter(b'"', b'\n', part) {
            if part[n] == b'"' {
                // A length written as 6" in an unquoted field does not start a
                // quotation. The second of two quotes keeps the quotation open.
                // The t1 definition counts every quote, even one in plain text.
                let before = if n == 0 { self.last } else { Some(part[n - 1]) };
                if self.quoted
                    || table_id
                    || before.is_none_or(|b| b",\t;|\"".contains(&b))
                    || self.last.is_none() && &part[..n] == b"\xef\xbb\xbf"
                {
                    self.quoted = !self.quoted
                }
            } else if !self.quoted {
                return Some(n + 1);
            } else {
                self.breaks += 1
            }
        }
        self.last = part.last().copied().or(self.last);
        None
    }
}
/// The first row. If a quote never closes, keep the first line on its own.
fn split_first(start: &[u8]) -> &[u8] {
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

/// Where two lists of lines do not pair. A window is one of many, so the search in a gap
/// is bounded by the lines in it.
pub(crate) fn pairs(a: &[u64], b: &[u64]) -> Vec<Gap> {
    let sort = |x, y| Hashed::all(a, b, x, y);
    align(a, b, sort, |lines| 64 * lines + 4096)
}
/// The same if all of them were sorted before.
pub(crate) fn pairs_of(a: &[u64], b: &[u64], mut seen: Vec<Hashed>) -> Vec<Gap> {
    let sort = |x: Range<usize>, y: Range<usize>| {
        if x.len() + y.len() < seen.len() {
            seen.retain(|m| if m.is_new() { &y } else { &x }.contains(&m.at()));
        }
        seen
    };
    align(a, b, sort, |lines| 64 * lines + 4096)
}
fn shared(a: &[u8], b: &[u8]) -> usize {
    let mut same = a.len();
    crate::compare::AUTO.runs(a, b, |differs| {
        same = differs.start;
        false
    });
    same
}
/// Length of what two ranges share at their start. Pieces of one name are not read.
pub(crate) fn lead<T: Text>(old: &mut T, new: &mut T, x: Range<u64>, y: Range<u64>) -> Result<u64> {
    let (mut p, mut q) = (x.start, y.start);
    while p < x.end && q < y.end {
        let (a, b) = (old.piece(p), new.piece(q));
        if a.0 == b.0 && a.1 == b.1 {
            let n = a.2.min(x.end - p).min(y.end - q);
            p += n;
            q += n;
            continue;
        }
        let (a, b) = (old.after(p, x.end)?, new.after(q, y.end)?);
        let n = a.len().min(b.len());
        let same = shared(&a[..n], &b[..n]);
        p += same as u64;
        q += same as u64;
        if same < n {
            break;
        }
    }
    Ok(p - x.start)
}
/// How far a line break is.
enum Seek {
    /// This far.
    At(u64),
    /// There is none before the bound, which is this far.
    End(u64),
    /// Further than a row is long.
    Long,
}
/// How far `at` is past the start of its line, looking back as far as `floor`.
fn line_start<T: Text>(side: &mut T, at: u64, floor: u64, frame: &Frame) -> Result<Seek> {
    let mut back = 0;
    while at - back > floor {
        let bytes = side.before(at - back, floor)?;
        if let Some(n) = memchr::memrchr(b'\n', bytes) {
            return Ok(Seek::At(back + (bytes.len() - 1 - n) as u64));
        }
        back += bytes.len() as u64;
        if back > frame.most as u64 {
            return Ok(Seek::Long);
        }
    }
    Ok(Seek::End(back))
}
/// Whether the first line could name the columns of delimited text.
fn delimited<T: Text>(side: &mut T, size: u64) -> Result<bool> {
    if size == 0 {
        return Ok(false);
    }
    let head = side.after(0, size.min(64 << 10))?;
    if head.contains(&0) || matches!(head.trim_ascii_start().first(), Some(b'{' | b'[')) {
        return Ok(false);
    }
    let first = head.split(|&b| b == b'\n').next().unwrap_or_default();
    Ok(first.len() == head.len() || open(first) || first.iter().any(|c| b",\t;|".contains(c)))
}

/// A line break between a pair of quotes. The range starts and ends at line
/// boundaries, but a quote and its partner may come from different chunks.
fn crosses<T: Text>(side: &mut T, range: Range<u64>) -> Result<bool> {
    let mut at = range.start;
    let mut quoted = false;
    while at < range.end {
        let part = side.after(at, range.end)?;
        let mut start = 0;
        for n in memchr::memchr_iter(b'"', part) {
            if quoted && memchr::memchr(b'\n', &part[start..n]).is_some() {
                return Ok(true);
            }
            quoted = !quoted;
            start = n + 1
        }
        if quoted && memchr::memchr(b'\n', &part[start..]).is_some() {
            return Ok(true);
        }
        at += part.len() as u64
    }
    Ok(quoted)
}

/// Could the next line start inside a value? Look back in the common text
/// before it, at most one record. At the beginning of the gap we already know
/// that the preceding line ends a record.
fn inside<T: Text>(side: &mut T, gap: Range<u64>) -> Result<bool> {
    let mut at = gap.end;
    let floor = gap.start.max(at.saturating_sub(FRAME.most as u64));
    let mut odd = false;
    while at > floor {
        let part = side.before(at, floor)?;
        let mut end = part.len();
        for n in memchr::memrchr_iter(b'"', part) {
            if odd && memchr::memchr(b'\n', &part[n + 1..end]).is_some() {
                return Ok(true);
            }
            // A quote after an ordinary character cannot open a field.
            // Immediately before it we are inside, even if this is the
            // first half of a doubled quote. Each quote reverses the state.
            // A byte order mark before the first field ends in 0xbf.
            if n > 0 && !b",\t;|\r\n\"\xbf".contains(&part[n - 1]) {
                return Ok(odd);
            }
            odd = !odd;
            end = n
        }
        if odd && memchr::memchr(b'\n', &part[..end]).is_some() {
            return Ok(true);
        }
        at -= part.len() as u64;
    }
    Ok(odd)
}

/// A change can lie entirely inside a quoted value, with both quotes in
/// unchanged chunks. Between changed lines the two versions are identical,
/// so that only one copy needs to be checked.
pub(crate) fn multiline<T: Text>(
    old: &mut T,
    new: &mut T,
    sizes: (u64, u64),
    ranges: &[Span],
) -> Result<bool> {
    if !delimited(new, sizes.1)? && !delimited(old, sizes.0)? {
        return Ok(false);
    }
    let Some(lines) = settle(old, ranges, sizes.0, &FRAME)? else {
        return Ok(true);
    };
    let mut from = 0;
    for (x, y) in lines {
        let end = y.end;
        if inside(new, from..y.start)? || crosses(old, x)? || crosses(new, y)? {
            return Ok(true);
        }
        from = end
    }
    Ok(false)
}
/// How far it is from `at` to the start of the next line, looking as far as `ceiling`.
fn line_end<T: Text>(side: &mut T, at: u64, ceiling: u64, frame: &Frame) -> Result<Seek> {
    let mut ahead = 0;
    while at + ahead < ceiling {
        let bytes = side.after(at + ahead, ceiling)?;
        if let Some(n) = memchr::memchr(b'\n', bytes) {
            return Ok(Seek::At(ahead + n as u64 + 1));
        }
        ahead += bytes.len() as u64;
        if ahead > frame.most as u64 {
            return Ok(Seek::Long);
        }
    }
    Ok(Seek::End(ahead))
}
/// How far the versions agree around a range, so that it can be widened to whole lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Around {
    /// The versions hold the same bytes from here to the start of the range. None if the
    /// range starts a line.
    pub floor: Option<u64>,
    /// And from the end of the range to here. None if the range ends where a line does.
    pub ceiling: Option<u64>,
    /// Length of the old version.
    pub size: u64,
}
/// A range to compare, and what is around it.
pub(crate) type Job = (Span, Around);
/// How a comparison ended.
#[derive(Debug, PartialEq)]
pub(crate) enum Walk {
    /// From here on, no line has a partner within the largest windows. Only `pass` says so.
    Lost(u64, u64),
    Done,
    /// These are not lines of text. What was reported is to be ignored.
    NotText,
    /// A line reaches from this range into the next range that differs, or back into the
    /// one before, so they have to be compared as one.
    Stuck,
    /// A field goes on in the next line, so lines are not rows and cannot be compared by
    /// their columns. What was reported is to be ignored.
    Open,
}
/// Where the lines that two ranges share at their end begin.
fn shared_end<T: Text>(
    old: &mut T,
    new: &mut T,
    (x, y): &Span,
    around: Around,
    frame: &Frame,
) -> Result<std::result::Result<(u64, u64), Walk>> {
    let (mut a, mut b) = (x.end, y.end);
    while a > x.start && b > y.start {
        let (i, j) = (old.piece(a - 1), new.piece(b - 1));
        if i.0 == j.0 && i.1 == j.1 {
            let n = (i.1 + 1).min(a - x.start).min(b - y.start);
            a -= n;
            b -= n;
            continue;
        }
        let (s, t) = (old.before(a, x.start)?, new.before(b, y.start)?);
        let n = common_suffix(s, t);
        let all = n == s.len().min(t.len());
        a -= n as u64;
        b -= n as u64;
        if !all {
            break;
        }
    }
    // Whether a line starts where the range does. The versions hold the same bytes before
    // it, back to the floor.
    let edge = match around.floor {
        None => true,
        Some(floor) if floor < x.start => old.before(x.start, floor)?.last() == Some(&b'\n'),
        Some(_) => x.start == 0,
    };
    let starts = |side: &mut T, at: u64, begin: u64| -> Result<bool> {
        Ok(match at == begin {
            true => edge,
            false => side.before(at, begin)?.last() == Some(&b'\n'),
        })
    };
    if starts(old, a, x.start)? && starts(new, b, y.start)? {
        return Ok(Ok((a, b)));
    }
    // The shared bytes begin within a line. That line differs, and it ends at the next
    // line break. The versions agree from here to the end of the range, and beyond it as
    // far as the ceiling.
    let limit = around.ceiling.unwrap_or(x.end);
    Ok(match line_end(old, a, limit, frame)? {
        Seek::At(ahead) => Ok((a + ahead, b + ahead)),
        // No line break is left where the range ends a line, or where the file ends.
        Seek::End(ahead) if around.ceiling.is_none_or(|c| c == around.size) => {
            Ok((a + ahead, b + ahead))
        }
        Seek::End(_) => Err(Walk::Stuck),
        Seek::Long => Err(Walk::NotText),
    })
}

/// Whole lines of one side, from where the comparison stands.
#[derive(Default)]
struct Window {
    bytes: Vec<u8>,
    /// Where each line ends.
    ends: Vec<u32>,
    /// Whether the lines reach the end of the range.
    whole: bool,
    /// If lines are compared by the columns that both versions have: those fields of each
    /// line, in the same order for both versions, and where they end.
    cells: Option<(Vec<u8>, Vec<u32>)>,
    /// Whether one of those lines ends within quotes.
    open: bool,
}
impl Window {
    fn clear(&mut self) {
        self.bytes.clear();
        self.ends.clear();
        self.cells = None;
        self.whole = false
    }
    /// Hold up to `size` bytes from `from`. False if they are not text.
    fn fill<T: Text>(
        &mut self,
        side: &mut T,
        (from, end): (u64, u64),
        size: usize,
        lines: usize,
    ) -> Result<bool> {
        let want = (end - from).min(size as u64) as usize;
        while self.bytes.len() < want {
            let part = side.after(from + self.bytes.len() as u64, end)?;
            let part = &part[..part.len().min(want - self.bytes.len())];
            if memchr::memchr(0, part).is_some() {
                return Ok(false);
            }
            self.bytes.extend_from_slice(part);
        }
        let mut at = self.ends.last().map_or(0, |&e| e as usize);
        while self.ends.len() < lines && at < self.bytes.len() {
            match memchr::memchr(b'\n', &self.bytes[at..]) {
                Some(n) => at += n + 1,
                // The last line of a file may end without a line break.
                None if from + self.bytes.len() as u64 == end => at = self.bytes.len(),
                None => break,
            }
            self.ends.push(at as u32);
        }
        self.whole = from + at as u64 == end;
        Ok(true)
    }
    fn start(&self, i: usize) -> usize {
        if i == 0 { 0 } else { self.ends[i - 1] as usize }
    }
    fn line(&self, i: usize) -> &[u8] {
        &self.bytes[self.start(i)..self.ends[i] as usize]
    }
    /// Pick the shared fields of the lines that came since the last time. There is a zero
    /// byte between them, which no field holds, so equal bytes are equal fields. A line
    /// that does not have a field for every name keeps all it has, with a mark that makes
    /// it differ from every line that does.
    fn pick(&mut self, shared: &Shared, new: bool) {
        let place = |&(was, now): &(usize, usize)| if new { now } else { was };
        let count = place(&shared.counts);
        let (cells, stops) = self.cells.get_or_insert_default();
        let mut all = Vec::new();
        for i in stops.len()..self.ends.len() {
            let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
            let line = &self.bytes[start..self.ends[i] as usize];
            let text = content(line);
            self.open |= open(text);
            all.clear();
            all.extend(fields(text, shared.comma));
            let mut put = |field: &[u8]| {
                cells.extend_from_slice(field);
                cells.push(0)
            };
            if all.len() == count {
                shared.places.iter().for_each(|p| put(all[place(p)]));
                cells.pop();
            } else {
                all.iter().for_each(|field| put(field));
                cells.extend_from_slice(b"\n\0")
            }
            cells.extend_from_slice(&line[text.len()..]);
            stops.push(cells.len() as u32)
        }
    }
    /// What a line is compared by: the line, or its shared fields if it is compared by
    /// name. This is asked for every line, so the choice is made when dvn is built.
    #[inline]
    fn row<const NAMED: bool>(&self, i: usize) -> &[u8] {
        if !NAMED {
            return self.line(i);
        }
        match &self.cells {
            None => self.line(i),
            Some((cells, stops)) => {
                let start = if i == 0 { 0 } else { stops[i - 1] as usize };
                &cells[start..stops[i] as usize]
            }
        }
    }
    /// Has no line yet, though the range goes on.
    fn short(&self) -> bool {
        !self.whole && self.ends.is_empty()
    }
    /// Has no line, and none will come.
    fn over(&self) -> bool {
        self.whole && self.ends.is_empty()
    }
}

/// What happens to the next lines of two windows. Each step takes lines from the front.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Step {
    /// This many lines are equal.
    Same(usize),
    /// One old line became one new line.
    Changed,
    Removed,
    Added,
}
struct Pairing<'a, 'b, const NAMED: bool> {
    was: &'a Window,
    now: &'a Window,
    comma: Option<u8>,
    known: &'a mut Known<'b>,
    steps: &'a mut Vec<Step>,
    /// Steps up to the last pair that is more than a guess. Later lines may have their
    /// partners beyond the windows.
    sure: usize,
}
impl<const NAMED: bool> Pairing<'_, '_, NAMED> {
    fn push(&mut self, step: Step) {
        match (self.steps.last_mut(), step) {
            (Some(Step::Same(n)), Step::Same(k)) => *n += k,
            _ => self.steps.push(step),
        }
    }
    /// The last step is a sure pair. Equal lines are left for the next round, which passes
    /// them unread. Rows that agree only in the shared columns would not be passed.
    fn settle(&mut self) {
        let left = !NAMED && matches!(self.steps.last(), Some(Step::Same(_)));
        self.sure = self.steps.len() - usize::from(left)
    }
    fn apart(&mut self, x: Range<usize>, y: Range<usize>) {
        x.for_each(|_| self.push(Step::Removed));
        y.for_each(|_| self.push(Step::Added));
    }
    /// One old line and the new line that belongs to it.
    fn one(&mut self, i: usize, j: usize) {
        let same = self.was.row::<NAMED>(i) == self.now.row::<NAMED>(j);
        self.push(if same { Step::Same(1) } else { Step::Changed })
    }
    /// Lines that have no equal partner. They are one row if their first fields are equal,
    /// or half of all fields are.
    fn block(&mut self, x: Range<usize>, y: Range<usize>) {
        let Some(comma) = self.comma.filter(|_| !x.is_empty() && !y.is_empty()) else {
            return self.apart(x, y);
        };
        let split = |w: &Window, lines: Range<usize>| {
            // There is at least a separator between two of them.
            let bytes: usize = lines.clone().map(|i| w.row::<NAMED>(i).len()).sum();
            let mut all = guide::Fields::new(lines.len(), bytes + lines.len());
            lines.for_each(|i| all.push(fields(content(w.row::<NAMED>(i)), comma).map(mix)));
            all
        };
        let (a, b) = (split(self.was, x.clone()), split(self.now, y.clone()));
        let (mut i, mut j) = (x.start, y.start);
        for pair in guide::partners(&a, &b, self.known) {
            let (old, new) = (x.start + pair.old, y.start + pair.new);
            self.apart(i..old, j..new);
            self.one(old, new);
            if pair.sure {
                self.settle()
            }
            (i, j) = (old + 1, new + 1)
        }
        self.apart(i..x.end, j..y.end)
    }
    /// Pair every line of both windows.
    fn run(&mut self) {
        let hashes = |w: &Window| -> Vec<u64> {
            (0..w.ends.len()).map(|i| mix(w.row::<NAMED>(i))).collect()
        };
        let (a, b) = (hashes(self.was), hashes(self.now));
        let (mut i, mut j) = (0, 0);
        // Equal hashes are a guess. The lines themselves decide.
        let same = |this: &mut Self, i: usize, j: usize, n: usize| {
            for k in 0..n {
                if this.was.row::<NAMED>(i + k) == this.now.row::<NAMED>(j + k) {
                    this.push(Step::Same(1));
                    this.settle()
                } else {
                    this.block(i + k..i + k + 1, j + k..j + k + 1)
                }
            }
        };
        for (x, y) in pairs(&a, &b) {
            same(self, i, j, x.start - i);
            self.block(x.clone(), y.clone());
            (i, j) = (x.end, y.end);
        }
        same(self, i, j, a.len() - i);
    }
}

/// Pair the lines of two windows, and tell how many steps are settled whatever comes next.
fn pair<const NAMED: bool>(
    was: &Window,
    now: &Window,
    (comma, known): (Option<u8>, &mut Known),
    steps: &mut Vec<Step>,
) -> usize {
    let mut pairing = Pairing::<NAMED> {
        was,
        now,
        comma,
        known,
        steps,
        sure: 0,
    };
    pairing.run();
    pairing.sure
}

/// Report the lines in which two ranges differ, in the order of the file. A range that
/// starts or ends within a line is widened to whole lines first, into what the versions
/// share around it. With `shared`, lines that agree in the shared columns are equal. Equal
/// bytes then say nothing about two rows, and the ranges have to cover both files. `by` are
/// columns that told rows apart all over both versions, if they are known.
pub(crate) fn walk<T: Text>(
    old: &mut T,
    new: &mut T,
    (span, around): Job,
    comma: Option<u8>,
    shared: Option<&Shared>,
    (frame, by, spare): (&Frame, &[usize], &Spare),
    emit: &mut impl FnMut(Row<'_>),
) -> Result<Walk> {
    let job = (span.clone(), around);
    let more = &mut More::new(spare);
    let end = pass(old, new, job, comma, shared, (frame, true, by), more, emit)?;
    let Walk::Lost(p, q) = end else {
        return Ok(end);
    };
    // No line of either window is in the other one. Look for them in all that is left.
    let floor = None;
    let rest = ((p..span.0.end, q..span.1.end), Around { floor, ..around });
    let (cuts, by) = search(old, new, &rest, (comma, shared), frame)?;
    for job in guided(rest, cuts) {
        let end = pass(
            old,
            new,
            job,
            comma,
            shared,
            (frame, false, &by),
            more,
            emit,
        )?;
        if end != Walk::Done {
            return Ok(end);
        }
    }
    Ok(Walk::Done)
}
/// Look at all lines of a range for places where both versions belong together.
fn search<T: Text>(
    old: &mut T,
    new: &mut T,
    job: &Job,
    columns: (Option<u8>, Option<&Shared>),
    frame: &Frame,
) -> Result<guide::Cuts> {
    let ((x, y), _) = job;
    let read = reading(old, new, job, columns, frame)?;
    let whole = |range: &Range<u64>| pieces(range, starts(job), u64::MAX).next();
    guide::cuts((x, y), read.0.width(), steps(frame), |ask| {
        let notes = |side: &mut T, range, reading| match whole(range) {
            Some(piece) => note(side, &piece, reading, ask, frame),
            None => Ok(Notes::new(ask)),
        };
        Ok((notes(old, x, &read.0)?, notes(new, y, &read.1)?))
    })
}
/// The jobs between these cuts.
pub(crate) fn guided(((x, y), around): Job, cuts: Vec<(u64, u64)>) -> impl Iterator<Item = Job> {
    let (start, end) = ((x.start, y.start), (x.end, y.end));
    guide::parts((x, y), cuts).map(move |(x, y)| {
        let floor = around.floor.filter(|_| (x.start, y.start) == start);
        let ceiling = around.ceiling.filter(|_| (x.end, y.end) == end);
        let around = Around {
            floor,
            ceiling,
            ..around
        };
        ((x, y), around)
    })
}
/// The same, which gives up if `seek` is set and no line finds its partner nearby.
#[allow(clippy::too_many_arguments)]
fn pass<T: Text>(
    old: &mut T,
    new: &mut T,
    (span, around): Job,
    comma: Option<u8>,
    shared: Option<&Shared>,
    (frame, seek, by): (&Frame, bool, &[usize]),
    more: &mut More<'_>,
    emit: &mut impl FnMut(Row<'_>),
) -> Result<Walk> {
    let still = shared.is_none();
    let (a1, b1) = match still {
        true => match shared_end(old, new, &span, around, frame)? {
            Ok(ends) => ends,
            Err(end) => return Ok(end),
        },
        false => (span.0.end, span.1.end),
    };
    // Fields that were picked have a zero byte between them.
    let comma = if shared.is_some() { Some(0) } else { comma };
    let (mut p, mut q) = (span.0.start, span.1.start);
    // How far back the start of a line is looked for, and whether a line starts there.
    let mut floor = around.floor.map_or((p, true), |floor| (floor, floor == 0));
    let (mut was, mut now) = (Window::default(), Window::default());
    let mut steps = Vec::new();
    let mut size = frame.first;
    let mut known = Known::new(by);
    loop {
        let same = match still {
            true => lead(old, new, p..a1, q..b1)?,
            false => 0,
        };
        if p + same == a1 && q + same == b1 {
            return Ok(Walk::Done);
        }
        let back = match line_start(old, p + same, floor.0, frame)? {
            Seek::At(back) => back,
            Seek::End(back) if floor.1 => back,
            Seek::End(_) => return Ok(Walk::Stuck),
            Seek::Long => return Ok(Walk::NotText),
        };
        // The first time this may lead back before the range.
        p = p + same - back;
        q = q + same - back;
        if size <= frame.near && more.held() {
            // The next lines are near each other again.
            (was, now, steps) = Default::default();
            more.release()
        }
        was.clear();
        now.clear();
        // The steps that are settled. Those after them wait for the next windows.
        let settled = loop {
            if size > frame.near {
                more.take()
            }
            if !was.fill(old, (p, a1), size, frame.lines)?
                || !now.fill(new, (q, b1), size, frame.lines)?
            {
                return Ok(Walk::NotText);
            }
            if was.short() || now.short() {
                if size >= frame.most {
                    return Ok(Walk::NotText);
                }
                size *= 2;
                continue;
            }
            if let Some(shared) = shared {
                was.pick(shared, false);
                now.pick(shared, true);
                if was.open || now.open {
                    return Ok(Walk::Open);
                }
            }
            steps.clear();
            let sure = match shared.is_some() {
                true => pair::<true>(&was, &now, (comma, &mut known), &mut steps),
                false => pair::<false>(&was, &now, (comma, &mut known), &mut steps),
            };
            if was.whole && now.whole {
                break steps.len();
            }
            if sure != 0 {
                size = frame.first;
                break sure;
            }
            let over = was.over() || now.over();
            if size < frame.most && !over {
                size *= 2;
                continue;
            }
            if seek && !over && !was.whole && !now.whole {
                return Ok(Walk::Lost(p, q));
            }
            // If one side has far more left, the other one lacks its next lines.
            let left = (a1 - p, b1 - q);
            if left.0 / 2 > left.1 && !was.whole {
                steps.clear();
                steps.resize(was.ends.len(), Step::Removed);
                break steps.len();
            }
            if left.1 / 2 > left.0 && !now.whole {
                steps.clear();
                steps.resize(now.ends.len(), Step::Added);
                break steps.len();
            }
            let paired = |s: &Step| matches!(s, Step::Same(_) | Step::Changed);
            if let Some(last) = steps.iter().rposition(paired) {
                size = frame.first;
                break last + 1;
            }
            // Nothing pairs within the largest windows, so these lines were replaced. A
            // side that is at its end keeps its lines for what the other side holds later.
            steps.clear();
            if !was.whole {
                steps.resize(was.ends.len(), Step::Removed)
            }
            if !now.whole {
                steps.resize(steps.len() + now.ends.len(), Step::Added)
            }
            break steps.len();
        };
        if settled == 0 {
            // The first lines differ, so they cannot be a pair. Never loop on a mistake.
            return Ok(Walk::NotText);
        }
        let (mut i, mut j) = (0, 0);
        for step in &steps[..settled] {
            let at = |w: &Window, from: u64, n: usize| from + w.start(n) as u64;
            let (x, y) = (at(&was, p, i), at(&now, q, j));
            match *step {
                Step::Same(n) => {
                    i += n;
                    j += n;
                    continue;
                }
                Step::Changed => {
                    i += 1;
                    j += 1
                }
                Step::Removed => i += 1,
                Step::Added => j += 1,
            }
            let (old, new) = (x..at(&was, p, i), y..at(&now, q, j));
            emit(Row {
                was: &was.bytes[(old.start - p) as usize..(old.end - p) as usize],
                now: &now.bytes[(new.start - q) as usize..(new.end - q) as usize],
                old,
                new,
            });
        }
        p += was.start(i) as u64;
        q += now.start(j) as u64;
        floor = (p, true);
    }
}

/// Widen the ranges in which two versions differ to whole lines, and join those that then
/// touch. Outside the ranges the versions are equal, so the old one alone is read. None if
/// a line is too long to be a row.
pub(crate) fn settle<T: Text>(
    old: &mut T,
    ranges: &[Span],
    size: u64,
    frame: &Frame,
) -> Result<Option<Vec<Span>>> {
    let mut out: Vec<Span> = Vec::new();
    for (n, (x, y)) in ranges.iter().enumerate() {
        let floor = out.last().map_or(0, |(x, _)| x.end);
        let ceiling = ranges.get(n + 1).map_or(size, |(x, _)| x.start);
        let (Seek::At(back) | Seek::End(back)) = line_start(old, x.start, floor, frame)? else {
            return Ok(None);
        };
        let (Seek::At(ahead) | Seek::End(ahead)) = line_end(old, x.end, ceiling, frame)? else {
            return Ok(None);
        };
        let span = (x.start - back..x.end + ahead, y.start - back..y.end + ahead);
        match out.last_mut() {
            Some(last) if last.0.end == span.0.start => {
                last.0.end = span.0.end;
                last.1.end = span.1.end
            }
            _ => out.push(span),
        }
    }
    Ok(Some(out))
}

pub(crate) fn read<T: Text>(side: &mut T, range: Range<u64>, into: &mut Vec<u8>) -> Result<()> {
    into.clear();
    while (into.len() as u64) < range.end - range.start {
        let part = side.after(range.start + into.len() as u64, range.end)?;
        if part.is_empty() {
            return Err(crate::bad("a file ended too early"));
        }
        into.extend_from_slice(part)
    }
    Ok(())
}
/// Where in `hay` the `lines` are, if that is one place only. Failing that, where rows
/// with the same first fields are.
fn find(
    hay: &[u8],
    lines: &[u8],
    comma: Option<u8>,
    shared: Option<&Shared>,
    first: bool,
) -> Option<usize> {
    let starts = || {
        let rest = memchr::memchr_iter(b'\n', hay).map(|n| n + 1);
        first.then_some(0).into_iter().chain(rest)
    };
    let mut equal = starts().filter(|&at| hay[at..].starts_with(lines));
    if let Some(at) = equal.next() {
        return equal.next().is_none().then_some(at);
    }
    // First fields tell rows apart only if every one differs from the others.
    let comma = comma?;
    let (was, now) = shared.map_or((0, 0), |s| s.places[0]);
    let field = |line, n| fields(content(line), comma).nth(n).unwrap_or_default();
    let keys: Vec<&[u8]> = lines
        .split_inclusive(|&b| b == b'\n')
        .map(|l| field(l, was))
        .collect();
    let apart = (0..keys.len()).all(|i| !keys[i].is_empty() && !keys[..i].contains(&keys[i]));
    if keys.len() < 3 || !apart {
        return None;
    }
    let mut alike = starts().filter(|&at| {
        let mut rows = hay[at..].split_inclusive(|&b| b == b'\n');
        keys.iter().all(|k| {
            rows.next()
                .is_some_and(|row| row.ends_with(b"\n") && field(row, now) == *k)
        })
    });
    let at = alike.next()?;
    alike.next().is_none().then_some(at)
}
/// Hashes of the values of some rows, column by column in the same order for both versions.
pub(crate) struct Values {
    width: usize,
    hashes: Vec<u64>,
    /// Rows that do not have a value for every column. They are like no other row.
    broken: Vec<bool>,
}
impl Values {
    pub fn new(width: usize) -> Self {
        Self {
            width,
            hashes: Vec::new(),
            broken: Vec::new(),
        }
    }
    /// Take the values of the next row, or None if it has other columns.
    pub fn push(&mut self, row: Option<impl Iterator<Item = u64>>) {
        self.broken.push(row.is_none());
        self.hashes.extend(row.into_iter().flatten());
        self.hashes.resize(self.broken.len() * self.width, 0)
    }
    fn row(&self, n: usize) -> &[u64] {
        &self.hashes[n * self.width..][..self.width]
    }
}
/// Where among the rows of `now` those of `was` start, told by the columns that did not
/// change. That is the place where the most columns agree in each of the first rows. They
/// have to be half of all columns, and most rows after the first ones have to agree in them
/// as well. If several places are as good, only the `expected` one is taken.
pub(crate) fn resume(was: &Values, now: &Values, expected: Option<usize>) -> Option<usize> {
    const FIRST: usize = 8;
    let (rows, all) = (was.broken.len(), now.broken.len());
    let first = rows.min(FIRST);
    if first < 3 || all < first || was.broken[..first].contains(&true) {
        return None;
    }
    let agrees = |at: usize, column: usize| {
        (0..first).all(|n| was.row(n)[column] == now.row(at + n)[column])
    };
    let count = |at: usize| match now.broken[at..at + first].contains(&true) {
        true => 0,
        false => (0..was.width).filter(|&c| agrees(at, c)).count(),
    };
    let (mut best, mut place, mut single) = (0, 0, false);
    for at in 0..=all - first {
        let n = count(at);
        if n > best {
            (best, place, single) = (n, at, true)
        } else if n == best {
            single = false
        }
    }
    if best == 0 || best * 2 < was.width {
        return None;
    }
    match expected.filter(|&at| at <= all - first && count(at) == best) {
        Some(at) => place = at,
        None if !single => return None,
        None => {}
    }
    let same: Vec<usize> = (0..was.width).filter(|&c| agrees(place, c)).collect();
    let rest = first..rows.min(all - place);
    let others = rest.len();
    let like = |n: &usize| {
        let (a, b) = (was.row(*n), now.row(place + n));
        !was.broken[*n] && !now.broken[place + n] && same.iter().all(|&c| a[c] == b[c])
    };
    (rest.filter(like).count() * 2 >= others).then_some(place)
}
/// The same for lines of text: `lines` are whole lines of the old version, and `first` says
/// whether `hay` starts with a whole line of the new one.
fn realign(
    hay: &[u8],
    lines: &[u8],
    comma: Option<u8>,
    shared: Option<&Shared>,
    first: bool,
) -> Option<usize> {
    let comma = comma?;
    let whole =
        |text| <[u8]>::split_inclusive(text, |&b| b == b'\n').filter(|l| l.ends_with(b"\n"));
    let count = whole(lines)
        .next()
        .map(|l| fields(content(l), comma).count())?;
    let (counts, width) = match shared {
        Some(shared) => (shared.counts, shared.places.len()),
        None => ((count, count), count),
    };
    let mut all: Vec<u64> = Vec::new();
    let mut take = |values: &mut Values, line: &[u8], new: bool| {
        all.clear();
        all.extend(fields(content(line), comma).map(mix));
        let sound = all.len() == if new { counts.1 } else { counts.0 };
        let place = |n: usize| match shared.map(|s| s.places[n]) {
            Some((was, now)) => all[if new { now } else { was }],
            None => all[n],
        };
        values.push(sound.then(|| (0..width).map(place)))
    };
    let (mut was, mut now) = (Values::new(width), Values::new(width));
    whole(lines).for_each(|line| take(&mut was, line, false));
    let mut at = match first {
        true => 0,
        false => hay.iter().position(|&b| b == b'\n')? + 1,
    };
    let mut starts = Vec::new();
    for line in whole(&hay[at..]) {
        starts.push(at);
        take(&mut now, line, true);
        at += line.len()
    }
    resume(&was, &now, None).map(|n| starts[n])
}
/// Cut a long range into parts that can be compared side by side. A cut is a place where
/// both versions hold the same lines, or rows with the same first fields, or rows that
/// agree in all columns but the ones that changed. It is looked
/// for where the lines of the old version should be in the new one. A cut that chance
/// puts in the wrong place makes the report longer. It cannot make it wrong, because
/// every part is compared in full. Returns what is left where no cut was found.
pub(crate) fn split<T: Text>(
    old: &mut T,
    new: &mut T,
    ((x, y), around): Job,
    comma: Option<u8>,
    shared: Option<&Shared>,
    frame: &Frame,
    mut push: impl FnMut(Job) -> Result<()>,
) -> Result<Option<Job>> {
    let (mut p, mut q) = (x.start, y.start);
    // What is before the part that comes next. After a cut it starts a line.
    let mut floor = around.floor;
    let (mut lines, mut hay) = (Vec::new(), Vec::new());
    let mut target = p + frame.stride;
    while target + frame.stride / 2 < x.end && q < y.end {
        let Seek::At(ahead) = line_end(old, target, x.end, frame)? else {
            break;
        };
        let from = target + ahead;
        // Long rows need more bytes for a few of them.
        let mut most = frame.needle as u64;
        loop {
            read(old, from..x.end.min(from + most), &mut lines)?;
            let few = lines.iter().filter(|b| **b == b'\n').nth(2).is_none();
            if !few || most >= x.end - from || most >= frame.reach / 2 {
                break;
            }
            most *= 2
        }
        // Whole lines: two at least, eight at most.
        let mut ends = lines
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .map(|(n, _)| n + 1);
        let found = match ends.nth(1) {
            None => None,
            Some(second) => {
                let more = &lines[..];
                let lines = &lines[..ends.take(6).last().unwrap_or(second)];
                // Either nothing came or went since the last cut, or it did so evenly.
                let gone = from - p;
                let even = (gone as u128 * (y.end - q) as u128 / (x.end - p) as u128) as u64;
                let mut found = None;
                for guess in [gone, even] {
                    let lo = (q + guess).saturating_sub(frame.reach).max(q).min(y.end);
                    let hi = y.end.min(q + guess + frame.reach + lines.len() as u64);
                    if found.is_none() && lo < hi {
                        read(new, lo..hi, &mut hay)?;
                        let first = lo == q && floor.is_none();
                        found = find(&hay, lines, comma, shared, first)
                            .or_else(|| realign(&hay, more, comma, shared, first))
                            .map(|n| lo + n as u64);
                    }
                }
                found
            }
        };
        match found {
            Some(to) => {
                let part = Around {
                    floor,
                    ceiling: None,
                    ..around
                };
                push(((p..from, q..to), part))?;
                (p, q) = (from, to);
                floor = None
            }
            None => return Ok(Some(((p..x.end, q..y.end), Around { floor, ..around }))),
        }
        target = from + frame.stride;
    }
    let rest = ((p..x.end, q..y.end), Around { floor, ..around });
    let (old, new) = (x.end - p, y.end - q);
    if old != 0 && new != 0 && old.abs_diff(new) > frame.most as u64 {
        return Ok(Some(rest));
    }
    push(rest)?;
    Ok(None)
}
/// Give every range in which the chunks differ to `push`, a long one in parts, from the
/// range `next` on. If the ranges are not `settled`, each comparison widens its own to whole
/// lines and tells when it cannot. Stops where a range cannot be cut, and returns what is
/// left of it, and the number of the range after it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan<T: Text>(
    old: &mut T,
    new: &mut T,
    (ranges, next, size): (&[Span], usize, u64),
    settled: bool,
    comma: Option<u8>,
    shared: Option<&Shared>,
    frame: &Frame,
    mut push: impl FnMut(Job) -> Result<()>,
) -> Result<Option<(usize, Job)>> {
    for (n, (x, y)) in ranges.iter().enumerate().skip(next) {
        let around = Around {
            floor: (!settled).then(|| n.checked_sub(1).map_or(0, |n| ranges[n].0.end)),
            ceiling: (!settled).then(|| ranges.get(n + 1).map_or(size, |next| next.0.start)),
            size,
        };
        let job = ((x.clone(), y.clone()), around);
        let long = (x.end - x.start).max(y.end - y.start);
        if long < (2 * frame.stride).min(frame.most as u64) {
            push(job)?;
            continue;
        }
        let mut frame = *frame;
        if long < 2 * frame.stride {
            frame.stride = frame.stride.min(frame.most as u64)
        }
        if let Some(rest) = split(old, new, job, comma, shared, &frame, &mut push)? {
            return Ok(Some((n + 1, rest)));
        }
    }
    Ok(None)
}

/// Bytes of a range that one worker reads.
pub(crate) struct Piece {
    bytes: Range<u64>,
    /// Where the range ends, which the last line of the piece may reach.
    end: u64,
    /// Where reading starts: at a line, or at a byte that may end one.
    from: u64,
    line: bool,
}
impl Piece {
    pub fn reach(&self) -> Range<u64> {
        self.from..self.end.min(self.bytes.end + 1)
    }
}
/// Whether a line starts where the job does.
pub(crate) fn starts(((x, _), around): &Job) -> bool {
    around.floor.is_none() || x.start == 0
}
/// Cut a range into pieces. Each has the lines that start in it.
pub(crate) fn pieces(range: &Range<u64>, line: bool, size: u64) -> impl Iterator<Item = Piece> {
    let (mut at, end) = (range.start, range.end);
    let first = at;
    std::iter::from_fn(move || {
        let start = at;
        (start < end).then(|| {
            at = end.min(start.saturating_add(size));
            Piece {
                bytes: start..at,
                end,
                from: if start == first { start } else { start - 1 },
                line: line && start == first,
            }
        })
    })
}
/// How the values of a line are found in one version.
pub(crate) struct Reading {
    comma: Option<u8>,
    /// Fields of a line, and which of them the other version has as well, in one order.
    count: usize,
    picks: Vec<usize>,
}
impl Reading {
    pub fn width(&self) -> usize {
        self.picks.len()
    }
}
/// How to read the lines of both versions. Without names, columns go by their place.
pub(crate) fn reading<T: Text>(
    old: &mut T,
    new: &mut T,
    job: &Job,
    (comma, shared): (Option<u8>, Option<&Shared>),
    frame: &Frame,
) -> Result<(Reading, Reading)> {
    let of = |count, picks| Reading {
        comma,
        count,
        picks,
    };
    if let Some(shared) = shared {
        let picks = shared.places.iter().copied();
        let (a, b): (Vec<_>, Vec<_>) = picks.unzip();
        return Ok((of(shared.counts.0, a), of(shared.counts.1, b)));
    }
    let Some(comma) = comma else {
        return Ok((of(1, vec![0]), of(1, vec![0])));
    };
    let count = |side: &mut T, range: &Range<u64>| -> Result<usize> {
        let mut size = frame.first as u64;
        let mut bytes = Vec::new();
        loop {
            let end = range.end.min(range.start + size);
            read(side, range.start..end, &mut bytes)?;
            let mut lines = bytes.split_inclusive(|&b| b == b'\n');
            if !starts(job) {
                lines.next();
            }
            match lines.next() {
                Some(line) if line.ends_with(b"\n") => {
                    return Ok(fields(content(line), comma).count());
                }
                _ if end == range.end || size >= frame.most as u64 => return Ok(1),
                _ => size *= 2,
            }
        }
    };
    let counts = (count(old, &job.0.0)?, count(new, &job.0.1)?);
    let both: Vec<_> = (0..counts.0.min(counts.1)).collect();
    Ok((of(counts.0, both.clone()), of(counts.1, both)))
}
pub(crate) fn steps(frame: &Frame) -> guide::Steps {
    guide::Steps {
        jump: frame.most as u64 / 4,
        stride: frame.stride,
    }
}
/// Note the lines of a piece. A line with other fields than the first one is left out, and
/// so is all that follows a line too long to be a row.
pub(crate) fn note<T: Text>(
    text: &mut T,
    piece: &Piece,
    reading: &Reading,
    ask: &Ask,
    frame: &Frame,
) -> Result<Notes> {
    let mut notes = Notes::new(ask);
    let (mut all, mut row) = (Vec::new(), Vec::new());
    let mut take = |line: &[u8], at: u64| {
        all.clear();
        match reading.comma {
            Some(comma) => all.extend(fields(content(line), comma).map(mix)),
            None => all.push(mix(content(line))),
        }
        if all.len() == reading.count {
            row.clear();
            row.extend(reading.picks.iter().map(|&n| all[n]));
            notes.take(ask, at, &row)
        }
    };
    let mut at = piece.from;
    // Whether a line starts at `from`, and what was read of it before this part.
    let (mut line, mut from, mut held) = (piece.line, at, Vec::new());
    while at < piece.end && (!line || from < piece.bytes.end) {
        let part = text.after(at, piece.end)?;
        if part.is_empty() {
            break;
        }
        let mut done = 0;
        while let Some(n) = memchr::memchr(b'\n', &part[done..]) {
            let rest = &part[done..done + n + 1];
            if line && held.is_empty() {
                take(rest, from)
            } else if line {
                held.extend_from_slice(rest);
                take(&held, from);
                held.clear()
            }
            done += n + 1;
            (line, from) = (true, at + done as u64);
            if from >= piece.bytes.end {
                break;
            }
        }
        if line && from < piece.bytes.end {
            held.extend_from_slice(&part[done..]);
            if held.len() > frame.most {
                break;
            }
        }
        at += part.len() as u64
    }
    Ok(notes)
}

/// The separator of a table, and the names of its columns if its first line holds them.
/// `start` is the first two lines. The first one is taken for names only if the second
/// one shows it: none of the names is a number, and the row below them has one.
pub(crate) fn sniff(start: &[u8]) -> (Option<u8>, Vec<Vec<u8>>) {
    let mut lines = start.split_inclusive(|&b| b == b'\n');
    header(lines.next().unwrap_or_default(), lines.next())
}
/// For display and comparison, read both rows to the end of any quoted field.
pub(crate) fn sniff_records(start: &[u8]) -> (Option<u8>, Vec<Vec<u8>>) {
    let first = split_first(start);
    let rest = &start[first.len()..];
    header(first, (!rest.is_empty()).then(|| split_first(rest)))
}
fn header(first: &[u8], second: Option<&[u8]>) -> (Option<u8>, Vec<Vec<u8>>) {
    let line = content(first);
    let below = second.map(content);
    let count = |comma: u8| fields(line, comma).count() - 1;
    // The first of the most frequent, so a comma wins a tie.
    let comma = (*b",\t;|")
        .into_iter()
        .rev()
        .max_by_key(|&c| count(c))
        .filter(|&c| count(c) > 0);
    let Some(comma) = comma else {
        return (None, Vec::new());
    };
    let number = |field: &[u8]| {
        let field = String::from_utf8_lossy(field);
        field.trim().trim_matches('"').parse::<f64>().is_ok()
    };
    let names: Vec<_> = fields(line, comma).map(|f| f.to_vec()).collect();
    let named = names.iter().all(|name| !name.is_empty() && !number(name))
        && below.is_some_and(|row| {
            fields(row, comma).count() == names.len() && fields(row, comma).any(number)
        });
    (Some(comma), if named { names } else { Vec::new() })
}

/// Columns that are counted apart.
const COUNTED: usize = 4096;
/// Rows that are shown as examples where every row changed in the same way.
pub(crate) const EXAMPLES: usize = 5;

/// Two texts that differ, in at most `most` characters each that differ as well. If the
/// first ones are the same, these are the ones around the first difference.
pub(crate) fn differing(a: &[u8], b: &[u8], most: usize) -> (String, String) {
    let (x, y) = (show(a, most), show(b, most));
    if x != y {
        return (x, y);
    }
    let same = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let mut from = same.saturating_sub(16);
    // Not within a character.
    while from > 0 && same - from < 20 && a.get(from).is_some_and(|b| b & 0xc0 == 0x80) {
        from -= 1
    }
    let cut = |text: String| {
        if from == 0 {
            text
        } else {
            format!("…{text}")
        }
    };
    let (a, b) = (&a[from..], &b[from..]);
    let (x, y) = (show(a, most), show(b, most));
    if x != y {
        return (cut(x), cut(y));
    }
    // One of them holds as text what stands for a byte in the other.
    (cut(write(a, most, true)), cut(write(b, most, true)))
}
/// Whether a text has more characters than these.
pub(crate) fn longer(bytes: &[u8], most: usize) -> bool {
    let count =
        |chunk: std::str::Utf8Chunk<'_>| chunk.valid().chars().count() + chunk.invalid().len();
    bytes.len() > most && bytes.utf8_chunks().map(count).sum::<usize>() > most
}
/// What differs in one file: every row counted, and those kept that were asked for.
#[derive(Default)]
pub(crate) struct Tally {
    pub added: u64,
    pub removed: u64,
    pub changed: u64,
    /// Changed rows by column of the new version, for rows that have its columns.
    columns: Vec<u64>,
    /// Changed rows that do not have the columns of the table.
    reshaped: u64,
    /// Changed rows of which only the line break differs. A table does not show them.
    endings: u64,
    /// Bytes of all these rows in the old and in the new version.
    pub bytes: (u64, u64),
    /// Whether these are all rows of both versions, except for the names of the columns.
    pub all: bool,
    /// Whether one of these rows of the old and of the new version has no line break.
    open: (bool, bool),
    pub found: Found,
}
impl Tally {
    pub fn take(&mut self, row: Row<'_>, form: &Form, pick: &Pick) {
        self.bytes.0 += row.old.end - row.old.start;
        self.bytes.1 += row.new.end - row.new.start;
        let net = self.added as i64 - self.removed as i64;
        let open = |line: &[u8]| !line.is_empty() && !line.ends_with(b"\n");
        self.open.0 |= open(row.was);
        self.open.1 |= open(row.now);
        let (mark, picked) = match (row.was.is_empty(), row.now.is_empty()) {
            (false, true) => {
                self.removed += 1;
                (Mark::Removed, pick.takes(Mark::Removed, |_| false))
            }
            (true, _) => {
                self.added += 1;
                (Mark::Added, pick.takes(Mark::Added, |_| false))
            }
            (false, false) => {
                self.changed += 1;
                (Mark::Changed, self.compare(row.was, row.now, form, pick))
            }
        };
        if picked {
            let entry = Entry {
                n: self.rows(),
                mark,
                old: row.old,
                new: row.new,
                net,
            };
            self.found.take(pick, entry)
        }
    }
    /// Count the columns in which a row changed. Tells whether the row is to be listed.
    fn compare(&mut self, was: &[u8], now: &[u8], form: &Form, pick: &Pick) -> bool {
        let rows = (
            form.split(was, form.counts.0),
            form.split(now, form.counts.1),
        );
        let mark = Mark::Changed;
        let (Some(was), Some(now)) = rows else {
            if form.shared.is_none() && content(was) == content(now) {
                self.endings += 1;
                return pick.endings && pick.takes(mark, |_| false);
            }
            self.reshaped += u64::from(!form.whole);
            return pick.takes(mark, |_| false);
        };
        let mut differs = false;
        let mut late = false;
        for (_, j) in form.places.iter().filter(|&&(i, j)| was[i] != now[j]) {
            // All later columns share a count, which a row raises once.
            let count = (*j).min(COUNTED);
            if self.columns.len() <= count {
                self.columns.resize(count + 1, 0)
            }
            self.columns[count] += u64::from(!late);
            late |= count == COUNTED;
            differs = true
        }
        if !differs {
            self.endings += 1;
            return pick.endings && pick.takes(mark, |_| false);
        }
        let place = |j: &usize| form.places.iter().find(|(_, new)| new == j);
        pick.takes(mark, |j| place(j).is_some_and(|&(i, j)| was[i] != now[j]))
    }
    /// Append what was found in the next part of the file.
    pub fn join(&mut self, part: Tally, pick: &Pick, kept: &mut Kept) -> Result<()> {
        let net = self.added as i64 - self.removed as i64;
        kept.join(part.found, pick, self.rows(), net)?;
        self.added += part.added;
        self.removed += part.removed;
        self.changed += part.changed;
        self.reshaped += part.reshaped;
        self.endings += part.endings;
        self.bytes.0 += part.bytes.0;
        self.bytes.1 += part.bytes.1;
        self.open.0 |= part.open.0;
        self.open.1 |= part.open.1;
        if self.columns.len() < part.columns.len() {
            self.columns.resize(part.columns.len(), 0)
        }
        for (all, n) in self.columns.iter_mut().zip(part.columns) {
            *all += n
        }
        Ok(())
    }
    pub fn rows(&self) -> u64 {
        self.added + self.removed + self.changed
    }
    fn throughout(&self) -> bool {
        self.all && self.added + self.removed == 0 && throughout(&self.columns, self.changed)
    }
}
/// Whether each column that changed did so in every one of the changed rows, and there are
/// more of those than examples.
pub(crate) fn throughout(columns: &[u64], changed: u64) -> bool {
    changed > EXAMPLES as u64
        && columns.len() <= COUNTED
        && columns.iter().any(|&n| n != 0)
        && columns.iter().all(|&n| n == 0 || n == changed)
}
/// That these columns changed in all rows. `name` gives a name or a number.
pub(crate) fn everywhere(columns: &[u64], rows: u64, name: impl Fn(usize) -> String) -> String {
    let changed: Vec<usize> = (0..columns.len()).filter(|&n| columns[n] != 0).collect();
    let mut names: Vec<String> = changed.iter().take(8).map(|&n| name(n)).collect();
    if changed.len() > 8 {
        names.push(format!("{} more", group(changed.len() as u64 - 8)))
    }
    let s = if changed.len() == 1 { "" } else { "s" };
    format!(
        "column{s} {} changed in all {} rows",
        names.join(", "),
        group(rows)
    )
}
/// How many rows changed in each column, the most frequent first.
pub(crate) fn frequent(columns: &[u64], name: impl Fn(usize) -> String) -> Vec<String> {
    let mut found: Vec<_> = columns
        .iter()
        .enumerate()
        .filter(|(_, count)| **count != 0)
        .collect();
    found.sort_by_key(|&(n, count)| (std::cmp::Reverse(*count), n));
    let mut parts: Vec<String> = found
        .iter()
        .take(8)
        .map(|&(n, count)| format!("{} ({})", name(n), group(*count)))
        .collect();
    if found.len() > 8 {
        parts.push(format!("{} more columns", group(found.len() as u64 - 8)))
    }
    parts
}
/// The columns that changed and how often only the line break changed.
pub(crate) fn changed_in(
    columns: &[u64],
    name: impl Fn(usize) -> String,
    endings: u64,
) -> Option<String> {
    let mut parts = frequent(columns, name);
    if endings != 0 {
        parts.push(format!("the line break only ({})", group(endings)))
    }
    (!parts.is_empty()).then(|| format!("changed in: {}", parts.join(", ")))
}
/// Changes of the line break that would be listed with --full.
pub(crate) fn silent(opts: &DiffOptions, endings: u64) -> u64 {
    match opts.changed_in.is_empty() && opts.only.is_none_or(|m| m == Mark::Changed) {
        true if !(opts.json || opts.full) => endings,
        _ => 0,
    }
}
/// A note if just one version ends without a line break.
pub(crate) fn last_line(open: (bool, bool)) -> Option<String> {
    let last = match open {
        (true, false) => "old",
        (false, true) => "new",
        _ => return None,
    };
    Some(format!(
        "the last line of the {last} version has no line break"
    ))
}
/// The names of columns, as many as fit a line. None if there are none.
pub(crate) fn listed<'a>(names: impl Iterator<Item = &'a [u8]>) -> Option<String> {
    let mut list = Vec::new();
    let mut more = 0;
    for name in names {
        if list.len() < 12 {
            list.push(show(name, VALUE))
        } else {
            more += 1
        }
    }
    if more != 0 {
        list.push(format!("and {} more", group(more)))
    }
    (!list.is_empty()).then(|| list.join(", "))
}

/// The columns that only one version has.
pub(crate) fn came_and_went(added: Option<String>, removed: Option<String>) -> String {
    let told = |names: Option<String>, what| names.map(|names| format!("{names} {what}"));
    match (told(added, "added"), told(removed, "removed")) {
        (Some(a), Some(b)) => format!("; columns: {a}; {b}"),
        (Some(one), None) | (None, Some(one)) => format!("; columns: {one}"),
        _ => String::new(),
    }
}
/// A number with its thousands apart.
pub(crate) fn group(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',')
        }
        out.push(c)
    }
    out
}
/// Text for a terminal: at most `most` characters, none of which moves the cursor, turns
/// the order of others around or hides. Bytes that are no UTF-8 are written like `\xe9`.
pub(crate) fn show(bytes: &[u8], most: usize) -> String {
    write(bytes, most, false)
}
/// The same without a limit, and so that other bytes always give another text.
pub(crate) fn spelled(bytes: &[u8]) -> String {
    write(bytes, usize::MAX, true)
}
fn write(bytes: &[u8], most: usize, strict: bool) -> String {
    // A character takes at most four bytes. One more than is shown tells that there is more.
    let bytes = &bytes[..bytes.len().min(most.saturating_add(1).saturating_mul(4))];
    let characters = bytes.utf8_chunks().flat_map(|chunk| {
        let valid = chunk.valid().chars().map(Ok);
        valid.chain(chunk.invalid().iter().map(|&b| Err(b)))
    });
    let mut out = String::new();
    for (n, c) in characters.enumerate() {
        if n == most {
            out.push('…');
            break;
        }
        match c {
            Err(b) => out.push_str(&format!("\\x{b:02x}")),
            Ok('\\') if strict => out.push_str("\\\\"),
            Ok('\t') => out.push_str("\\t"),
            Ok('\r') => out.push_str("\\r"),
            Ok('\n') => out.push_str("\\n"),
            Ok(c) if c.is_control() || unseen(c) => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            Ok(c) => out.push(c),
        }
    }
    out
}
/// Characters that take no place of their own, or change that of others.
fn unseen(c: char) -> bool {
    matches!(c,
        '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{61c}' | '\u{feff}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{2069}')
}

/// Where the fields of a line are.
type Places = Vec<Range<usize>>;
/// The rows of a tally, read again from both versions.
struct Lines<'a, T> {
    old: &'a mut T,
    new: &'a mut T,
    form: &'a Form,
    entries: &'a [Entry],
    /// Line breaks before each row in the new version, if they were counted.
    counts: Option<&'a [u64]>,
    columns: &'a [Column],
    /// The columns that are shown, by their places in the old and in the new version.
    order: (Vec<usize>, Vec<usize>),
    /// Whether the rows are changes, and not just lines of one file.
    changes: bool,
    kept: show::Kept,
    /// The row that was loaded, and where its fields are if they are the columns.
    row: Both,
    mark: Mark,
    fields: Option<(Places, Places)>,
}
impl<'a, T: Text> Lines<'a, T> {
    /// `counts` are the line breaks before each entry.
    fn new(
        (old, new): (&'a mut T, &'a mut T),
        form: &'a Form,
        columns: &'a [Column],
        (entries, counts): (&'a [Entry], Option<&'a [u64]>),
    ) -> Self {
        Self {
            old,
            new,
            form,
            entries,
            counts,
            columns,
            order: (show::order(columns, false), show::order(columns, true)),
            changes: true,
            kept: show::Kept::default(),
            row: Both::default(),
            mark: Mark::Changed,
            fields: None,
        }
    }
    fn fields(&self, line: &[u8], count: usize) -> Option<Places> {
        // A side without a row has no fields, and lacks none.
        if line.is_empty() {
            return Some(Vec::new());
        }
        let mut at = 0;
        let place = |field: &[u8]| {
            let start = at;
            at += field.len() + 1;
            start..start + field.len()
        };
        let all = self.form.split(line, count)?;
        Some(all.into_iter().map(place).collect())
    }
    /// A field of the old and of the new row, as far as they have the column.
    fn pair(&self, column: usize) -> (Option<&[u8]>, Option<&[u8]>) {
        let Some((was, now)) = &self.fields else {
            return (None, None);
        };
        let at = self.columns[column];
        let get = |line: &'_ [u8], all: &[Range<usize>], n: Option<usize>| {
            n.and_then(|n| all.get(n))
                .cloned()
                .filter(|r| r.end <= line.len())
        };
        (
            get(&self.row.0, was, at.old).map(|r| &self.row.0[r]),
            get(&self.row.1, now, at.new).map(|r| &self.row.1[r]),
        )
    }
}
/// A cell for two texts that differ.
fn changed(was: &[u8], now: &[u8], most: usize) -> Shown {
    let (a, b) = differing(was, now, most);
    // Blanks at an end are seen only next to something else.
    let cell = match was.trim_ascii() == now.trim_ascii() {
        true => Cell::Changed(format!("\"{a}\""), format!("\"{b}\"")),
        false => Cell::Changed(a, b),
    };
    (cell, longer(was, most) || longer(now, most))
}
fn value(text: &[u8], most: usize) -> Shown {
    (Cell::Value(show(text, most)), longer(text, most))
}
impl<T: Text> Table for Lines<'_, T> {
    fn columns(&self) -> &[Column] {
        self.columns
    }
    fn name(&self, column: usize, most: usize) -> String {
        let column = &self.columns[column];
        match self.form.name(column) {
            Some(name) => show(name, most),
            None => (column.new.or(column.old).unwrap_or(0) + 1).to_string(),
        }
    }
    fn rows(&self) -> usize {
        self.entries.len()
    }
    fn number(&self, row: usize) -> Option<u64> {
        self.changes.then(|| self.entries[row].n)
    }
    fn place(&self, row: usize) -> String {
        let entry = &self.entries[row];
        let removed = entry.mark == Mark::Removed;
        // A removed row is numbered as the old version had it.
        let line = match self.places(row) {
            (Some(old), _) if removed => old,
            (_, Some(new)) => new,
            _ if removed => entry.old.start,
            _ => entry.new.start,
        };
        group(line)
    }
    fn places(&self, row: usize) -> (Option<u64>, Option<u64>) {
        let entry = &self.entries[row];
        let line = self.counts.map(|counts| counts[row] + 1);
        (
            line.filter(|_| entry.mark != Mark::Added)
                .map(|line| line.wrapping_add_signed(-entry.net)),
            line.filter(|_| entry.mark != Mark::Removed),
        )
    }
    fn load(&mut self, row: usize) -> Result<Mark> {
        let entry = &self.entries[row];
        let (old, new) = (&mut *self.old, &mut *self.new);
        self.row = self.kept.get(row, |was, now| {
            read(old, entry.old.clone(), was)?;
            read(new, entry.new.clone(), now)
        })?;
        self.mark = entry.mark;
        self.fields = match self.form.whole {
            true => None,
            false => self
                .fields(&self.row.0, self.form.counts.0)
                .zip(self.fields(&self.row.1, self.form.counts.1)),
        };
        Ok(self.mark)
    }
    fn aligned(&self) -> bool {
        self.fields.is_some()
    }
    fn whole(&self, most: usize) -> Shown {
        let (was, now) = (content(&self.row.0), content(&self.row.1));
        match self.mark {
            Mark::Changed if was != now => changed(was, now, most),
            Mark::Removed => value(was, most),
            _ => value(now, most),
        }
    }
    fn differs(&self, column: usize) -> bool {
        matches!(self.pair(column), (Some(was), Some(now)) if was != now)
    }
    fn cell(&mut self, column: usize, most: usize) -> Result<Option<Shown>> {
        Ok(match self.pair(column) {
            (Some(was), Some(now)) if was != now => Some(changed(was, now, most)),
            (was, now) => now.or(was).map(|field| value(field, most)),
        })
    }
    fn values(&mut self, new: bool, each: &mut dyn FnMut(Held<'_>)) -> Result<()> {
        let line = content(if new { &self.row.1 } else { &self.row.0 });
        let mut push = |field: &[u8]| each(Held::Text(field));
        match (&self.fields, self.form.comma) {
            (Some((was, now)), _) => {
                let (all, order) = match new {
                    true => (now, &self.order.1),
                    false => (was, &self.order.0),
                };
                order.iter().for_each(|&n| push(&line[all[n].clone()]))
            }
            (None, Some(comma)) if !self.form.whole => fields(line, comma).for_each(push),
            _ => push(line),
        }
        Ok(())
    }
    fn endings(&self) -> Option<(&[u8], &[u8])> {
        let end = |line: &'_ [u8]| content(line).len();
        let (was, now) = (&self.row.0, &self.row.1);
        let ends = (&was[end(was)..], &now[end(now)..]);
        (self.mark == Mark::Changed && ends.0 != ends.1).then_some(ends)
    }
}
/// Lines of one file as a table, and how many lines come before each of them. The first text
/// is not read.
pub(crate) fn page<'a, T: Text>(
    (old, new): (&'a mut T, &'a mut T),
    form: &'a Form,
    columns: &'a [Column],
    (entries, counts): (&'a [Entry], &'a [u64]),
) -> impl Table + 'a {
    Lines {
        changes: false,
        ..Lines::new((old, new), form, columns, (entries, Some(counts)))
    }
}
type Breaks<'a> = dyn Fn(u64, &[u64]) -> Result<Vec<u64>> + 'a;
/// Listed rows with no more bytes than this between them are read together.
const NEAR: u64 = 64 << 10;
/// How the rows that are listed are read again.
pub(crate) struct Again<'a, T> {
    pub limits: (usize, usize),
    /// Other views of the old and the new version.
    pub open: &'a (dyn Fn() -> Result<(T, T)> + Sync),
    /// Memory for reading these stretches of bytes, old and new.
    pub cost: &'a dyn Fn(&Span) -> usize,
    /// Line breaks of the new version between a place and each of others that ascend.
    pub breaks: &'a Breaks<'a>,
    /// Up to where line breaks are counted.
    pub most: u64,
}
/// Say what changed in one file.
pub(crate) fn print<T: Text>(
    report: &mut Report<'_>,
    again: &Again<'_, T>,
    (tally, mut kept): (Tally, Kept),
    form: &Form,
) -> Result<()> {
    let opts = report.opts;
    let all = form.columns();
    let differ = all.iter().any(Column::differs);
    let throughout = tally.throughout();
    // A few examples do if every row of the file changed in the same columns.
    let condensed = throughout && opts.usual();
    let mut listed = Listed::new(&kept, silent(opts, tally.endings));
    let columns: Vec<(Column, About)> = match form.whole {
        // The line is the only column.
        true => vec![(
            Column {
                old: Some(0),
                new: Some(0),
                moved: false,
            },
            About::default(),
        )],
        false => all.iter().map(|c| (*c, tally.about(form, c))).collect(),
    };
    let chosen = report.choose(&columns);
    let summary = Summary {
        format: form.format(),
        compared: "rows",
        told: format!(
            "rows: {} added, {} removed, {} changed{}",
            group(tally.added),
            group(tally.removed),
            group(tally.changed),
            form.told()
        ),
        counts: Some(Counts {
            added: tally.added,
            removed: tally.removed,
            changed: tally.changed,
        }),
        rows: None,
        changed_in: tally.changed_in(form, throughout),
        notes: {
            let mut notes = tally.notes(form);
            notes.extend(form.hint().filter(|_| !opts.json));
            notes
        },
        columns,
    };
    report.begin(&summary, &chosen, (kept.matching, kept.list.len()))?;
    let columns: Vec<Column> = match form.whole {
        true => Vec::new(),
        false => chosen.iter().map(|&c| all[c]).collect(),
    };
    let last = kept.list.last.take().map_or(0, |last| last.new.start);
    let count = kept.list.len();
    let numbered = opts.json || last <= again.most || condensed;
    let label = if numbered { "line" } else { "byte" };
    let look = report.look;
    let written = report.form();
    let mut left = Left::default();
    let mut reading = kept.list.read()?;
    let mut before = (0, 0);
    // Without rows, the head of the table still says where the columns are.
    let moved = columns.iter().any(|c| c.moved);
    let mut first = differ && (tally.rows() == 0 || moved) && !opts.json && !opts.full;
    loop {
        let mut entries = reading.next(report::BATCH)?;
        if condensed {
            entries.truncate(EXAMPLES)
        }
        if entries.is_empty() && !first {
            break;
        }
        first = false;
        listed.add(&entries);
        let places: Vec<u64> = entries.iter().map(|e| e.new.start).collect();
        let mut counts = None;
        if numbered {
            let mut found = (again.breaks)(before.0, &places)?;
            found.iter_mut().for_each(|n| *n += before.1);
            if let (Some(&place), Some(&count)) = (places.last(), found.last()) {
                before = (place, count)
            }
            counts = Some(found)
        }
        let bytes = |e: &Entry| e.old.end - e.old.start + e.new.end - e.new.start;
        if !opts.json && !opts.full {
            // They may be far apart, each in chunks of its own.
            let kept =
                show::Kept::ahead(again.limits, (&entries, NEAR), bytes, again.cost, |part| {
                    let (mut old, mut new) = (again.open)()?;
                    let row = |entry: &Entry| {
                        let mut row = (Vec::new(), Vec::new());
                        read(&mut old, entry.old.clone(), &mut row.0)?;
                        read(&mut new, entry.new.clone(), &mut row.1)?;
                        Ok(row)
                    };
                    part.iter().map(row).collect()
                })?;
            let (mut old, mut new) = (again.open)()?;
            let mut table = Lines::new(
                (&mut old, &mut new),
                form,
                &columns,
                (&entries, counts.as_deref()),
            );
            table.kept = kept;
            let some = show::print(&mut table, label, &look, report.out)?;
            left.values += some.values;
            left.columns = left.columns.max(some.columns)
        } else {
            let hull = |part: &Range<usize>| {
                let (a, b) = (&entries[part.start], &entries[part.end - 1]);
                (a.old.start..b.old.end, a.new.start..b.new.end)
            };
            crate::parallel::ordered(
                again.limits,
                |part: &Range<usize>| {
                    let size: u64 = entries[part.clone()].iter().map(bytes).sum();
                    (again.cost)(&hull(part)) + 4 * size as usize
                },
                |part| {
                    let (mut old, mut new) = (again.open)()?;
                    let some = (
                        &entries[part.clone()],
                        counts.as_ref().map(|all| &all[part]),
                    );
                    let mut table = Lines::new((&mut old, &mut new), form, &columns, some);
                    report::write(&mut table, label, (written, &look))
                },
                |rows| report::put(report.out, rows),
                |push| {
                    let jobs = report::jobs(entries.len(), |n| bytes(&entries[n]));
                    jobs.into_iter().try_for_each(push)
                },
            )?
        }
        if condensed {
            break;
        }
    }
    listed.more += count - listed.shown;
    listed.condensed = condensed;
    report.finish(tally.rows(), listed, left)
}
impl Tally {
    fn about(&self, form: &Form, column: &Column) -> About {
        let both = column.old.is_some() && column.new.is_some();
        About {
            name: form.name(column).map(|name| show(name, usize::MAX)),
            old_name: None,
            types: (None, None),
            within: None,
            largest: None,
            // Columns that are far to the right are not counted each.
            changed: column
                .new
                .filter(|&n| both && n < COUNTED)
                .map(|n| self.columns.get(n).copied().unwrap_or(0)),
        }
    }
    fn changed_in(&self, form: &Form, throughout: bool) -> Option<String> {
        let names = &form.names.1;
        let name = |n: usize| match names.get(n) {
            _ if n >= COUNTED => "later columns".into(),
            Some(name) => show(name, VALUE),
            None if throughout => group(n as u64 + 1),
            None => format!("column {}", n + 1),
        };
        if throughout {
            return Some(everywhere(&self.columns, self.changed, name));
        }
        changed_in(&self.columns, name, self.endings)
    }
    /// What else is to be said.
    fn notes(&self, form: &Form) -> Vec<String> {
        let mut notes = Vec::new();
        let (was, names) = &form.names;
        if was != names {
            let list = |from: &Names, other: &Names| {
                let other: BTreeSet<_> = other.iter().collect();
                let only = from.iter().filter(|name| !other.contains(name));
                listed(only.map(|name| name.as_slice()))
            };
            let (added, removed) = (list(names, was), list(was, names));
            let alike = added.is_none() && removed.is_none();
            if form.whole {
                let why = match form.quote {
                    true => "a quote is open where a line ends",
                    false => "the column names in line 1 differ",
                };
                notes.push(format!("{why}, so whole lines were compared"))
            } else if !alike {
                // That the first line holds names is a guess, and the reader should know.
                notes.push(
                    "line 1 was taken as the column names; values in columns that came or went are not compared"
                        .into(),
                )
            }
            if form.shared.is_some() && self.rows() == 0 {
                let other = if alike { "" } else { "other " };
                notes.push(format!("all {other}values are unchanged"))
            }
        }
        match self.reshaped {
            0 => {}
            1 => notes
                .push("1 changed row does not have these columns and is shown as a line".into()),
            n => notes.push(format!(
                "{} changed rows do not have these columns and are shown as lines",
                group(n)
            )),
        }
        notes.extend(last_line(self.open));
        notes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::id;

    /// A version in memory, cut into pieces at the given places.
    struct Mem {
        bytes: Vec<u8>,
        cuts: Vec<usize>,
        ids: Vec<Id>,
    }
    impl Mem {
        fn new(bytes: &[u8], cut: impl Fn(&[u8], usize) -> bool) -> Self {
            let mut cuts = vec![0];
            for at in 1..bytes.len() {
                if cut(bytes, at) {
                    cuts.push(at)
                }
            }
            cuts.push(bytes.len());
            cuts.dedup();
            let ids = cuts
                .windows(2)
                .map(|w| id(b'B', &bytes[w[0]..w[1]]))
                .collect();
            Self {
                bytes: bytes.to_vec(),
                cuts,
                ids,
            }
        }
        fn index(&self, at: u64) -> usize {
            self.cuts.partition_point(|&c| c as u64 <= at) - 1
        }
    }
    impl Text for Mem {
        fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
            let stop = self.cuts[self.index(at) + 1].min(end as usize);
            Ok(&self.bytes[at as usize..stop])
        }
        fn before(&mut self, at: u64, begin: u64) -> Result<&[u8]> {
            let from = self.cuts[self.index(at - 1)].max(begin as usize);
            Ok(&self.bytes[from..at as usize])
        }
        fn piece(&self, at: u64) -> (Id, u64, u64) {
            let n = self.index(at);
            (
                self.ids[n],
                at - self.cuts[n] as u64,
                self.cuts[n + 1] as u64 - at,
            )
        }
    }
    /// Pieces of a fixed length, which an insertion shifts.
    fn blocks(_: &[u8], at: usize) -> bool {
        at.is_multiple_of(37)
    }

    #[test]
    fn a_change_inside_a_record_is_found_at_every_chunk_boundary() {
        // The changed line closes one field and opens another. It has an even
        // number of quotes and looks like a complete row on its own.
        let before = "id,note,n,other\n1,\"a\"\"b\nold\",";
        let after = ",\"new\nlast\"\n2,x,7,y\n";
        for (was, now) in [("5", "6"), ("", "5"), ("5", "")] {
            let a = format!("{before}{was}{after}");
            let b = format!("{before}{now}{after}");
            let sizes = (a.len() as u64, b.len() as u64);
            let start = before.len() as u64;
            let x = start..start + was.len() as u64;
            let y = start..start + now.len() as u64;
            for width in 1..=a.len() {
                let cut = |_: &[u8], at: usize| at.is_multiple_of(width);
                let mut old = Mem::new(a.as_bytes(), cut);
                let mut new = Mem::new(b.as_bytes(), cut);
                let spans = [(x.clone(), y.clone())];
                assert!(
                    multiline(&mut old, &mut new, sizes, &spans).unwrap(),
                    "{width}"
                );
            }
        }
    }
    /// Pieces that end where the content says, so they survive an insertion.
    fn content_cut(bytes: &[u8], at: usize) -> bool {
        at >= 3 && mix(&bytes[at - 3..at]).is_multiple_of(29)
    }
    const SMALL: Frame = Frame {
        first: 64,
        near: 128,
        most: 1024,
        lines: 24,
        stride: 600,
        needle: 80,
        reach: 300,
    };

    /// Pieces of a few lines each, as chunks are next to rows.
    fn wide_cut(bytes: &[u8], at: usize) -> bool {
        at >= 3 && mix(&bytes[at - 3..at]).is_multiple_of(211)
    }
    type Cut = fn(&[u8], usize) -> bool;
    type Found = Vec<(Range<u64>, Range<u64>)>;
    /// The contract: what lies between the rows is equal, and every row is whole lines.
    fn check(old: &[u8], new: &[u8], found: &Found) {
        let (mut p, mut q) = (0, 0);
        let lines = |bytes: &[u8], r: &Range<u64>| {
            let (start, end) = (r.start as usize, r.end as usize);
            // Where a side has no row, the place may be the end of a file that has no
            // line break there.
            let nothing = start == end && end == bytes.len();
            assert!(
                start == 0 || nothing || bytes[start - 1] == b'\n',
                "starts within a line"
            );
            assert!(
                end == bytes.len() || end == start || bytes[end - 1] == b'\n',
                "ends within a line"
            );
            assert!(bytes[start..end].iter().filter(|&&b| b == b'\n').count() <= 1);
        };
        for (x, y) in found {
            assert!(x.start >= p && y.start >= q, "out of order");
            assert!(
                old[p as usize..x.start as usize] == new[q as usize..y.start as usize],
                "a difference was left out before {x:?} {y:?}"
            );
            lines(old, x);
            lines(new, y);
            assert!(!x.is_empty() || !y.is_empty());
            (p, q) = (x.end, y.end);
        }
        assert!(
            old[p as usize..] == new[q as usize..],
            "a difference was left out at the end"
        );
    }
    /// Cut a range where that is easy, and what is left by looking at all of it.
    fn cuts(a: &mut Mem, b: &mut Mem, job: Job, comma: Option<u8>, frame: &Frame) -> Vec<Job> {
        let mut jobs = Vec::new();
        let rest = split(a, b, job, comma, None, frame, |job| {
            jobs.push(job);
            Ok(())
        });
        if let Some(rest) = rest.unwrap() {
            let (cuts, _) = search(a, b, &rest, (comma, None), frame).unwrap();
            jobs.extend(guided(rest, cuts))
        }
        jobs
    }
    /// Run the jobs one after another. None if a line reached from one into the next.
    fn run(a: &mut Mem, b: &mut Mem, jobs: Vec<Job>, frame: &Frame) -> Option<Option<Found>> {
        let mut found = Found::new();
        let mut stuck = false;
        for job in jobs {
            let (old, new) = (a.bytes.clone(), b.bytes.clone());
            let end = walk(
                a,
                b,
                job,
                Some(b','),
                None,
                (frame, &[], &Spare::default()),
                &mut |row| {
                    assert_eq!(row.was, &old[row.old.start as usize..row.old.end as usize]);
                    assert_eq!(row.now, &new[row.new.start as usize..row.new.end as usize]);
                    found.push((row.old, row.new))
                },
            )
            .unwrap();
            match end {
                Walk::Done => {}
                Walk::NotText => return Some(None),
                Walk::Stuck => stuck = true,
                Walk::Open | Walk::Lost(..) => unreachable!("only rows compared by name"),
            }
        }
        (!stuck).then_some(Some(found))
    }
    /// Compare two versions as one range of whole lines, or cut into parts.
    fn compare(old: &[u8], new: &[u8], cut: Cut, frame: &Frame, parts: bool) -> Option<Found> {
        let (mut a, mut b) = (Mem::new(old, cut), Mem::new(new, cut));
        let size = old.len() as u64;
        let span = (0..size, 0..new.len() as u64);
        let whole = Around {
            floor: None,
            ceiling: None,
            size,
        };
        let mut jobs = vec![(span.clone(), whole)];
        if parts {
            jobs = cuts(&mut a, &mut b, (span, whole), Some(b','), frame);
            // The parts follow each other and cover both versions.
            let ends = jobs.iter().fold((0, 0), |at, ((x, y), around)| {
                assert_eq!((x.start, y.start), at);
                assert_eq!(*around, whole);
                (x.end, y.end)
            });
            assert_eq!(ends, (size, new.len() as u64));
        }
        let found = run(&mut a, &mut b, jobs, frame).expect("whole lines cannot be stuck")?;
        check(old, new, &found);
        Some(found)
    }
    thread_local! {
        /// How often the way through the chunks took each of its two routes.
        static ROUTES: std::cell::Cell<[u32; 2]> = const { std::cell::Cell::new([0; 2]) };
    }
    /// Compare two versions the way a repository does: where the pieces differ, each
    /// range on its own, and all of them widened beforehand if that fails.
    fn route(old: &[u8], new: &[u8], cut: Cut, frame: &Frame) -> Option<Found> {
        let (mut a, mut b) = (Mem::new(old, cut), Mem::new(new, cut));
        let items = |m: &Mem| -> Vec<(Id, usize)> {
            let lengths = m.cuts.windows(2).map(|w| w[1] - w[0]);
            m.ids.iter().copied().zip(lengths).collect()
        };
        let size = old.len() as u64;
        let ranges: Vec<Span> = crate::diff::gaps(&items(&a), &items(&b))
            .into_iter()
            .map(|(x, y)| {
                let at = |m: &Mem, n: usize| m.cuts[n] as u64;
                (
                    at(&a, x.start)..at(&a, x.end),
                    at(&b, y.start)..at(&b, y.end),
                )
            })
            .collect();
        for settled in [false, true] {
            let ranges = match settled {
                true => settle(&mut a, &ranges, size, frame).unwrap()?,
                false => ranges.clone(),
            };
            let mut jobs = Vec::new();
            let mut next = 0;
            loop {
                let ranges = (&ranges[..], next, size);
                let mut push = |job| {
                    jobs.push(job);
                    Ok(())
                };
                let rest = plan(
                    &mut a,
                    &mut b,
                    ranges,
                    settled,
                    Some(b','),
                    None,
                    frame,
                    &mut push,
                );
                let Some((after, job)) = rest.unwrap() else {
                    break;
                };
                jobs.push(job);
                next = after
            }
            if let Some(found) = run(&mut a, &mut b, jobs, frame) {
                ROUTES.set({
                    let mut routes = ROUTES.get();
                    routes[usize::from(settled)] += 1;
                    routes
                });
                let found = found?;
                check(old, new, &found);
                return Some(found);
            }
            assert!(!settled, "ranges of whole lines cannot be stuck");
        }
        unreachable!()
    }
    fn both(old: &[u8], new: &[u8]) -> Found {
        let found = compare(old, new, content_cut, &SMALL, false).unwrap();
        let cuts: [Cut; 3] = [blocks, content_cut, wide_cut];
        for cut in cuts {
            for frame in [&SMALL, &FRAME] {
                // The smallest report is not promised, the same contract is.
                compare(old, new, cut, frame, false).unwrap();
                compare(old, new, cut, frame, true).unwrap();
                route(old, new, cut, frame).unwrap();
            }
        }
        // Neither cutting the range into parts nor going by the pieces loses a row.
        let parts = compare(old, new, content_cut, &SMALL, true).unwrap();
        assert!(parts.len() >= found.len().min(1));
        found
    }
    fn table(rows: usize) -> Vec<Vec<u8>> {
        (0..rows)
            .map(|i| format!("{i},name{},{}\n", i * 7 % 13, i * 31 % 1000).into_bytes())
            .collect()
    }

    #[test]
    fn single_edits_are_reported_as_single_rows() {
        let rows = table(400);
        let old = rows.concat();
        for at in [0, 1, 199, 398, 399] {
            let mut edit = rows.clone();
            edit.insert(at, b"9999,inserted,1\n".to_vec());
            let found = both(&old, &edit.concat());
            assert_eq!(found.len(), 1, "insert at {at}");
            assert!(found[0].0.is_empty());

            let mut edit = rows.clone();
            edit.remove(at);
            let found = both(&old, &edit.concat());
            assert_eq!(found.len(), 1, "remove at {at}");
            assert!(found[0].1.is_empty());

            let mut edit = rows.clone();
            edit[at] = format!("{at},name,changed\n").into_bytes();
            let found = both(&old, &edit.concat());
            assert_eq!(found.len(), 1, "change at {at}");
            assert!(!found[0].0.is_empty() && !found[0].1.is_empty());
        }
    }
    #[test]
    fn every_row_changed_is_paired_row_by_row() {
        let rows = table(3000);
        let wider: Vec<_> = rows
            .iter()
            .map(|r| [&r[..r.len() - 1], b",extra\n"].concat())
            .collect();
        let found = both(&rows.concat(), &wider.concat());
        assert_eq!(found.len(), 3000);
        assert!(found.iter().all(|(x, y)| !x.is_empty() && !y.is_empty()));
        // A row inserted among them does not unsettle the rows after it.
        let mut more = wider.clone();
        more.insert(1500, b"777777,new,1,extra\n".to_vec());
        let found = both(&rows.concat(), &more.concat());
        assert_eq!(found.len(), 3001);
        assert_eq!(found.iter().filter(|(x, _)| x.is_empty()).count(), 1);
    }
    #[test]
    fn ends_of_files_and_of_lines() {
        for (old, new, rows) in [
            (&b""[..], &b"a\n"[..], 1),
            (b"a\n", b"", 1),
            (b"a\n", b"a", 1),
            (b"a", b"a\n", 1),
            (b"a\nb", b"a\nb\nc", 2),
            (b"a\r\nb\r\n", b"a\nb\n", 2),
            (b"a\n\n\nb\n", b"a\n\nb\n", 1),
            (b"x\n", b"y\n", 2),
            (b"1,x\n", b"1,y\n", 1),
            (b"same\n", b"same\n", 0),
            (b"", b"", 0),
        ] {
            assert_eq!(both(old, new).len(), rows, "{old:?} to {new:?}");
        }
    }
    #[test]
    fn repeated_lines_and_long_lines() {
        // No line is unique, so only the order of the lines can align them.
        let old: Vec<u8> = (0..500)
            .flat_map(|i| if i % 3 == 0 { &b"0\n"[..] } else { b"1\n" })
            .copied()
            .collect();
        let mut new = old.clone();
        new.splice(300..300, *b"2\n");
        both(&old, &new);
        // A line longer than the largest window is not a row.
        let long = [vec![b'x'; 3000], b"\n".to_vec()].concat();
        assert!(compare(&long, b"y\n", content_cut, &SMALL, false).is_none());
        assert!(compare(b"a\0b\n", b"a\n", content_cut, &SMALL, false).is_none());
        // Lines longer than the first window make it grow.
        let wide: Vec<Vec<u8>> = (0..40)
            .map(|i| format!("{i},{}\n", "w".repeat(150)).into_bytes())
            .collect();
        let mut edit = wide.clone();
        edit[20] = format!("20,{}\n", "v".repeat(150)).into_bytes();
        assert_eq!(both(&wide.concat(), &edit.concat()).len(), 1);
    }
    #[test]
    fn generated_edits_keep_the_contract() {
        let mut x = 7u32;
        let mut next = |below: usize| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 8) as usize % below
        };
        for round in 0..300 {
            let rows = table(1 + next(600));
            let mut edit = rows.clone();
            let edits = 1 + next(12);
            for _ in 0..edits {
                let at = next(edit.len().max(1)).min(edit.len().saturating_sub(1));
                match next(7) {
                    0 => edit.insert(
                        at,
                        format!("{},added,{}\n", next(5000), next(9)).into_bytes(),
                    ),
                    1 if edit.len() > 1 => drop(edit.remove(at)),
                    2 if !edit.is_empty() => {
                        edit[at] = format!("{at},other,{}\n", next(99)).into_bytes()
                    }
                    3 if !edit.is_empty() => edit.insert(at, edit[at].clone()),
                    4 if edit.len() > 2 => {
                        let to = next(edit.len());
                        edit.swap(at, to)
                    }
                    // A block of rows moves, or a block of new ones comes in.
                    5 if edit.len() > 40 => {
                        let from = next(edit.len() - 30);
                        let block: Vec<_> = edit.drain(from..from + 30).collect();
                        let to = next(edit.len());
                        edit.splice(to..to, block);
                    }
                    6 => {
                        let block: Vec<_> = (0..next(200))
                            .map(|i| format!("b{i},{}\n", next(9)).into_bytes())
                            .collect();
                        edit.splice(at..at, block);
                    }
                    _ => {}
                }
            }
            let (mut old, mut new) = (rows.concat(), edit.concat());
            if round % 9 == 0 {
                new.pop();
            }
            if round % 11 == 0 {
                old.pop();
            }
            both(&old, &new);
        }
        // Rows longer than the pieces, changed in two places with equal pieces between.
        for round in 0..150 {
            let rows: Vec<Vec<u8>> = (0..1 + next(60))
                .map(|i| {
                    let mut row = i.to_string().into_bytes();
                    for field in 0..3 + next(6) {
                        let width = 20 + next(60);
                        let value = mix(&[i as u8, field as u8, round as u8]);
                        row.extend(format!(",{value:0>width$}").bytes());
                    }
                    row.push(b'\n');
                    row
                })
                .collect();
            let mut edit = rows.clone();
            for _ in 0..1 + next(6) {
                let at = next(edit.len());
                let last = edit[at].len() - 1;
                match next(6) {
                    0..4 => {
                        for place in [next(last), next(last)] {
                            if edit[at][place] != b',' {
                                edit[at][place] = b'x'
                            }
                        }
                    }
                    4 => {
                        let mut row = edit[at].clone();
                        row[next(last)] = b'y';
                        edit.insert(next(edit.len()), row)
                    }
                    _ if edit.len() > 1 => drop(edit.remove(at)),
                    _ => {}
                }
            }
            let (old, mut new) = (rows.concat(), edit.concat());
            if round % 7 == 0 {
                new.pop();
            }
            both(&old, &new);
        }
        // Both routes were taken: ranges on their own, and ranges widened beforehand.
        let routes = ROUTES.get();
        assert!(routes[0] > 1000 && routes[1] > 300, "{routes:?}");
    }
    #[test]
    fn long_ranges_are_cut_where_the_versions_agree() {
        let rows = table(2000);
        let old = rows.concat();
        let whole = |size: usize| Around {
            floor: None,
            ceiling: None,
            size: size as u64,
        };
        let places = |new: &[u8]| {
            let (mut a, mut b) = (Mem::new(&old, content_cut), Mem::new(new, content_cut));
            let span = (0..old.len() as u64, 0..new.len() as u64);
            let job = (span, whole(old.len()));
            let jobs = cuts(&mut a, &mut b, job, Some(b','), &SMALL);
            let parts: Vec<Span> = jobs.into_iter().map(|job| job.0).collect();
            for (x, y) in &parts[1..] {
                assert_eq!(old[x.start as usize - 1], b'\n');
                assert_eq!(new[y.start as usize - 1], b'\n');
            }
            parts
        };
        // A few edits leave most cuts where equal lines are.
        let mut edit = rows.clone();
        edit.insert(700, b"9999,inserted,1\n".to_vec());
        edit.remove(1200);
        let new = edit.concat();
        let parts = places(&new);
        assert!(parts.len() > 20, "{}", parts.len());
        for (x, y) in &parts[1..] {
            let (at, to) = (x.start as usize, y.start as usize);
            assert_eq!(old[at..at + 20], new[to..to + 20]);
        }
        assert_eq!(
            compare(&old, &new, content_cut, &SMALL, true)
                .unwrap()
                .len(),
            2
        );
        // Every row changed: the first fields still tell where a row went.
        let wider: Vec<_> = rows
            .iter()
            .map(|r| [&r[..r.len() - 1], b",extra\n"].concat())
            .collect();
        let new = wider.concat();
        assert!(places(&new).len() > 20);
        assert_eq!(
            compare(&old, &new, content_cut, &SMALL, true)
                .unwrap()
                .len(),
            2000
        );
        // So do the columns that stayed the same where first fields repeat.
        let row = |n: usize, factor: usize| {
            let price = (n * 31 % 977) * factor;
            format!("{},{},{price}\n", n / 50, n * 37 % 1009).into_bytes()
        };
        let old: Vec<_> = (0..2000).map(|n| row(n, 1)).collect();
        let mut now: Vec<_> = (0..2000).map(|n| row(n, 3)).collect();
        now.remove(1200);
        now.insert(700, b"77,5000,1\n".to_vec());
        let (old, new) = (old.concat(), now.concat());
        let (mut a, mut b) = (Mem::new(&old, content_cut), Mem::new(&new, content_cut));
        let span = (0..old.len() as u64, 0..new.len() as u64);
        let job = (span, whole(old.len()));
        let jobs = cuts(&mut a, &mut b, job, Some(b','), &SMALL);
        let parts: Vec<Span> = jobs.into_iter().map(|job| job.0).collect();
        assert!(parts.len() > 20, "{}", parts.len());
        for (x, y) in &parts[1..] {
            let day = |text: &[u8], at: u64| {
                let line = text[at as usize..].split(|&b| b == b'\n').next().unwrap();
                line.split(|&b| b == b',').nth(1).unwrap().to_vec()
            };
            assert_eq!(day(&old, x.start), day(&new, y.start));
        }
        // Lines that are all alike give no place to cut.
        let same = b"0\n".repeat(3000);
        let (mut a, mut b) = (Mem::new(&same, blocks), Mem::new(&same[2..], blocks));
        let span = (0..same.len() as u64, 0..same.len() as u64 - 2);
        let job = (span, whole(same.len()));
        assert_eq!(cuts(&mut a, &mut b, job, None, &SMALL).len(), 1);
    }
    #[test]
    fn ranges_are_widened_to_lines_and_joined() {
        let text = b"aaaa\nbbbb\ncccc\ndddd\neeee\n";
        let mut old = Mem::new(text, blocks);
        let settle = |old: &mut Mem, ranges: &[Span]| {
            settle(old, ranges, text.len() as u64, &SMALL)
                .unwrap()
                .unwrap()
        };
        // Within one line.
        assert_eq!(settle(&mut old, &[(6..8, 6..9)]), [(5..10, 5..11)]);
        // At the start and at the end of the file.
        assert_eq!(
            settle(&mut old, &[(0..1, 0..1), (24..25, 24..24)]),
            [(0..5, 0..5), (20..25, 20..24)]
        );
        // Two ranges in one line become one. Two in lines apart stay apart.
        assert_eq!(
            settle(&mut old, &[(6..7, 6..7), (8..9, 8..10)]),
            [(5..10, 5..11)]
        );
        assert_eq!(
            settle(&mut old, &[(6..7, 6..7), (16..17, 16..18)]),
            [(5..10, 5..10), (15..20, 15..21)]
        );
        // Ranges that touch are joined as well: nothing is lost by it.
        assert_eq!(
            settle(&mut old, &[(6..7, 6..7), (11..12, 11..13)]),
            [(5..15, 5..16)]
        );
        // Nothing of the old version in the range.
        assert_eq!(settle(&mut old, &[(10..10, 10..14)]), [(10..15, 10..19)]);
    }
    #[test]
    fn rows_are_compared_by_the_columns_they_share() {
        let names = |line: &str| -> Vec<Vec<u8>> {
            line.split(',')
                .map(|name| name.as_bytes().to_vec())
                .collect()
        };
        let find = |was: &str, now: &str| Shared::find(Some(b','), &names(was), &names(now));
        assert!(find("a,b", "a,b").is_none());
        assert!(find("a,b,b", "a,b").is_none() && find("a,b", "a,b,b").is_none());
        assert!(find("a,b", "c,d").is_none());
        assert!(find("a,b", "a,c").unwrap().still);
        assert!(!find("a,b", "b,a").unwrap().still && !find("a,b", "a,b,c").unwrap().still);

        let head = "id,name,amount,note";
        let rows: Vec<Vec<String>> = (0..900)
            .map(|i| {
                [i, i * 7 % 13, i * 31 % 1000, i % 3]
                    .map(|n| n.to_string())
                    .to_vec()
            })
            .collect();
        // The new header, and where its columns come from.
        type From = Option<usize>;
        let cases: [(&str, &[From]); 6] = [
            (
                "id,name,amount,note,x",
                &[Some(0), Some(1), Some(2), Some(3), None],
            ),
            (
                "x,id,name,amount,note",
                &[None, Some(0), Some(1), Some(2), Some(3)],
            ),
            ("id,amount,note", &[Some(0), Some(2), Some(3)]),
            ("name,amount,note", &[Some(1), Some(2), Some(3)]),
            ("note,name,id,amount", &[Some(3), Some(1), Some(0), Some(2)]),
            ("id,name,x,note", &[Some(0), Some(1), None, Some(3)]),
        ];
        for (now, from) in cases {
            let shared = find(head, now).unwrap();
            let line = |row: &Vec<String>| -> String {
                let field = |n: &From| n.map_or("new", |n| &row[n]);
                from.iter().map(field).collect::<Vec<_>>().join(",")
            };
            let old: Vec<String> = rows.iter().map(|row| row.join(",")).collect();
            let mut new: Vec<String> = rows.iter().map(line).collect();
            // A changed cell, a row that came, one that went, and one that lost a field.
            let mut row = rows[200].clone();
            row[1] = "\"other, quoted\"".into();
            new[200] = line(&row);
            let short = new[700].rsplit_once(',').unwrap().0.to_string();
            new[700] = short;
            new.remove(500);
            let come = ["9999", "came", "1", "2"].map(String::from).to_vec();
            new.insert(400, line(&come));
            let old = format!("{head}\n{}\n", old.join("\n"));
            let new = format!("{now}\n{}\n", new.join("\n"));
            let cuts: [Cut; 3] = [blocks, content_cut, wide_cut];
            for (cut, parts) in cuts.into_iter().flat_map(|cut| [(cut, false), (cut, true)]) {
                let mut a = Mem::new(old.as_bytes(), cut);
                let mut b = Mem::new(new.as_bytes(), cut);
                let size = old.len() as u64;
                let whole = Around {
                    floor: Some(0),
                    ceiling: Some(size),
                    size,
                };
                let job = ((0..size, 0..new.len() as u64), whole);
                let mut jobs = vec![job.clone()];
                let (comma, by) = (Some(b','), Some(&shared));
                if parts {
                    jobs.clear();
                    let rest = split(&mut a, &mut b, job, comma, by, &SMALL, |job| {
                        jobs.push(job);
                        Ok(())
                    });
                    jobs.extend(rest.unwrap());
                    // No column but the first tells rows apart alone. Together they do.
                    assert!(jobs.len() > 5, "{now}: {}", jobs.len());
                }
                let start = |all: &str| all.lines().take(2).collect::<Vec<_>>().join("\n");
                let form = Form::read(start(&old).as_bytes(), start(&new).as_bytes(), &[]);
                let pick = Pick::new(&DiffOptions::default(), None);
                let mut tally = Tally::default();
                for job in jobs {
                    let end = walk(
                        &mut a,
                        &mut b,
                        job,
                        comma,
                        by,
                        (&SMALL, &[], &Spare::default()),
                        &mut |row| tally.take(row, &form, &pick),
                    );
                    assert_eq!(end.unwrap(), Walk::Done);
                }
                let counts = (tally.added, tally.removed, tally.changed, tally.reshaped);
                // Without the column that tells rows apart, the pairs near an edit are a guess.
                if now.contains("id") {
                    // A row without a field for every name goes by its first field, which
                    // finds its partner only if that is the first column of both versions.
                    // The changed cell shows only where its column stayed.
                    let cell = u64::from(now.contains("name"));
                    let expected = match now.starts_with("id") {
                        true => (1, 1, cell + 1, 1),
                        false => (2, 2, cell, 0),
                    };
                    assert_eq!(counts, expected, "{now} in parts: {parts}");
                    let out = printed((old.as_bytes(), new.as_bytes()), tally, &form, 200, &pick);
                    let shown = out.contains("9->\"other, quoted\"");
                    assert_eq!(shown, cell == 1, "{now}: {out}");
                }
            }
        }
    }
    #[test]
    fn lines_with_open_quotes_are_not_compared_by_name() {
        let names = |line: &str| -> Vec<Vec<u8>> {
            line.split(',')
                .map(|name| name.as_bytes().to_vec())
                .collect()
        };
        let shared = Shared::find(Some(b','), &names("id,a,b"), &names("id,c,b")).unwrap();
        // The line in the middle has three fields, but it is part of one.
        let old = b"id,a,b\n1,2,\"x\n3,4,5\n6\"\n";
        let new = b"id,c,b\n1,2,\"x\n3,9,5\n6\"\n";
        let (mut a, mut b) = (Mem::new(old, blocks), Mem::new(new, blocks));
        let size = old.len() as u64;
        let whole = Around {
            floor: None,
            ceiling: None,
            size,
        };
        let job = ((0..size, 0..size), whole);
        let mut ignore = |_: Row<'_>| {};
        let by = Some(&shared);
        let end = walk(
            &mut a,
            &mut b,
            job,
            Some(b','),
            by,
            (&FRAME, &[], &Spare::default()),
            &mut ignore,
        );
        assert_eq!(end.unwrap(), Walk::Open);
        assert!(open(b"1,\"x") && !open(b"1,\"x\"\"y\"") && !open(b""));
    }
    #[test]
    fn fields_are_split_as_byte_by_byte() {
        let slow = |line: &[u8], comma: u8| {
            let (mut all, mut quoted) = (vec![Vec::new()], false);
            for &b in line {
                quoted ^= b == b'"';
                match !quoted && b == comma {
                    true => all.push(Vec::new()),
                    false => all.last_mut().unwrap().push(b),
                }
            }
            all
        };
        let mut x = 5u64;
        for n in 0..20_000 {
            let line: Vec<u8> = (0..n % 41)
                .map(|_| {
                    x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                    b",,\"a\0\x01-\x80\xac+\xff\""[(x >> 40) as usize % 12]
                })
                .collect();
            for comma in [b',', 0] {
                let fast: Vec<_> = fields(&line, comma).map(<[u8]>::to_vec).collect();
                assert_eq!(fast, slow(&line, comma), "{line:?}");
            }
        }
    }
    #[test]
    fn hashes_that_were_sorted_before_pair_the_same() {
        let mut x = 3u64;
        let mut list = |n: usize| -> Vec<u64> {
            let next = |_| {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                (((x >> 33) % 16) << 60) | ((x >> 40) % 3)
            };
            (0..n).map(next).collect()
        };
        for n in 0..2000 {
            let (head, tail) = (list(n % 4), list(n % 3));
            let side = |middle: Vec<u64>| [head.clone(), middle, tail.clone()].concat();
            let (a, b) = (side(list(n % 17)), side(list(n % 13)));
            let sort = |x: Range<usize>, y: Range<usize>| {
                let mut all: Vec<_> = x.map(|i| (a[i], false, i)).collect();
                all.extend(y.map(|j| (b[j], true, j)));
                all.sort_unstable();
                all
            };
            let plain = align(&a, &b, sort, |lines| 64 * lines + 4096);
            let seen = Hashed::all(&a, &b, 0..a.len(), 0..b.len());
            assert_eq!(pairs(&a, &b), plain);
            assert_eq!(pairs_of(&a, &b, seen), plain);
        }
    }
    /// What is said about rows whose lines are not counted.
    fn printed(
        (old, new): (&[u8], &[u8]),
        tally: Tally,
        form: &Form,
        width: usize,
        pick: &Pick,
    ) -> String {
        let mut whole = Tally::default();
        let mut kept = Kept::default();
        whole.join(tally, pick, &mut kept).unwrap();
        let again = Again {
            limits: (1, 1 << 20),
            open: &|| Ok((Mem::new(old, blocks), Mem::new(new, blocks))),
            cost: &|_| 0,
            breaks: &|_, places| Ok(vec![0; places.len()]),
            most: 0,
        };
        let limit = pick.most;
        let told = report::tests::told(limit, width, |report| {
            print(report, &again, (whole, kept), form).unwrap()
        });
        told.2
    }
    #[test]
    fn late_columns_keep_their_number_and_count_once() {
        let row = |a: &str, b: &str| format!("k{},{a},{b}\n", ",0".repeat(5000));
        let mut names = vec!["x"; 5003];
        names[5001] = "right";
        let text = |a, b| format!("{}\n{}", names.join(","), row(a, b)).into_bytes();
        let (was, now) = (text("1", "2"), text("3", "4"));
        let form = Form::read(&was, &now, &[]);
        let start = names.join(",").len() + 1;
        let one = DiffOptions {
            limit: Some(1),
            ..DiffOptions::default()
        };
        let pick = Pick::new(&one, None);
        let mut tally = Tally::default();
        for _ in 0..2 {
            let row = Row {
                old: start as u64..was.len() as u64,
                new: start as u64..now.len() as u64,
                was: &was[start..],
                now: &now[start..],
            };
            tally.take(row, &form, &pick)
        }
        let out = printed((&was, &now), tally, &form, 63, &pick);
        assert_eq!(
            out,
            "    byte  @@   x  x  x  x  x  x  x  x  x  ...  right  x\n\
             \x20 10,010  ->   k  0  0  0  0  0  0  0  0  ...  1->3   2->4\n\
             \x20 changed in: later columns (2)\n\
             \x20 change 1 of 2. Next: --changes 2\n\
             \x20 4,992 columns left out: --full\n"
        );
    }
    #[test]
    fn different_values_never_read_the_same() {
        let long = "é".repeat(100);
        let (a, b) = (format!("{long}one"), format!("{long}two"));
        for (a, b) in [
            (a.as_bytes(), b.as_bytes()),
            (b"n\xe9e", b"n\xe8e"),
            (b"n\xe9e", b"n\\xe9e"),
            (b"\xc3\xa9", b"\xc3\xa8"),
        ] {
            let (x, y) = differing(a, b, VALUE);
            assert_ne!(x, y);
            assert_eq!((y, x), differing(b, a, VALUE));
        }
        let (x, y) = differing(a.as_bytes(), b.as_bytes(), VALUE);
        assert_eq!((&*x, &*y), ("…ééééééééone", "…éééééééétwo"));
        assert_eq!(show(b"n\xe9e", 9), "n\\xe9e");
        assert_eq!(
            show("a\u{202e}b\u{2066}".as_bytes(), 9),
            "a\\u{202e}b\\u{2066}"
        );
        assert_eq!(show("a\u{200b}\tb".as_bytes(), 9), "a\\u{200b}\\tb");
        assert_eq!(
            changed(b"a", b"a ", VALUE),
            (Cell::Changed("\"a\"".into(), "\"a \"".into()), false)
        );
        assert_eq!(show("éé".as_bytes(), 1), "é…");
    }
    #[test]
    fn first_lines_tell_the_columns() {
        let form = |old: &str, new: &str| {
            let form = Form::read(old.as_bytes(), new.as_bytes(), &[]);
            let names = (form.names.0.len(), form.names.1.len());
            (names, form.counts, form.whole)
        };
        let named = "id,name\n1,a\n";
        assert_eq!(form(named, named), ((2, 2), (2, 2), false));
        // The same first line, though only one version shows that it holds names.
        assert_eq!(form("id,name\nx,a\n", named), ((2, 2), (2, 2), false));
        assert_eq!(form("ab,name\nx,a\n", named), ((0, 0), (2, 2), false));
        assert_eq!(form("1,2\n", "1,2,3\n"), ((0, 0), (2, 3), true));
        assert_eq!(form("1;2\n", "1,2\n"), ((0, 0), (1, 2), true));
        assert_eq!(form("", named), ((0, 0), (2, 2), false));
        assert_eq!(form("one\n", "two\n"), ((0, 0), (0, 0), true));
        let json = "{\"a\":1,\"b\":2}\n";
        assert!(form(json, json).2);
    }
    #[test]
    fn tables_are_recognised() {
        assert_eq!(
            sniff(b"id,amount,rate\n1,5,0.5\n"),
            (
                Some(b','),
                vec![b"id".to_vec(), b"amount".to_vec(), b"rate".to_vec()]
            )
        );
        // Without a row of another kind below it, a first line may as well be a row.
        assert_eq!(sniff(b"id,amount,rate\n"), (Some(b','), vec![]));
        assert_eq!(sniff(b"ann,lee,york\nbob,ray,rome\n"), (Some(b','), vec![]));
        assert_eq!(sniff(b"id,amount\n1,2,3\n"), (Some(b','), vec![]));
        assert_eq!(sniff(b"1,2.5,x\n"), (Some(b','), vec![]));
        assert_eq!(sniff(b""), (None, vec![]));
        assert_eq!(sniff(b"a\tb,c\td\r\n").0, Some(b'\t'));
        assert_eq!(sniff(b"\"a,b\";c\n").0, Some(b';'));
        assert_eq!(sniff(b"plain words\n"), (None, vec![]));
        let got: Vec<_> = fields(b"1,\"x,y\",,z", b',').collect();
        assert_eq!(got, [&b"1"[..], b"\"x,y\"", b"", b"z"]);
        assert_eq!(group(0), "0");
        assert_eq!(group(999), "999");
        assert_eq!(group(1000), "1,000");
        assert_eq!(group(1234567), "1,234,567");
    }
}
