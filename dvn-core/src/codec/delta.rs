use super::{MAX_DEPTH, PATCH, XOR, compress, sample_compressible};
use crate::{
    Result, bad,
    buffer::Buffer,
    format::{Id, Reader},
};

/// A patch at the same place is kept if it is at most nine tenths of this part of what the
/// chunk takes alone. Changes in place leave a short patch. A long one means that content moved, and
/// then copies from the old chunk do far better.
pub(crate) const SHORT: usize = 8;

/// A patch or XOR mask starts with its tag and the ID of its base.
pub(super) const HEAD: usize = 33;
fn varint(mut n: u32, out: &mut Vec<u8>) {
    while n >= 128 {
        out.push(n as u8 | 128);
        n >>= 7
    }
    out.push(n as u8);
}
pub(super) fn number(r: &mut Reader<'_>) -> Result<usize> {
    let mut n = 0u32;
    for shift in (0..32).step_by(7) {
        let b = r.take(1)?[0];
        if shift == 28 && b > 15 {
            return Err(bad("patch integer overflow"));
        }
        n |= u32::from(b & 127) << shift;
        if b < 128 {
            if shift != 0 && b == 0 {
                return Err(bad("noncanonical patch integer"));
            }
            return Ok(n as usize);
        }
    }
    Err(bad("unterminated patch integer"))
}
pub(super) fn patch(base: &[u8], raw: &[u8], budget: usize) -> Option<Vec<u8>> {
    let mut runs = Vec::new();
    let mut count = 0u32;
    let mut end = 0;
    let complete = crate::compare::AUTO.runs(base, raw, |range| {
        varint((range.start - end) as u32, &mut runs);
        varint(range.len() as u32, &mut runs);
        if runs.len() + range.len() + HEAD + 1 > budget {
            return false;
        }
        end = range.end;
        runs.extend_from_slice(&raw[range]);
        count += 1;
        true
    });
    if !complete {
        return None;
    }
    let mut out = Vec::with_capacity(runs.len() + 5);
    varint(count, &mut out);
    out.extend(runs);
    Some(out)
}

/// Bytes at the start and at the end that two chunks have in common. Where little was
/// inserted or removed, that is nearly all of them.
pub(crate) fn shared_ends(old: &[u8], new: &[u8]) -> usize {
    const STEP: usize = 64;
    let same = |a: &u8, b: &u8| a == b;
    let most = old.len().min(new.len());
    // Slices compare with the vectorised memcmp, bytes only within the last step.
    let mut head = 0;
    while head + STEP <= most && old[head..head + STEP] == new[head..head + STEP] {
        head += STEP
    }
    let rest = old[head..most].iter().zip(&new[head..most]);
    head += rest.take_while(|(a, b)| same(a, b)).count();
    let (old, new) = (&old[head..], &new[head..]);
    let most = old.len().min(new.len());
    let mut tail = 0;
    while tail + STEP <= most
        && old[old.len() - tail - STEP..old.len() - tail]
            == new[new.len() - tail - STEP..new.len() - tail]
    {
        tail += STEP
    }
    let rest = old[..old.len() - tail].iter().rev();
    let rest = rest.zip(new[..new.len() - tail].iter().rev());
    head + tail + rest.take_while(|(a, b)| same(a, b)).count()
}

/// Whether a chunk probably shares much with an older one. A wrong yes costs a search that
/// finds little, and a wrong no costs space.
pub(crate) fn resembles(old: &[u8], new: &[u8]) -> bool {
    resembles_from(old, new, None)
}

/// The same, where `old` is a stretch of the old file and the content of the new chunk is
/// expected to start `lead` bytes into it.
pub(crate) fn resembles_from(old: &[u8], new: &[u8], lead: Option<isize>) -> bool {
    // A sample counts only if every byte of it is there. Where a program moved the columns
    // of a table, about half of them are cut by the edge of a column, so three of eight
    // would be missed about one time in ten.
    const SAMPLES: usize = 16;
    // Shorter repeats, as between the changed values of a narrow table, save little and
    // take long to find.
    const SAMPLE: usize = 48;
    const REACH: isize = 4096;
    let ends = shared_ends(old, new);
    if ends > 0 && ends >= new.len() / 8 {
        return true;
    }
    if new.len() < SAMPLES * SAMPLE * 2 || old.len() < SAMPLE {
        return false;
    }
    let len = old.len() as isize;
    let place = |n: usize| (2 * n + 1) * new.len() / (2 * SAMPLES);
    // How far a sample of the new chunk has moved, if the old one has it between two places.
    let find = |n: usize, from: isize, to: isize| {
        let sample = &new[place(n)..place(n) + SAMPLE];
        let first = u64::from_le_bytes(sample[..8].try_into().unwrap());
        let from = from.clamp(0, len) as usize;
        let mut places = old[from..to.clamp(0, len) as usize].windows(SAMPLE);
        places
            .position(|w| u64::from_le_bytes(w[..8].try_into().unwrap()) == first && w == sample)
            .map(|at| (from + at) as isize - place(n) as isize)
    };
    let enough = |moves: &[isize]| {
        let near = |n: usize, moved: isize| {
            let at = place(n) as isize + moved;
            find(n, at - REACH, at + REACH + SAMPLE as isize).is_some()
        };
        let found = (0..SAMPLES).filter(|&n| moves.iter().any(|&moved| near(n, moved)));
        found.count() >= 3
    };
    // Several edits leave short ends. What comes before all of them is where it was, and
    // what comes after them has moved by the difference in length. Between small edits the
    // content lies near one of these two places.
    let grown = len - new.len() as isize;
    let both = [0, grown];
    let expected = match &lead {
        Some(lead) => std::slice::from_ref(lead),
        None => &both[..if grown == 0 { 1 } else { 2 }],
    };
    if enough(expected) {
        return true;
    }
    // Where the cuts moved as well, the content may lie anywhere in the old chunk. One
    // sample from the middle tells where, and the others must then be near it.
    let middle = [SAMPLES / 2, SAMPLES / 2 - 1];
    middle
        .into_iter()
        .any(|n| find(n, 0, len).is_some_and(|moved| enough(&[moved])))
}

