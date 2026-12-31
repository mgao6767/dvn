mod compare;
mod prefetch;

use crate::{Error, Result, bad, format::*};
use compare::Node;
use std::path::Path;

pub(crate) use compare::{Changes, Loaded, Region, changes};
pub(crate) use prefetch::{AHEAD, ahead, chunk_ids};

const FANOUT: usize = 256;
pub const CDC_MIN: usize = 64 * 1024;
pub const CDC_MAX: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Profile {
    Fixed,
    Gear,
}

/// What a repository may hold beyond what the first format had. Each level has all of the
/// one before it, and a reader that does not know the level of a repository refuses it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Level {
    Plain,
    /// Commits may have notes.
    Notes,
    /// There may be branches, `HEAD` may name a commit, files may be staged, and a merge
    /// may be under way.
    Names,
    /// A commit may have two parents.
    Merges,
}

impl Profile {
    pub(crate) fn max_chunk(self) -> usize {
        match self {
            Self::Gear => CDC_MAX,
            Self::Fixed => BLOCK,
        }
    }

    /// What the FORMAT file of a repository holds. `notes` says that commits may have
    /// notes, such as who made them, which a reader from before them takes for damage.
    pub(crate) fn header(self, compact: bool, level: Level) -> Vec<u8> {
        let compact = if compact { ",compact-v1" } else { "" };
        let notes = match level {
            Level::Plain => "",
            Level::Notes => ",notes-v1",
            Level::Names => ",notes-v1,refs-v1",
            Level::Merges => ",notes-v1,refs-v1,merge-v1",
        };
        let profile = match self {
            Self::Fixed => "fixed-262144-v1",
            Self::Gear => "gear-262144-v1",
        };
        format!("RDV 1\nrequired=raw,pages{compact}{notes}\nprofile={profile}\n").into_bytes()
    }
    /// The profile, whether packs are compact, and what else the repository may hold.
    pub(crate) fn from_header(bytes: &[u8]) -> Result<(Self, bool, Level)> {
        let all = [Self::Fixed, Self::Gear].into_iter().flat_map(|p| {
            [false, true].into_iter().flat_map(move |compact| {
                [Level::Plain, Level::Notes, Level::Names, Level::Merges]
                    .map(|level| (p, compact, level))
            })
        });
        all.into_iter()
            .find(|(p, compact, level)| bytes == p.header(*compact, *level))
            .ok_or_else(|| {
                // A repository of a later dvn says by name what a reader has to know.
                let known = [
                    "raw",
                    "pages",
                    "compact-v1",
                    "notes-v1",
                    "refs-v1",
                    "merge-v1",
                ];
                let mut lines = std::str::from_utf8(bytes).unwrap_or_default().lines();
                let needs = match (lines.next(), lines.next()) {
                    (Some("RDV 1"), Some(line)) => line.strip_prefix("required="),
                    _ => None,
                };
                let news: Vec<&str> = needs
                    .map(|needs| needs.split(',').filter(|w| !known.contains(w)).collect())
                    .unwrap_or_default();
                let plain = |w: &&str| {
                    let fine = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
                    !w.is_empty() && w.len() <= 40 && w.bytes().all(fine)
                };
                match !news.is_empty() && news.iter().all(plain) {
                    true => Error::unsupported(format!(
                        "this repository needs {}, which dvn {} does not know. A newer dvn opens it",
                        news.join(" and "),
                        env!("CARGO_PKG_VERSION")
                    ))
                    .named("newer-repository"),
                    false => bad("unsupported repository format or required features"),
                }
            })
    }
    fn number(self) -> u32 {
        if self == Self::Gear { 2 } else { 1 }
    }
    fn valid_lengths(self, bytes: u64, count: u64, last: bool) -> bool {
        if count == 0 {
            return bytes == 0;
        }
        if self != Self::Gear {
            return if last {
                bytes.div_ceil(BLOCK as u64) == count
            } else {
                count.checked_mul(BLOCK as u64) == Some(bytes)
            };
        }
        let full = count - u64::from(last);
        full.checked_mul(CDC_MIN as u64)
            .and_then(|n| n.checked_add(u64::from(last)))
            .is_some_and(|min| min <= bytes)
            && bytes <= count.saturating_mul(CDC_MAX as u64)
    }
}

#[derive(Clone, Copy)]
struct Ref {
    id: Id,
    size: u64,
    count: u64,
}

impl Ref {
    /// The root of a file, before reading any page.
    fn from_file(profile: Profile, raw: &[u8]) -> Result<Self> {
        let mut r = Reader(raw);
        if r.u32()? != profile.number() {
            return Err(bad("file profile differs from repository"));
        }
        let root = Self {
            size: r.u64()?,
            count: r.u64()?,
            id: r.id()?,
        };
        r.end()?;
        if !profile.valid_lengths(root.size, root.count, true) {
            return Err(bad("invalid file length or chunk count"));
        }
        Ok(root)
    }
    fn file(self, profile: Profile, records: Option<&Records>) -> Result<Id> {
        let mut bytes = profile.number().to_le_bytes().to_vec();
        bytes.extend(self.size.to_le_bytes());
        bytes.extend(self.count.to_le_bytes());
        bytes.extend(self.id);
        record(records, b'F', &bytes)
    }
}

