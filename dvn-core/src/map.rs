//! Where the content of a new version of a large file was in the old one.
//!
//! This follows from both versions alone: from no thread, no limit and no earlier result,
//! unless one of them cannot be read. So a file is stored the same way however many workers there are.
//!
//! Hardly any of either version is read for it. Between two places that are known in both,
//! a short stretch from the middle of the new one is looked for where it should have been.
//! That may be in proportion, or at the distance that rows without changes would have from
//! either place. If it is there, the two halves follow. If not, the next stretches are
//! nearer to the places that are known, since a block that came or went only hides what is
//! behind it. What nothing leads to is looked for all over the old version, in a limited
//! number of its chunks.
//!
//! All of it is a guess. It decides what a chunk is compared with and never what is stored.
use crate::{
    Result,
    buffer::Buffer,
    codec::MAX_BASES,
    format::{BLOCK, Id},
    table::Samples,
};
use std::ops::Range;

/// Bytes of the new version that are looked for at once: enough rows to tell, and so few
/// that one old chunk mostly holds all of them.
pub(crate) const STRETCH: usize = BLOCK / 4;
/// Places are not looked for nearer to each other than about a chunk.
const STEP: u64 = BLOCK as u64;
/// How far a guess may be off. The encoder finds the exact place in the chunk that is
/// there, so this has to be less than half of one.
const SLACK: u64 = BLOCK as u64 / 4;
/// A part up to this long is done once its middle is where it should be. In a longer file
/// that is one of so many parts, so the work does not grow with the file.
const EVEN: u64 = 32 * STEP;
const EVEN_PARTS: u64 = 32;
/// No part is cut further once it is one of so many.
const PARTS: u64 = 1024;
/// Old chunks to read, and stretches to look for in them, when nothing says where. This is
/// repeated a few times, but only while it helps. A stretch is found if its chunk happens to
/// be among those, so in a long file both numbers grow with the root of its size. From
/// 16 GiB on they stay, or the search would take longer than what it saves.
const CHUNKS: usize = 32;
const STRETCHES: u64 = 256;
const LONG: u64 = 256 << 20;
const MOST: u64 = 8;
const ROUNDS: usize = 8;

/// A chunk of the old version.
#[derive(Clone, Copy)]
pub(crate) struct Old {
    pub start: u64,
    pub id: Id,
    pub len: u32,
}
/// Old chunks that probably hold the content of a new one between them.
pub(crate) struct Near {
    /// Each with its place in the old file.
    pub chunks: Vec<(Id, u64)>,
    /// How far into the first of them the new chunk is expected to start, if they follow
    /// each other in the file. None says nothing.
    pub lead: Option<i64>,
}
impl Near {
    pub fn one(id: Id, start: u64) -> Self {
        Self {
            chunks: vec![(id, start)],
            lead: None,
        }
    }
}
/// All chunks of the old version in their order.
pub(crate) struct Chunks(pub Vec<Old>);
impl Chunks {
    fn size(&self) -> u64 {
        self.0.last().map_or(0, |c| c.start + u64::from(c.len))
    }
    /// The number of the chunk that holds this offset.
    fn around(&self, at: u64) -> Option<usize> {
        let n = self.0.partition_point(|c| c.start <= at).checked_sub(1)?;
        (at < self.size()).then_some(n)
    }
    pub fn holding(&self, at: u64) -> Option<Old> {
        Some(self.0[self.around(at)?])
    }
    /// The chunk that starts exactly here.
    pub fn starting(&self, at: u64) -> Option<Old> {
        self.holding(at).filter(|c| c.start == at)
    }
    /// The chunk around the middle of a stretch, and with it the neighbours that hold most
    /// of the rest, as long as there are no more than this.
    fn covering(&self, (start, end): (i64, i64), most: usize) -> Option<Range<usize>> {
        let around = self.around(u64::try_from(start + (end - start) / 2).ok()?)?;
        let shared = |n: usize| {
            let Some(c) = self.0.get(n) else { return 0 };
            let from = c.start as i64;
            ((from + i64::from(c.len)).min(end) - from.max(start)).max(0)
        };
        let (mut first, mut last) = (around, around);
        while last - first + 1 < most {
            let before = first.checked_sub(1).map_or(0, shared);
            match (before, shared(last + 1)) {
                (0, 0) => break,
                (before, next) if before > next => first -= 1,
                _ => last += 1,
            }
        }
        Some(first..last + 1)
    }
    /// The chunks that hold what is between these places.
    pub fn between(&self, (start, end): (i64, i64)) -> Option<Near> {
        let mut near = self.covering((start, end), MAX_BASES)?;
        // Of a small file, all of it. Then it does not matter what moved where.
        if self.0.len() <= MAX_BASES {
            near = 0..self.0.len()
        }
        let chunks = &self.0[near];
        Some(Near {
            lead: Some(start - chunks[0].start as i64),
            chunks: chunks.iter().map(|c| (c.id, c.start)).collect(),
        })
    }
    /// The same for a chunk that starts and ends like these places, but holds nothing of a
    /// block between them, or something new.
    pub fn around_gap(&self, (start, end): (i64, i64), len: usize) -> Option<Near> {
        let half = len as i64 / 2;
        let sides = [(start, start + half), (end - half, end)];
        let mut chunks: Vec<(Id, u64)> = Vec::with_capacity(MAX_BASES);
        for side in sides {
            for n in self.covering(side, MAX_BASES / 2).unwrap_or(0..0) {
                let c = self.0[n];
                if chunks.iter().all(|(id, _)| *id != c.id) {
                    chunks.push((c.id, c.start))
                }
            }
        }
        (!chunks.is_empty()).then_some(Near { chunks, lead: None })
    }
}

