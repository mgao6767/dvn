//! The changes of one file, in their order.
//!
//! There may be more of them than fit in memory. Each takes a few bytes here, and what is
//! beyond a bound goes to a temporary file without a name. It holds places and no data.
use crate::{
    DiffOptions, Error, Result, bad,
    diff::Change,
    format::Reader,
    table::{number, varint},
};
use std::{
    collections::BTreeSet,
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    ops::Range,
};

/// A change: its number, and where its row is in both versions. The side that has no row
/// says where it would be. The row itself is read again when it is shown.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    /// Its place among all changes of the file, from 1.
    pub n: u64,
    pub mark: Change,
    pub old: Range<u64>,
    pub new: Range<u64>,
    /// Rows added less rows removed before this one.
    pub net: i64,
}
/// Every entry is written as what is new since the one before.
#[derive(Clone, Copy, Default)]
struct Last {
    n: u64,
    old: u64,
    new: u64,
    net: i64,
}
fn zigzag(n: i64) -> u64 {
    (n << 1 ^ n >> 63) as u64
}
fn zagzig(n: u64) -> i64 {
    (n >> 1) as i64 ^ -((n & 1) as i64)
}
impl Last {
    fn write(&mut self, entry: &Entry, out: &mut Vec<u8>) {
        let mark = entry.mark as u64;
        varint(entry.n.wrapping_sub(self.n) << 2 | mark, out);
        for (last, range) in [(&mut self.old, &entry.old), (&mut self.new, &entry.new)] {
            varint(zigzag(range.start.wrapping_sub(*last) as i64), out);
            varint(range.end - range.start, out);
            *last = range.end
        }
        varint(zigzag(entry.net - self.net), out);
        (self.n, self.net) = (entry.n, entry.net)
    }
    fn read(&mut self, r: &mut Reader<'_>) -> Result<Entry> {
        let first = number(r)?;
        let mark = match first & 3 {
            0 => Change::Added,
            1 => Change::Removed,
            _ => Change::Changed,
        };
        self.n = self.n.wrapping_add(first >> 2);
        let mut range = |last: &mut u64| -> Result<Range<u64>> {
            let start = last.wrapping_add(zagzig(number(r)?) as u64);
            *last = start.wrapping_add(number(r)?);
            Ok(start..*last)
        };
        let (old, new) = (range(&mut self.old)?, range(&mut self.new)?);
        self.net += zagzig(number(r)?);
        Ok(Entry {
            n: self.n,
            mark,
            old,
            new,
            net: self.net,
        })
    }
}
/// Bytes that no entry is longer than: six numbers of up to ten bytes.
const LONGEST: usize = 60;
/// Bytes that a list holds in memory.
pub(crate) const HELD: usize = 16 << 20;
/// Entries in their order.
#[derive(Default)]
pub(crate) struct List {
    bytes: Vec<u8>,
    at: Last,
    len: u64,
    spilled: Option<File>,
    /// The last entry, if there is any.
    pub last: Option<Entry>,
}
impl List {
    pub fn len(&self) -> u64 {
        self.len
    }
    pub fn push(&mut self, entry: Entry) -> Result<()> {
        self.push_within(entry, HELD)
    }
    fn push_within(&mut self, entry: Entry, held: usize) -> Result<()> {
        self.at.write(&entry, &mut self.bytes);
        self.len += 1;
        self.last = Some(entry);
        if self.bytes.len() >= held {
            let file = match &mut self.spilled {
                Some(file) => file,
                none => none.insert(tempfile::tempfile()?),
            };
            file.write_all(&self.bytes)?;
            self.bytes.clear()
        }
        Ok(())
    }
    /// Read the entries from the first one on.
    pub fn read(mut self) -> Result<Reading> {
        if let Some(file) = &mut self.spilled {
            file.write_all(&self.bytes)?;
            self.bytes.clear();
            file.seek(SeekFrom::Start(0))?;
        }
        Ok(Reading {
            bytes: self.bytes,
            at: 0,
            file: self.spilled,
            last: Last::default(),
            left: self.len,
        })
    }
}

