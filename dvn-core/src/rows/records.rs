use super::{
    FRAME, Frame, Text,
    align::settle,
    delimited::{fields, open, split_first},
    fields::content,
    required,
};
use crate::{Result, diff::Span};
use std::ops::Range;

/// How far a line break is.
pub(super) enum Seek {
    /// This far.
    At(u64),
    /// There is none before the bound, which is this far.
    End(u64),
    /// Further than a row is long.
    Long,
}

/// How far `at` is past the start of its line, looking back as far as `floor`.
pub(super) fn line_start<T: Text>(
    side: &mut T,
    at: u64,
    floor: u64,
    frame: &Frame,
) -> Result<Seek> {
    let mut back = 0;
    while at - back > floor {
        let bytes = required(side.before(at - back, floor))?;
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
pub(crate) fn may_be_delimited(head: &[u8]) -> bool {
    if head.is_empty() || matches!(head.trim_ascii_start().first(), Some(b'{' | b'[')) {
        return false;
    }
    let first = head.split(|&b| b == b'\n').next().unwrap_or_default();
    first.len() == head.len() || open(first) || first.iter().any(|c| b",\t;|".contains(c))
}

/// A line break between a pair of quotes. The range starts and ends at line
/// boundaries, but a quote and its partner may come from different chunks.
fn crosses<T: Text>(side: &mut T, range: Range<u64>) -> Result<bool> {
    let mut at = range.start;
    let mut quoted = false;
    while at < range.end {
        let part = required(side.after(at, range.end))?;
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
pub(super) fn inside<T: Text>(side: &mut T, gap: Range<u64>) -> Result<bool> {
    let mut at = gap.end;
    let floor = gap.start.max(at.saturating_sub(FRAME.most as u64));
    let mut odd = false;
    while at > floor {
        let part = required(side.before(at, floor))?;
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
pub(super) fn line_end<T: Text>(
    side: &mut T,
    at: u64,
    ceiling: u64,
    frame: &Frame,
) -> Result<Seek> {
    let mut ahead = 0;
    while at + ahead < ceiling {
        let bytes = required(side.after(at + ahead, ceiling))?;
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

/// The separator of a table, and the names of its columns if its first line holds them.
/// `start` is the first two lines. The first one is taken for names only if the second
/// one shows it: none of the names is a number, and the row below them has one.
pub(crate) fn sniff(start: &[u8]) -> (Option<u8>, Vec<Vec<u8>>) {
    let mut lines = start.split_inclusive(|&b| b == b'\n');
    header(lines.next().unwrap_or_default(), lines.next(), true)
}

/// For display and comparison, read both rows to the end of any quoted field.
pub(crate) fn sniff_records(start: &[u8]) -> (Option<u8>, Vec<Vec<u8>>) {
    let first = split_first(start);
    let rest = &start[first.len()..];
    header(first, (!rest.is_empty()).then(|| split_first(rest)), false)
}
fn header(first: &[u8], second: Option<&[u8]>, table_id: bool) -> (Option<u8>, Vec<Vec<u8>>) {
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
            let parts = fields(row, comma);
            let mut parts = if table_id {
                parts
            } else {
                parts.with_width(names.len())
            };
            parts.clone().count() == names.len() && parts.any(number)
        });
    (Some(comma), if named { names } else { Vec::new() })
}