/// Whether old chunks hold much of a new one, in whatever order. Where rows went all over a
/// table, hardly two stretches of it moved by the same distance.
pub(crate) fn scattered(old: &[u8], new: &[u8]) -> bool {
    // Where every third row went, about one in four stretches of this length is still
    // whole, so three of sixteen are enough.
    const SAMPLES: usize = 64;
    const SAMPLE: usize = 32;
    if new.len() < SAMPLES * SAMPLE * 2 {
        return false;
    }
    let start = |bytes: &[u8]| u64::from_le_bytes(bytes[..8].try_into().unwrap());
    let bit = |start: u64| start.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52;
    let sample = |n: usize| {
        let at = (2 * n + 1) * new.len() / (2 * SAMPLES);
        &new[at..at + SAMPLE]
    };
    let mut samples: Vec<_> = (0..SAMPLES)
        .map(|n| (start(sample(n)), sample(n)))
        .collect();
    samples.sort_unstable();
    // A bit for each start that occurs, to pass over nearly all old bytes at once.
    let mut starts = [0u64; 64];
    for (first, _) in &samples {
        starts[bit(*first) as usize / 64] |= 1 << (bit(*first) % 64)
    }
    let mut found = [false; SAMPLES];
    let mut count = 0;
    for there in old.windows(SAMPLE) {
        let first = start(there);
        if starts[bit(first) as usize / 64] & 1 << (bit(first) % 64) == 0 {
            continue;
        }
        let from = samples.partition_point(|sample| *sample < (first, there));
        let same = samples[from..].iter().zip(&mut found[from..]);
        for (_, found) in same.take_while(|(sample, _)| **sample == (first, there)) {
            count += usize::from(!*found);
            *found = true
        }
        if count * 16 >= SAMPLES * 3 {
            return true;
        }
    }
    false
}

/// A record this short is taken without asking whether another form is shorter still. It
/// is under half a percent of its chunk, so little is left to gain.
pub(crate) fn slight(raw_len: usize) -> usize {
    raw_len / 255
}
pub(super) fn head(tag: u8, base_id: Id) -> [u8; HEAD] {
    let mut head = [tag; HEAD];
    head[1..].copy_from_slice(&base_id);
    head
}
fn patched(raw: &[u8], base: &[u8], head: &[u8], budget: usize) -> Option<Buffer> {
    patch(base, raw, budget)
        .filter(|p| p.len() + head.len() <= budget)
        .map(|p| [head, &p].concat().into())
}

/// Longest patch that is kept without compressing the chunk for comparison. None if the
/// chunk is too short for such a patch.
pub(crate) fn tiny(raw_len: usize) -> Option<usize> {
    Some(slight(raw_len) * 9 / 10).filter(|budget| *budget > HEAD + 1)
}

/// The same patch as `delta` returns, if it is a tiny one.
pub(crate) fn tiny_patch(raw: &[u8], base: &[u8], base_id: Id, base_depth: u8) -> Option<Buffer> {
    if base_depth >= MAX_DEPTH || base.len() != raw.len() {
        return None;
    }
    patched(raw, base, &head(PATCH, base_id), tiny(raw.len())?)
}
pub(crate) fn delta(
    raw: &[u8],
    base: &[u8],
    base_id: Id,
    base_depth: u8,
    independent_size: usize,
) -> Option<Buffer> {
    if base_depth >= MAX_DEPTH || base.len() != raw.len() {
        return None;
    }
    let budget = independent_size * 9 / 10;
    if budget <= HEAD + 1 {
        return None;
    }
    let mut head = head(PATCH, base_id);
    let mut best = patched(raw, base, &head, budget);
    // A slight patch is not worth the pass over the chunk that the XOR form takes.
    let slight = slight(raw.len()).max(16);
    if best.as_ref().is_none_or(|p| p.len() - HEAD > slight) {
        let mut xor = Buffer::new(raw.len());
        for (out, (a, b)) in xor.iter_mut().zip(raw.iter().zip(base)) {
            *out = a ^ b
        }
        if sample_compressible(&xor) {
            head[0] = XOR;
            let most = best.as_ref().map_or(budget, |p| p.len() - 1);
            best = compress(&xor, &head, most).or(best)
        }
    }
    best
}