/// A place in the new version and the same one in the old.
type Place = (u64, u64);
/// So many old bytes hold what so many new ones do. Neither is 0.
pub(crate) type Ratio = (u64, u64);
fn scale(n: i64, (old, new): Ratio) -> i64 {
    (i128::from(n) * i128::from(old) / i128::from(new.max(1))) as i64
}
/// What lies between two places that are known.
#[derive(Clone, Copy, Debug)]
struct Part {
    from: Place,
    to: Place,
    /// How often to halve it to come near enough to its ends, since nothing was found
    /// further away from them. 0 if nothing is known against its middle.
    missed: u32,
    /// Whether the last look found nothing.
    lost: bool,
    /// Whether there is nothing more to look for.
    done: bool,
}
impl Part {
    fn new(from: Place, to: Place) -> Self {
        Self {
            from,
            to,
            missed: 0,
            lost: false,
            done: to.0 - from.0 < 2 * STEP,
        }
    }
    fn len(&self) -> u64 {
        self.to.0 - self.from.0
    }
    fn open(&self) -> bool {
        self.missed > 0 && self.len() >= 4 * STEP
    }
    fn line(&self) -> Option<Ratio> {
        let old = self.to.1.checked_sub(self.from.1)?;
        (old > 0 && self.len() > 0).then_some((old, self.len()))
    }
    /// Whether rows may have come and gone in it evenly. A block that did leaves a part
    /// with far more on one side.
    fn even(&self, ratio: Ratio) -> bool {
        let usual = scale(self.len() as i64, ratio);
        let old = self.to.1 as i64 - self.from.1 as i64;
        let slack = SLACK as i64;
        old + slack >= usual / 2 && old <= usual * 2 + slack
    }
    /// Whether as much is in it on both sides, or nearly.
    fn level(&self, ratio: Ratio) -> bool {
        let old = self.to.1 as i64 - self.from.1 as i64;
        old.abs_diff(scale(self.len() as i64, ratio)) <= SLACK
    }
    fn front(&self, at: u64, ratio: Ratio) -> i64 {
        self.from.1 as i64 + scale(at as i64 - self.from.0 as i64, ratio)
    }
    fn back(&self, at: u64, ratio: Ratio) -> i64 {
        self.to.1 as i64 - scale(self.to.0 as i64 - at as i64, ratio)
    }
}
pub(crate) struct Map {
    parts: Vec<Part>,
    ratio: Ratio,
}
/// How to look at both versions.
pub(crate) struct Look<'a> {
    pub threads: usize,
    pub old: &'a Chunks,
    pub size: u64,
    /// Where the rows start in both, and how many old bytes hold a row for how many new.
    pub start: Place,
    pub ratio: Ratio,
    /// Samples of the new version from stretches that start here, so many of each.
    pub samples: &'a (dyn Fn(&[u64], usize) -> Result<Samples> + Sync),
    /// Pairs of places at which an old chunk holds such samples.
    pub find: &'a (dyn Fn(&Samples, Old) -> Result<Vec<Place>> + Sync),
}
/// The answer for one stretch.
struct Seen {
    at: Option<Place>,
    /// Whether its values repeat so much that they cannot tell where it was.
    dull: bool,
}
impl Look<'_> {
    /// The first of the expected places around which the old version holds this stretch.
    fn probe(&self, at: u64, expected: &[i64]) -> Result<Seen> {
        const SAMPLES: usize = 512;
        let samples = (self.samples)(&[at], SAMPLES)?;
        let dull = samples.dull();
        let mut tried = Vec::new();
        for start in expected {
            // Most of it is in the chunk around its middle, or else in the one next to that.
            let middle = start + scale(STRETCH as i64 / 2, self.ratio);
            let Some(n) = u64::try_from(middle).ok().and_then(|m| self.old.around(m)) else {
                continue;
            };
            let c = self.old.0[n];
            let (before, after) = (
                middle - c.start as i64,
                c.start as i64 + i64::from(c.len) - middle,
            );
            let beside = match before < after {
                true => n.checked_sub(1),
                false => Some(n + 1),
            };
            let beside = beside.filter(|_| before.min(after) < STRETCH as i64);
            for n in [Some(n), beside] {
                let Some(old) = n.and_then(|n| self.old.0.get(n)) else {
                    continue;
                };
                if tried.contains(&old.start) {
                    continue;
                }
                tried.push(old.start);
                let pairs = (self.find)(&samples, *old)?;
                if let Some((at, _)) = agree(pairs, self.ratio, samples.telling()) {
                    return Ok(Seen { at: Some(at), dull });
                }
            }
        }
        Ok(Seen { at: None, dull })
    }
    /// Look for stretches of what is still open in a few chunks from all over the old
    /// version, others in every round.
    fn search(&self, parts: &[Part], round: usize) -> Vec<Place> {
        const SAMPLES: usize = 64;
        let more = (self.size.max(self.old.size()) / LONG)
            .isqrt()
            .clamp(1, MOST);
        let total = open(parts);
        let step = (total / (STRETCHES * more)).max(STEP);
        let mut starts = Vec::new();
        for p in parts.iter().filter(|p| p.open()) {
            let last = p.to.0 - STRETCH as u64;
            starts.extend((p.from.0 + step / 2..last).step_by(step as usize))
        }
        if starts.is_empty() {
            return Vec::new();
        }
        let Ok(samples) = (self.samples)(&starts, SAMPLES) else {
            return Vec::new();
        };
        let apart = self.old.0.len().div_ceil(CHUNKS * more as usize);
        // Each round is in the middle of the widest gaps that those before it left.
        let first = apart * [4, 2, 6, 1, 3, 5, 7, 0][round] / 8;
        let olds: Vec<Old> = self
            .old
            .0
            .iter()
            .copied()
            .skip(first)
            .step_by(apart)
            .collect();
        let found = crate::parallel::map(self.threads, &olds, |old| {
            let mut each: Vec<Vec<Place>> = vec![Vec::new(); starts.len()];
            for pair in (self.find)(&samples, *old).unwrap_or_default() {
                let n = starts.partition_point(|at| *at <= pair.0);
                each[n.saturating_sub(1)].push(pair)
            }
            let each = each.into_iter().enumerate();
            each.filter_map(|(n, pairs)| Some((n, agree(pairs, self.ratio, SAMPLES)?)))
                .collect::<Vec<_>>()
        });
        let mut best: Vec<(usize, Place)> = vec![(0, (0, 0)); starts.len()];
        for (n, (place, votes)) in found.into_iter().flatten() {
            if votes > best[n].0 {
                best[n] = (votes, place)
            }
        }
        best.into_iter().filter(|b| b.0 > 0).map(|b| b.1).collect()
    }
    /// Find out until every part is even, or too short to look any further. Each round asks
    /// about all parts at once.
    fn settle(&self, parts: &mut Vec<Part>, dull: &mut (usize, usize), rounds: usize) {
        let even = EVEN.max(self.size / EVEN_PARTS);
        let least = (2 * STEP).max(self.size / PARTS);
        for _ in 0..rounds {
            let mut asked: Vec<(usize, u64, Vec<i64>)> = Vec::new();
            for (n, p) in parts.iter().enumerate().filter(|(_, p)| !p.done) {
                // Rows go more often in some places than in others, so what is true next to
                // this part probably goes on in it.
                let next_to = |n: Option<usize>| {
                    let p = n.and_then(|n| parts.get(n));
                    p.filter(|p| p.missed == 0 && p.even(self.ratio))
                        .and_then(Part::line)
                        .unwrap_or(self.ratio)
                };
                let (before, after) = (next_to(n.checked_sub(1)), next_to(Some(n + 1)));
                let step = p.len() >> (p.missed + 1);
                let ends = [p.from.0 + step, p.to.0 - step];
                // At first both are the middle.
                for at in &ends[..if p.missed == 0 { 1 } else { 2 }] {
                    let at = at - STRETCH as u64 / 2;
                    let line = p.line().map(|r| p.front(at, r));
                    let mut expected: Vec<i64> = line.into_iter().collect();
                    expected.extend([p.front(at, before), p.back(at, after)]);
                    asked.push((n, at, expected))
                }
            }
            if asked.is_empty() {
                return;
            }
            let seen = crate::parallel::map(self.threads, &asked, |(_, at, expected)| {
                // What cannot be read is no place. If it matters, others will say so.
                let missed = Seen {
                    at: None,
                    dull: false,
                };
                self.probe(*at, expected).unwrap_or(missed)
            });
            let mut found: Vec<Vec<Place>> = vec![Vec::new(); parts.len()];
            for ((n, ..), seen) in asked.iter().zip(&seen) {
                dull.0 += usize::from(seen.dull);
                dull.1 += 1;
                let p = &parts[*n];
                found[*n].extend(seen.at.filter(|at| p.from.0 < at.0 && at.0 < p.to.0))
            }
            let mut next = Vec::with_capacity(parts.len() + asked.len());
            for (mut p, places) in std::mem::take(parts).into_iter().zip(found) {
                if p.done || places.is_empty() {
                    p.missed += u32::from(!p.done);
                    p.lost = true;
                    p.done |= p.len() >> (p.missed + 1) < STEP;
                    next.push(p);
                    continue;
                }
                // The middle is where it should be.
                let there = |at: &Place| {
                    let line = p.line().map(|r| p.front(at.0, r));
                    line.is_some_and(|line| line.abs_diff(at.1 as i64) <= SLACK)
                };
                let settled = p.missed == 0 && p.len() <= even && there(&places[0]);
                for mut part in cut(p, &places) {
                    // What hid the middle still does. Look as near to the new place, and
                    // then further away again as long as that helps.
                    if !part.done && part.len() > p.len() / 2 {
                        part.missed = p.missed.saturating_sub(u32::from(!p.lost))
                    }
                    part.done |= settled || part.len() < least;
                    next.push(part)
                }
            }
            *parts = next
        }
    }
}
/// Bytes of the new version that nothing is known about.
fn open(parts: &[Part]) -> u64 {
    parts.iter().filter(|p| p.open()).map(Part::len).sum()
}
/// A part cut at places in it.
fn cut(p: Part, places: &[Place]) -> Vec<Part> {
    let mut from = p.from;
    let mut out = Vec::with_capacity(places.len() + 1);
    for at in places.iter().copied().chain([p.to]) {
        if at.0 > from.0 {
            out.push(Part::new(from, at));
            from = at
        }
    }
    out
}
/// The place that most of these pairs agree on, and how many do. None if they are few of
/// the samples that can tell, or if most pairs say something else.
fn agree(pairs: Vec<Place>, ratio: Ratio, telling: usize) -> Option<(Place, usize)> {
    // Rows that came or went in a stretch move its parts against each other, by less than
    // its length.
    const NEAR: i64 = STRETCH as i64 / 4;
    let mut moved: Vec<(i64, Place)> = pairs
        .iter()
        .map(|&(new, old)| (old as i64 - scale(new as i64, ratio), (new, old)))
        .collect();
    moved.sort_unstable();
    let (mut most, mut last) = (0..0, 0);
    for first in 0..moved.len() {
        while last < moved.len() && moved[last].0 - moved[first].0 <= NEAR {
            last += 1
        }
        if last - first > most.len() {
            most = first..last
        }
    }
    let votes = most.len();
    (votes >= 4 && votes * 16 >= telling && votes * 4 >= pairs.len())
        .then(|| (moved[most.start + votes / 2].1, votes))
}
impl Map {
    fn part(&self, at: u64) -> &Part {
        let n = self.parts.partition_point(|p| p.to.0 <= at);
        &self.parts[n.min(self.parts.len() - 1)]
    }
    /// Where a chunk starts and ends in the old version, if a block came or went within it
    /// that is too long to be among the chunks around either place.
    pub fn gap(&self, offset: u64, len: usize) -> Option<(i64, i64)> {
        let end = offset + len as u64;
        let first = self.part(offset).front(offset, self.ratio);
        let last = self.part(end - 1).back(end, self.ratio);
        let torn = |at| {
            let p = self.part(at);
            p.len() < 2 * STEP && !p.level(self.ratio)
        };
        let usual = scale(len as i64, self.ratio);
        ((last - first).abs_diff(usual) > STEP
            && [offset, offset + len as u64 / 2, end - 1]
                .into_iter()
                .any(torn))
        .then_some((first, last))
    }
    /// None if the versions seem to have nothing in common.
    pub fn new(look: &Look<'_>) -> Option<Self> {
        let (old_size, size) = (look.old.size(), look.size);
        if look.start.0 >= size || look.start.1 >= old_size {
            return None;
        }
        // That both end alike is as much a guess as the rest.
        let whole = Part::new(look.start, (size, old_size));
        let mut parts = vec![whole];
        let mut dull = (0, 0);
        // In a long file it takes many steps from both ends to where rows went unevenly. If
        // its middle is not where it should be, a few chunks from everywhere are cheaper.
        let long = look.old.0.len() > 8 * CHUNKS;
        look.settle(&mut parts, &mut dull, if long { 1 } else { usize::MAX });
        for round in 0..ROUNDS {
            let before = open(&parts);
            let mut places = look.search(&parts, round).into_iter().peekable();
            if places.peek().is_none() && (round > 0 || !long) {
                break;
            }
            let mut next = Vec::with_capacity(parts.len());
            for p in parts {
                let mut within = Vec::new();
                while let Some(at) = places.next_if(|at| at.0 < p.to.0) {
                    within.push(at)
                }
                match within.is_empty() {
                    true => next.push(p),
                    false => next.extend(cut(p, &within)),
                }
            }
            parts = next;
            look.settle(&mut parts, &mut dull, usize::MAX);
            // The rest is new then, or came from so many places that none helps. If nothing
            // was open before, the search is still to come.
            if before > 0 && open(&parts) * 4 > before * 3 {
                break;
            }
        }
        // Where the values repeat, chunks from about the same place are as good as any.
        let known = parts.len() > 1 || whole.len() < 2 * STEP || dull.0 * 2 > dull.1;
        known.then_some(Self {
            parts,
            ratio: look.ratio,
        })
    }
    /// Where the old version probably holds this stretch of the new one.
    pub fn span(&self, offset: u64, len: usize) -> Option<(i64, i64)> {
        let middle = offset + len as u64 / 2;
        let p = self.part(middle);
        let line = p.line().filter(|_| p.even(self.ratio));
        let lost = p.missed > 0 || line.is_none();
        let (before, after) = (
            middle.saturating_sub(p.from.0),
            p.to.0.saturating_sub(middle),
        );
        let (at, ratio) = if lost && before.min(after) < 2 * STEP {
            let side = if before <= after {
                p.front(middle, self.ratio)
            } else {
                p.back(middle, self.ratio)
            };
            (side, self.ratio)
        } else {
            let ratio = line?;
            (p.front(middle, ratio), ratio)
        };
        let half = scale(len as i64 / 2, ratio);
        Some((at - half, at + half))
    }
    /// The same for a chunk of which an old one holds some samples at these places.
    pub fn exact(
        (offset, len): (u64, usize),
        (start, end): (i64, i64),
        mut pairs: Vec<Place>,
    ) -> (i64, i64) {
        crate::diff::rising(&mut pairs);
        let (Some(first), Some(last)) = (pairs.first(), pairs.last()) else {
            return (start, end);
        };
        if pairs.len() < 4 {
            return (start, end);
        }
        let ratio = ((end - start).max(1) as u64, len.max(1) as u64);
        let before = scale((first.0 - offset) as i64, ratio);
        let after = scale((offset + len as u64 - last.0) as i64, ratio);
        (first.1 as i64 - before, last.1 as i64 + after)
    }
}
/// Bytes of a file from a place, fewer at its end.
pub(crate) fn stretch(file: &std::fs::File, at: u64) -> Result<Buffer> {
    let mut bytes = Buffer::new(STRETCH);
    let n = crate::format::read_some_at(file, &mut bytes, at)?;
    bytes.truncate(n);
    Ok(bytes)
}