/// Forgetting leaves the file record in place. Up to the first possible Gear
/// cut both profiles have the same root, even when the file is empty.
pub(crate) fn short_gear_id(dir: &Path, file: Id) -> Result<Option<Id>> {
    let root = Ref::from_file(Profile::Fixed, &get(dir, b'F', file)?)?;
    if root.size > CDC_MIN as u64 {
        return Ok(None);
    }
    root.file(Profile::Gear, None).map(Some)
}
fn record(records: Option<&Records>, kind: u8, bytes: &[u8]) -> Result<Id> {
    match records {
        Some(r) => r.put(kind, bytes),
        None => Ok(id(kind, bytes)),
    }
}
// Level zero buffers chunk refs. Each higher level buffers at most 255 sealed pages.
pub(crate) struct Builder<'a> {
    records: Option<&'a Records>,
    profile: Profile,
    levels: Vec<Vec<Ref>>,
}

impl<'a> Builder<'a> {
    pub(crate) fn new(profile: Profile, records: Option<&'a Records>) -> Self {
        Self {
            profile,
            records,
            levels: vec![vec![]],
        }
    }
    pub(crate) fn push(&mut self, id: Id, len: u32) -> Result<()> {
        self.insert(
            0,
            Ref {
                id,
                size: u64::from(len),
                count: 1,
            },
        )
    }
    fn seal(&mut self, level: usize) -> Result<Ref> {
        let refs = &mut self.levels[level];
        let mut bytes = (refs.len() as u64).to_le_bytes().to_vec();
        let (mut size, mut count) = (0u64, 0u64);
        for item in refs.drain(..) {
            bytes.extend(item.id);
            if level == 0 {
                bytes.extend((item.size as u32).to_le_bytes())
            } else {
                bytes.extend(item.size.to_le_bytes());
                bytes.extend(item.count.to_le_bytes())
            }
            size = size
                .checked_add(item.size)
                .ok_or_else(|| bad("subtree length overflow"))?;
            count = count
                .checked_add(item.count)
                .ok_or_else(|| bad("chunk count overflow"))?;
        }
        let kind = if level == 0 { b'L' } else { b'N' };
        Ok(Ref {
            id: record(self.records, kind, &bytes)?,
            size,
            count,
        })
    }
    fn insert(&mut self, mut level: usize, mut item: Ref) -> Result<()> {
        loop {
            if level == self.levels.len() {
                self.levels.push(Vec::new())
            }
            self.levels[level].push(item);
            if self.levels[level].len() < FANOUT {
                return Ok(());
            }
            item = self.seal(level)?;
            level += 1;
        }
    }
    pub(crate) fn finish(mut self) -> Result<Id> {
        let mut level = 0;
        let root = loop {
            let top = level + 1 == self.levels.len();
            if top && level > 0 && self.levels[level].len() == 1 {
                break self.levels[level][0];
            }
            if top || !self.levels[level].is_empty() {
                let page = self.seal(level)?;
                if top {
                    break page;
                }
                self.insert(level + 1, page)?;
            }
            level += 1;
        };
        root.file(self.profile, self.records)
    }
}
pub(crate) fn visit(
    dir: &Path,
    profile: Profile,
    file: Id,
    loaded: Option<&Loaded>,
    mut page: impl FnMut(Id),
    mut chunk: impl FnMut(Id, u32) -> Result<()>,
) -> Result<u64> {
    let mut cursor = Cursor::open_loaded(dir, profile, file, loaded)?;
    while let Some((i, n)) = cursor.next(&mut page)? {
        chunk(i, n)?
    }
    Ok(cursor.size)
}
pub(crate) struct Cursor<'a> {
    dir: &'a Path,
    profile: Profile,
    loaded: Option<&'a Loaded>,
    pub(crate) size: u64,
    count: u64,
    pending: Vec<Node>,
}
fn expand(
    dir: &Path,
    profile: Profile,
    node: Ref,
    capacity: u64,
    last: bool,
    pending: &mut Vec<Node>,
) -> Result<()> {
    let raw = get(dir, page_kind(capacity), node.id)?;
    parse(&raw, profile, node, capacity, last, pending)
}

/// Memory for the page that this reference leads to.
fn page_bytes(node: &Ref, capacity: u64) -> usize {
    // Entries of 36 or 48 bytes, their count, and the entry in the table of loaded pages.
    let entries = node
        .count
        .div_ceil(capacity / FANOUT as u64)
        .min(FANOUT as u64);
    128 + entries as usize * 48
}
fn page_kind(capacity: u64) -> u8 {
    if capacity == FANOUT as u64 {
        b'L'
    } else {
        b'N'
    }
}

/// Check a page against its parent's totals and queue its children in reading order.
fn parse(
    raw: &[u8],
    profile: Profile,
    node: Ref,
    capacity: u64,
    last: bool,
    pending: &mut Vec<Node>,
) -> Result<()> {
    let leaf = capacity == FANOUT as u64;
    let mut r = Reader(raw);
    let entries = r.u64()?;
    let child_capacity = capacity / FANOUT as u64;
    if entries != node.count.div_ceil(child_capacity) || entries > FANOUT as u64 {
        return Err(bad("noncanonical page fanout"));
    }
    let start = pending.len();
    let mut left = node.count;
    let mut bytes = node.size;
    for i in 0..entries {
        let id = r.id()?;
        let final_child = last && i + 1 == entries;
        let (size, count) = if leaf {
            (u64::from(r.u32()?), 1)
        } else {
            (r.u64()?, r.u64()?)
        };
        if count != left.min(child_capacity) || !profile.valid_lengths(size, count, final_child) {
            return Err(bad("invalid subtree length or count"));
        }
        bytes = bytes
            .checked_sub(size)
            .ok_or_else(|| bad("page exceeds parent length"))?;
        left -= count;
        pending.push((Ref { id, size, count }, child_capacity, final_child));
    }
    pending[start..].reverse();
    if bytes != 0 || left != 0 {
        return Err(bad("page aggregate mismatch"));
    }
    r.end()
}
