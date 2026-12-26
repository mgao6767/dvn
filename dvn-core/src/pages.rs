use crate::{Error, Result, bad, format::*, model::Manifest};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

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
/// A page reference with the chunk capacity of its subtree and whether it ends the file.
type Node = (Ref, u64, bool);
/// Records read ahead of a traversal, keyed by record kind and ID.
pub(crate) type Loaded = HashMap<(u8, Id), Vec<u8>>;
pub(crate) struct Cursor<'a> {
    dir: &'a Path,
    profile: Profile,
    loaded: Option<&'a Loaded>,
    pub(crate) size: u64,
    count: u64,
    pending: Vec<Node>,
}
impl<'a> Cursor<'a> {
    pub(crate) fn open(dir: &'a Path, profile: Profile, file: Id) -> Result<Self> {
        Self::open_loaded(dir, profile, file, None)
    }
    pub(crate) fn open_loaded(
        dir: &'a Path,
        profile: Profile,
        file: Id,
        loaded: Option<&'a Loaded>,
    ) -> Result<Self> {
        let own;
        let raw = match loaded.and_then(|records| records.get(&(b'F', file))) {
            Some(raw) => raw,
            None => {
                own = get(dir, b'F', file)?;
                &own
            }
        };
        let root = Ref::from_file(profile, raw)?;
        let mut capacity = FANOUT as u64;
        while capacity < root.count {
            capacity = capacity
                .checked_mul(FANOUT as u64)
                .ok_or_else(|| bad("page depth overflow"))?
        }

        Ok(Self {
            dir,
            profile,
            loaded,
            size: root.size,
            count: root.count,
            pending: vec![(root, capacity, true)],
        })
    }
    /// Chunks of the whole file.
    pub(crate) fn count(&self) -> u64 {
        self.count
    }
    pub(crate) fn next(&mut self, mut page: impl FnMut(Id)) -> Result<Option<(Id, u32)>> {
        while let Some(entry @ (node, capacity, _)) = self.pending.pop() {
            if capacity == 1 {
                return Ok(Some((node.id, node.size as u32)));
            }
            self.expand(entry)?;
            page(node.id);
        }
        Ok(None)
    }
}
impl Cursor<'_> {
    /// The next chunk that is not within the first `skip` bytes from here. What is passed
    /// over is taken from `skip`, mostly without reading its pages.
    pub(crate) fn after(&mut self, skip: &mut u64) -> Result<Option<(Id, u32)>> {
        while let Some(entry @ (node, capacity, _)) = self.pending.pop() {
            if node.size <= *skip {
                *skip -= node.size
            } else if capacity == 1 {
                return Ok(Some((node.id, node.size as u32)));
            } else {
                self.expand(entry)?
            }
        }
        Ok(None)
    }
    fn expand(&mut self, (node, capacity, last): Node) -> Result<()> {
        let kind = page_kind(capacity);
        match self.loaded.and_then(|pages| pages.get(&(kind, node.id))) {
            Some(raw) => parse(raw, self.profile, node, capacity, last, &mut self.pending),
            None => expand(
                self.dir,
                self.profile,
                node,
                capacity,
                last,
                &mut self.pending,
            ),
        }
    }
    // Consume the next chunk, or open one page and return None.
    fn step(&mut self) -> Result<Option<(Id, u32)>> {
        let entry @ (node, capacity, _) = self
            .pending
            .pop()
            .ok_or_else(|| bad("missing manifest range"))?;
        if capacity == 1 {
            return Ok(Some((node.id, node.size as u32)));
        }
        self.expand(entry)?;
        Ok(None)
    }
}
// Traverse from either end. Equal page references certify the full range without
// opening descendant manifests. The remaining cursors start just inside the prefix.
fn skip_equal<'a>(
    left: &mut Cursor<'a>,
    right: &mut Cursor<'a>,
    reverse: bool,
    limit: u64,
) -> Result<u64> {
    let mut skipped = 0;
    while let (Some(&(a, ac, _)), Some(&(b, bc, _))) = (left.pending.last(), right.pending.last()) {
        if skipped == limit {
            break;
        }
        if ac == bc
            && a.id == b.id
            && a.size == b.size
            && a.count == b.count
            && a.size <= limit - skipped
        {
            left.pending.pop();
            right.pending.pop();
            skipped += a.size;
            continue;
        }
        if ac == 1 && bc == 1 {
            break;
        }
        for (cursor, descend) in [(&mut *left, ac >= bc), (&mut *right, bc >= ac)] {
            if descend {
                let entry = cursor.pending.pop().unwrap();
                let start = cursor.pending.len();
                cursor.expand(entry)?;
                if reverse {
                    cursor.pending[start..].reverse();
                }
            }
        }
    }
    Ok(skipped)
}