/// Which changes are listed.
pub(crate) struct Pick {
    pub only: Option<Change>,
    /// The columns of which one has to differ, by the places under which they are counted.
    pub within: Option<BTreeSet<usize>>,
    /// The first and the last number.
    pub from: u64,
    pub to: u64,
    pub most: u64,
    /// Whether to list rows of which only the line break differs.
    pub endings: bool,
}
impl Pick {
    pub fn new(opts: &DiffOptions, within: Option<BTreeSet<usize>>) -> Self {
        let (from, to) = opts.changes.unwrap_or((1, u64::MAX));
        Self {
            only: opts.only,
            within,
            from,
            to,
            most: opts.most(),
            endings: opts.json || opts.full,
        }
    }
    /// Whether to list a change of this kind. `differs` tells it of a column.
    pub fn takes(&self, mark: Change, differs: impl FnMut(&usize) -> bool) -> bool {
        self.only.is_none_or(|only| only == mark)
            && match &self.within {
                Some(columns) => mark == Change::Changed && columns.iter().any(differs),
                None => true,
            }
    }

    /// At most `from - 1` matches can precede the requested range.
    /// Earlier parts of the file can only reduce that number.
    pub fn prefix(&self) -> u64 {
        self.to
            .min(self.from.saturating_sub(1).saturating_add(self.most))
    }
}
/// The changes that were picked in one part of a file. Their numbers count from its start.
#[derive(Default)]
pub(crate) struct Found {
    list: List,
    matching: u64,
    failed: Option<Error>,
}
impl Found {
    /// Take a change that is to be listed if its number allows it.
    pub fn take(&mut self, pick: &Pick, entry: Entry) {
        self.matching += 1;
        if entry.n <= pick.to && self.list.len() < pick.prefix() && self.failed.is_none() {
            self.failed = self.list.push(entry).err()
        }
    }
}
/// The changes that were picked in the whole file.
#[derive(Default)]
pub(crate) struct Kept {
    pub list: List,
    /// All that match, whatever their number, and those before the first number asked for.
    pub matching: u64,
    before: u64,
}
impl Kept {
    /// A whole run of additions or removals. Count all of them, but
    /// only make entries for the requested part of the run.
    pub fn unpaired(&mut self, pick: &Pick, n: u64, mark: Change, rows: Range<u64>) -> Result<u64> {
        self.unpaired_by(pick, n, mark, rows.end - rows.start, |i| rows.start + i)
    }

