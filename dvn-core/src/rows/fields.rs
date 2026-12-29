use super::print::show;
use super::{
    Form, Shared, Text,
    delimited::{fields, open, split_first},
    print::{came_and_went, listed},
    records::sniff_records,
    required,
};
use crate::diff::Seen;
use crate::{
    DiffOptions, Result,
    diff::{Gap, Hashed, align},
    list::Pick,
    report::{self, Report},
    table::show::{self, Column},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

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
pub(super) fn content(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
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
pub(super) type Names = Vec<Vec<u8>>;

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
    pub(super) fn split<'a>(&self, line: &'a [u8], count: usize) -> Option<Vec<&'a [u8]>> {
        let comma = self.comma.filter(|_| !self.whole)?;
        let mut all = Vec::with_capacity(count);
        all.extend(fields(content(line), comma).with_width(count));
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
    pub(super) fn hint(&self) -> Option<String> {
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
pub(super) fn shared(a: &[u8], b: &[u8]) -> usize {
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
        if a == b && a.2 != 0 {
            let n = a.2.min(x.end - p).min(y.end - q);
            p += n;
            q += n;
            continue;
        }
        let (a, b) = (
            required(old.after(p, x.end))?,
            required(new.after(q, y.end))?,
        );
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
