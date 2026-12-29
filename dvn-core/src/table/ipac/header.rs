//! A bar in the header marks a space between columns in the data.
//! Inside a column both bars and quotes are ordinary characters.
use super::Field;
use crate::table::layout::{Column, Kind};
use std::collections::BTreeSet;

pub(crate) struct Header {
    pub(super) fields: Vec<Field>,
    pub(super) columns: Vec<Column>,
    pub(super) start: u64,
    pub(super) line: u64,
    pub(super) width: usize,
    pub(super) units: Vec<String>,
}

fn ascii(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| (b' '..=b'~').contains(b))
}

fn bars(line: &[u8]) -> impl Iterator<Item = usize> + '_ {
    memchr::memchr_iter(b'|', line)
}

/// Require four aligned header lines and a complete first data row
/// within the probe. A pipe-delimited file has bars at the boundaries.
pub(crate) fn header(sample: &[u8], size: u64) -> Option<Box<Header>> {
    if !matches!(sample.first(), Some(b'|' | b'\\')) {
        return None;
    }
    let mut lines = sample.split_inclusive(|&b| b == b'\n');
    let mut start = 0;
    let mut line = 1;
    let mut next = || {
        let raw = lines.next()?;
        start += raw.len();
        line += 1;
        let text = raw.strip_suffix(b"\n")?;
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        ascii(text).then_some(text.trim_ascii_end())
    };
    let mut names = next()?;
    while names.starts_with(b"\\") {
        names = next()?;
    }
    if !names.starts_with(b"|") || !names.ends_with(b"|") {
        return None;
    }
    let (types, units, nulls) = (next()?, next()?, next()?);
    let stops: Vec<_> = bars(names).collect();
    if stops.len() < 3
        || [types, units, nulls]
            .iter()
            .any(|s| !s.ends_with(b"|") || !bars(s).eq(stops.iter().copied()))
    {
        return None;
    }
    let raw = lines.next()?;
    let first = raw.strip_suffix(b"\n").unwrap_or(raw);
    if first.len() == raw.len() && (start + raw.len()) as u64 != size {
        return None;
    }
    let first = first.strip_suffix(b"\r").unwrap_or(first);
    let mut h = Header {
        fields: Vec::new(),
        columns: Vec::new(),
        start: start as u64,
        line,
        width: 0,
        units: Vec::new(),
    };
    let mut seen = BTreeSet::new();
    for pair in stops.windows(2) {
        let range = pair[0] + 1..pair[1];
        let name = names[range.clone()].trim_ascii();
        if name.is_empty() || !seen.insert(name) || name.contains(&b' ') {
            return None;
        }
        let kind = match types[range.clone()]
            .trim_ascii()
            .to_ascii_lowercase()
            .as_slice()
        {
            b"char" | b"character" | b"date" => Kind::Text,
            b"int" | b"integer" | b"long" => Kind::Int,
            b"float" | b"real" | b"double" => Kind::Double,
            _ => return None,
        };
        let null = nulls[range.clone()].trim_ascii().to_vec();
        let unit = str::from_utf8(units[range.clone()].trim_ascii()).ok()?;
        h.units.push(unit.to_owned());
        // One byte distinguishes a missing cell from empty text.
        let width = range.len() + 1;
        h.columns.push(Column {
            name: str::from_utf8(name).ok()?.to_owned(),
            start: h.width as u32,
            width: width as u32,
            kind,
        });
        h.width += width;
        h.fields.push(Field { range, null });
    }
    h.aligned(first).then(|| Box::new(h))
}

impl Header {
    pub(super) fn aligned(&self, row: &[u8]) -> bool {
        row.len() >= self.width
            && ascii(row)
            && !row.trim_ascii().is_empty()
            && row[self.width..].trim_ascii().is_empty()
            && self.fields.iter().all(|f| row[f.range.start - 1] == b' ')
    }
}