/// Chunks that may differ between two files, starting at the same offset in both.
pub(crate) struct Region {
    pub start: u64,
    pub old: Manifest,
    pub new: Manifest,
}
pub(crate) struct Changes {
    pub old_size: u64,
    pub new_size: u64,
    pub regions: Vec<Region>,
}
/// Find the differing parts of two manifests while opening only pages that differ.
/// A page is skipped when both files hold it at the same distance from the start,
/// or, for the common tail, from the end.
pub(crate) fn changes(
    dir: &Path,
    profile: Profile,
    old: Id,
    new: Id,
    room: usize,
) -> Result<Changes> {
    let loaded = preload(dir, profile, old, new, room)?;
    let open_file = |file| {
        let mut cursor = Cursor::open(dir, profile, file)?;
        cursor.loaded = Some(&loaded);
        Ok::<_, Error>(cursor)
    };
    let mut a = open_file(old)?;
    let mut b = open_file(new)?;
    let common = a.size.min(b.size);
    let prefix = skip_equal(&mut a, &mut b, false, common)?;
    let suffix = if prefix < common {
        skip_equal(
            &mut open_file(old)?,
            &mut open_file(new)?,
            true,
            common - prefix,
        )?
    } else {
        0
    };
    let (old_end, new_end) = (a.size - suffix, b.size - suffix);
    let (mut x, mut y) = (prefix, prefix);
    let mut regions = Vec::new();
    let open = |start| Region {
        start,
        old: Manifest::default(),
        new: Manifest::default(),
    };
    let mut region = open(prefix);
    while x < old_end || y < new_end {
        if x == y
            && x < old_end
            && y < new_end
            && let (Some(&(p, pc, _)), Some(&(q, qc, _))) = (a.pending.last(), b.pending.last())
            && pc > 1
            && (pc, p.id, p.size, p.count) == (qc, q.id, q.size, q.count)
            && p.size <= (old_end - x).min(new_end - y)
        {
            a.pending.pop();
            b.pending.pop();
            if !region.old.chunks.is_empty() || !region.new.chunks.is_empty() {
                regions.push(std::mem::replace(&mut region, open(x)));
            }
            x += p.size;
            y += p.size;
            region.start = x;
            continue;
        }
        // Advance the side that is behind. At equal positions keep both at one page level.
        let level = |c: &Cursor<'_>| c.pending.last().map_or(0, |&(_, capacity, _)| capacity);
        let old_side = y >= new_end || x < old_end && (x < y || x == y && level(&a) >= level(&b));
        let (cursor, at, side) = if old_side {
            (&mut a, &mut x, &mut region.old)
        } else {
            (&mut b, &mut y, &mut region.new)
        };
        if let Some((id, len)) = cursor.step()? {
            *at += u64::from(len);
            side.size += u64::from(len);
            side.chunks.push((id, len));
        }
    }
    if x != old_end || y != new_end {
        return Err(bad("unaligned manifest range"));
    }
    if !region.old.chunks.is_empty() || !region.new.chunks.is_empty() {
        regions.push(region);
    }
    Ok(Changes {
        old_size: a.size,
        new_size: b.size,
        regions,
    })
}
/// Threads that open records. They mostly wait, so their number does not follow the CPU.
const READERS: usize = 16;
/// How many files to read ahead at once.
pub(crate) const AHEAD: usize = 512;
/// Read the records of several files level by level and in parallel. The first opening of
/// a new file can take milliseconds where a virus scanner looks at it.
///
/// The result is a bounded cache. It leaves out records that cannot be read, so that the
/// traversal meets the error in its usual place.
/// Pages stop being read ahead once they would take more than `room` bytes.
pub(crate) fn ahead(dir: &Path, profile: Profile, files: &[Id], room: usize) -> Loaded {
    if files.len() < 2 {
        return Loaded::new();
    }
    let fetch = |kind: u8, ids: &[Id]| -> Vec<_> {
        crate::parallel::map(READERS, ids, |&id| {
            Some(((kind, id), get(dir, kind, id).ok()?))
        })
        .into_iter()
        .flatten()
        .collect()
    };
    let mut all: Loaded = fetch(b'F', files).into_iter().collect();
    let mut nodes: Vec<Node> = files
        .iter()
        .filter(|file| all.contains_key(&(b'F', **file)))
        .filter_map(|file| Cursor::open_loaded(dir, profile, *file, Some(&all)).ok())
        .flat_map(|cursor| cursor.pending)
        .collect();
    let mut used = 0;
    while let Some(top) = nodes.iter().map(|&(_, capacity, _)| capacity).max()
        && top > 1
    {
        let kind = page_kind(top);
        let mut wanted: Vec<_> = nodes
            .iter()
            .filter(|&&(_, capacity, _)| capacity == top)
            .map(|(node, capacity, _)| (node.id, page_bytes(node, *capacity)))
            .collect();
        wanted.sort_unstable();
        wanted.dedup();
        used += wanted.iter().map(|(_, bytes)| bytes).sum::<usize>();
        if used > room {
            break;
        }
        let wanted: Vec<_> = wanted.into_iter().map(|(id, _)| id).collect();
        all.extend(fetch(kind, &wanted));
        let (pages, mut rest): (Vec<Node>, Vec<Node>) = nodes
            .into_iter()
            .partition(|&(_, capacity, _)| capacity == top);
        if top > FANOUT as u64 {
            for (node, capacity, last) in pages {
                if let Some(raw) = all.get(&(kind, node.id)) {
                    let _ = parse(raw, profile, node, capacity, last, &mut rest);
                }
            }
        }
        nodes = rest;
    }
    all
}
/// Read the pages that only one of two files refers to, level by level and in parallel.
/// The result is a bounded cache. A traversal reads any page it lacks for itself.
fn preload(dir: &Path, profile: Profile, old: Id, new: Id, room: usize) -> Result<Loaded> {
    let mut used = 0;
    let mut loaded = Loaded::new();
    let mut sides = [
        Cursor::open(dir, profile, old)?.pending,
        Cursor::open(dir, profile, new)?.pending,
    ];
    loop {
        let level = |side: &[Node]| side.first().map_or(0, |&(_, capacity, _)| capacity);
        let top = level(&sides[0]).max(level(&sides[1]));
        if top <= 1 {
            return Ok(loaded);
        }
        let ids = |side: &[Node]| side.iter().map(|(n, ..)| n.id).collect::<HashSet<_>>();
        let known = [ids(&sides[0]), ids(&sides[1])];
        let mut wanted = Vec::new();
        for (n, side) in sides.iter_mut().enumerate() {
            if level(side) == top {
                side.retain(|(node, ..)| !known[1 - n].contains(&node.id));
                wanted.extend(
                    side.iter()
                        .map(|(node, capacity, _)| (node.id, page_bytes(node, *capacity))),
                );
            }
        }
        wanted.sort_unstable();
        wanted.dedup();
        used += wanted.iter().map(|(_, bytes)| bytes).sum::<usize>();
        if used > room {
            return Ok(loaded);
        }
        let wanted: Vec<_> = wanted.into_iter().map(|(id, _)| id).collect();
        let kind = page_kind(top);
        let raw = crate::parallel::map(READERS, &wanted, |&id| get(dir, kind, id));
        for (id, raw) in wanted.into_iter().zip(raw) {
            loaded.insert((kind, id), raw?);
        }
        for side in &mut sides {
            if level(side) == top {
                let mut children = Vec::new();
                for (node, capacity, last) in side.drain(..) {
                    let raw = &loaded[&(kind, node.id)];
                    parse(raw, profile, node, capacity, last, &mut children)?;
                }
                *side = children;
            }
        }
    }
}
/// Every distinct chunk ID in a set of files, sorted. Leaf pages are read in parallel.
pub(crate) fn chunk_ids(
    dir: &Path,
    profile: Profile,
    files: &[Id],
    room: usize,
) -> Result<Vec<Id>> {
    let mut ids = Vec::new();
    let mut leaves = Vec::new();
    for group in files.chunks(AHEAD) {
        let loaded = ahead(dir, profile, group, room);
        for &file in group {
            let mut cursor = Cursor::open_loaded(dir, profile, file, Some(&loaded))?;
            while let Some(entry @ (node, capacity, last)) = cursor.pending.pop() {
                if capacity == FANOUT as u64 {
                    leaves.push((node, last));
                } else {
                    cursor.expand(entry)?;
                }
            }
        }
    }
    leaves.sort_unstable_by_key(|(node, last)| (node.id, *last));
    leaves.dedup_by_key(|(node, last)| (node.id, *last));
    let parts: Vec<_> = leaves.chunks(16).collect();
    for part in crate::parallel::map(READERS, &parts, |part| {
        let mut found = Vec::new();
        for &(node, last) in *part {
            expand(dir, profile, node, FANOUT as u64, last, &mut found)?;
        }
        Ok::<_, Error>(
            found
                .into_iter()
                .map(|(chunk, ..)| chunk.id)
                .collect::<Vec<_>>(),
        )
    }) {
        ids.extend(part?);
    }
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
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
