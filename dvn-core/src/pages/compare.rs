use super::{Cursor, FANOUT, Profile, Ref, expand, page_kind, parse, prefetch::preload};
use crate::{Error, Result, bad, format::*, model::Manifest};
use std::{collections::HashMap, path::Path};

/// A page reference with the chunk capacity of its subtree and whether it ends the file.
pub(super) type Node = (Ref, u64, bool);

/// Records read ahead of a traversal, keyed by record kind and ID.
pub(crate) type Loaded = HashMap<(u8, Id), Vec<u8>>;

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
    pub(super) fn expand(&mut self, (node, capacity, last): Node) -> Result<()> {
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