    /// Only look up a position if the entry will be shown.
    pub fn unpaired_by(
        &mut self,
        pick: &Pick,
        n: u64,
        mark: Change,
        count: u64,
        at: impl Fn(u64) -> u64,
    ) -> Result<u64> {
        n.checked_add(count)
            .ok_or_else(|| bad("too many changes"))?;
        if !pick.takes(mark, |_| false) {
            return Ok(count);
        }
        let skip = pick.from.saturating_sub(1).saturating_sub(n).min(count);
        let end = pick.to.saturating_sub(n).min(count);
        self.matching += count;
        self.before += skip;
        for i in skip..end {
            if self.list.len() == pick.most {
                break;
            }
            if i % 16384 == 0 {
                crate::watch::check()?;
            }
            let at = at(i);
            let row = |side| if mark == side { at..at + 1 } else { 0..0 };
            self.list.push(Entry {
                n: n + i + 1,
                mark,
                old: row(Change::Removed),
                new: row(Change::Added),
                net: 0,
            })?;
        }
        Ok(count)
    }
    /// Append what was found in the next part. `n` changes come before it, and `net` rows
    /// were added.
    pub fn join(&mut self, part: Found, pick: &Pick, n: u64, net: i64) -> Result<()> {
        if let Some(error) = part.failed {
            return Err(error);
        }
        self.matching += part.matching;
        let mut entries = part.list.read()?;
        loop {
            let some = entries.next(4096)?;
            if some.is_empty() {
                return Ok(());
            }
            for mut entry in some {
                entry.n += n;
                entry.net += net;
                if entry.n < pick.from {
                    self.before += 1
                } else if entry.n <= pick.to && self.list.len() < pick.most {
                    self.list.push(entry)?
                }
            }
        }
    }
    /// Changes that match and come after the last one listed.
    pub fn after(&self) -> u64 {
        self.matching - self.before - self.list.len()
    }
}
pub(crate) struct Reading {
    bytes: Vec<u8>,
    at: usize,
    file: Option<File>,
    last: Last,
    left: u64,
}
impl Reading {
    /// The next entries, at most this many. None are left if there are none.
    pub fn next(&mut self, most: usize) -> Result<Vec<Entry>> {
        let count = self.left.min(most as u64) as usize;
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            if self.bytes.len() - self.at < LONGEST
                && let Some(file) = &mut self.file
            {
                self.bytes.drain(..self.at);
                self.at = 0;
                if file.take(1 << 20).read_to_end(&mut self.bytes)? == 0 {
                    self.file = None
                }
            }
            let mut r = Reader(&self.bytes[self.at..]);
            out.push(self.last.read(&mut r)?);
            self.at = self.bytes.len() - r.0.len()
        }
        self.left -= count as u64;
        if self.left == 0 && self.at != self.bytes.len() {
            return Err(bad("the list of changes is longer than expected"));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limited_range_keeps_only_the_prefix_each_worker_can_contribute() {
        for (from, limit, preceding) in [(2, 3, 0), (4, 3, 2), (4, 0, 1), (1, 0, 0)] {
            let pick = Pick::new(
                &DiffOptions {
                    limit: Some(limit),
                    changes: Some((from, u64::MAX)),
                    ..Default::default()
                },
                None,
            );
            let mut found = Found::default();
            // Only alternate changes pass the filter.
            for i in 0..10_000 {
                found.take(
                    &pick,
                    Entry {
                        n: i * 2 + 1,
                        mark: Change::Added,
                        old: 0..0,
                        new: i..i + 1,
                        net: 0,
                    },
                );
            }
            assert!(
                found.list.len() <= from - 1 + limit,
                "kept {} entries",
                found.list.len()
            );
            let mut kept = Kept::default();
            kept.join(found, &pick, preceding, 0).unwrap();
            let skip = (from - 1 - preceding).div_ceil(2);
            assert_eq!(kept.after(), 10_000 - skip - limit);
            let entries = kept.list.read().unwrap().next(10).unwrap();
            let shown: Vec<_> = entries.iter().map(|e| e.n).collect();
            let expected: Vec<_> = (skip..skip + limit)
                .map(|i| preceding + 2 * i + 1)
                .collect();
            assert_eq!(shown, expected);
        }
    }

    #[test]
    fn entries_come_back_from_memory_and_disk() {
        let mut x = 7u64;
        let mut next = |n: u64| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 33) % n
        };
        let (mut old, mut new, mut n, mut net) = (0, 0, 0, 0);
        let entries: Vec<Entry> = (0..5000)
            .map(|k| {
                let mark = [Change::Added, Change::Removed, Change::Changed][next(3) as usize];
                let far = if k % 1000 == 999 { 1 << 40 } else { 300 };
                old += next(far);
                new += next(far);
                n += 1 + next(5);
                let (from, to) = (old, new);
                old += if mark == Change::Added { 0 } else { next(200) };
                new += if mark == Change::Removed {
                    0
                } else {
                    next(200)
                };
                net += next(7) as i64 - 3;
                Entry {
                    n,
                    mark,
                    old: from..old,
                    new: to..new,
                    net,
                }
            })
            .collect();
        for held in [100, 7777, usize::MAX] {
            let mut list = List::default();
            for entry in &entries {
                list.push_within(entry.clone(), held).unwrap()
            }
            assert_eq!(list.len(), 5000);
            assert_eq!(list.last.as_ref(), entries.last());
            let mut reading = list.read().unwrap();
            let mut found = Vec::new();
            loop {
                let some = reading.next(701).unwrap();
                if some.is_empty() {
                    break;
                }
                found.extend(some)
            }
            assert!(found == entries);
        }
    }
}
