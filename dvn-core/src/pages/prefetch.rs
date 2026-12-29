use super::{
    Cursor, FANOUT, Profile,
    compare::{Loaded, Node},
    expand, page_bytes, page_kind, parse,
};
use crate::{Error, Result, format::*};
use std::{collections::HashSet, path::Path};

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
pub(super) fn preload(
    dir: &Path,
    profile: Profile,
    old: Id,
    new: Id,
    room: usize,
) -> Result<Loaded> {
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
