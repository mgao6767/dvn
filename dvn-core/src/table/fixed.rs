//! Rows of a fixed number of bytes, which pages may interrupt.
use super::{number, varint};
use crate::{Result, bad, buffer::Buffer, format::Reader};
use std::sync::Arc;

/// The longest page and the longest row.
const LONGEST: u64 = 16 << 20;
/// The most runs of a row.
const RUNS: u64 = 4096;
/// Bytes of the rows that are taken apart in one go, so that they stay in the fastest cache.
const BLOCK: usize = 24 << 10;
/// Rows of such a block at least. Long rows need this many to fill whole cache lines.
const FEWEST: usize = 16;

/// `count` neighbouring columns of `width` bytes each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub width: u32,
    pub count: u32,
}
/// The shape of a stretch of such rows.
///
/// With pages, every page is `lead` bytes, `rows` rows one after another, and whatever is
/// left of the page. Without pages (`page` is 0, `lead` is 0 and `rows` is 0) rows follow
/// each other without end. All bytes outside rows keep their order and come first when
/// the bytes are split. Each column follows, from the first row to the last. The first
/// and the last row may be cut anywhere: a column then has the bytes that are there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fixed {
    pub page: u32,
    pub lead: u32,
    pub rows: u32,
    /// Bytes of a row, which is what all runs add up to.
    pub row: u32,
    /// Where the chunk starts in its page, or in its row if there are no pages.
    pub at: u32,
    pub runs: Arc<[Run]>,
}
impl Fixed {
    /// Bytes after which the pattern repeats.
    pub fn every(&self) -> u32 {
        if self.page == 0 { self.row } else { self.page }
    }
    /// Same length out as in.
    pub fn split(&self, raw: &[u8]) -> Buffer {
        let mut out = Buffer::new(raw.len());
        self.walk(raw.len(), &mut Gather { raw, out: &mut out });
        out
    }
    /// The inverse of `split`, which has one for any bytes.
    pub fn join(&self, bytes: &[u8]) -> Buffer {
        let mut out = Buffer::new(bytes.len());
        self.walk(
            bytes.len(),
            &mut Scatter {
                bytes,
                out: &mut out,
            },
        );
        out
    }
    pub fn write(&self, out: &mut Vec<u8>) {
        for n in [self.page, self.lead, self.rows, self.row, self.at] {
            varint(u64::from(n), out)
        }
        varint(self.runs.len() as u64, out);
        for run in self.runs.iter() {
            varint(u64::from(run.width), out);
            varint(u64::from(run.count), out)
        }
    }
    /// Refuses every shape that `split` could not work with.
    pub fn read(r: &mut Reader<'_>) -> Result<Self> {
        let page = up_to(LONGEST, r)?;
        let lead = up_to(LONGEST, r)?;
        let rows = up_to(LONGEST, r)?;
        let row = up_to(LONGEST, r)?;
        let at = up_to(LONGEST, r)?;
        if row == 0 {
            return Err(bad("rows of a table are empty"));
        }
        if page == 0 {
            if lead != 0 || rows != 0 || at >= row {
                return Err(bad("invalid start of a table's rows"));
            }
        } else {
            // No factor is above 2^24, so this cannot overflow.
            let used = u64::from(lead) + u64::from(rows) * u64::from(row);
            if rows == 0 || used > u64::from(page) || at >= page {
                return Err(bad("invalid pages of a table"));
            }
        }
        Ok(Self {
            page,
            lead,
            rows,
            row,
            at,
            runs: read_runs(r, u64::from(row))?,
        })
    }

    /// Say for every byte of a chunk of `len` bytes where it is among the split ones.
    /// `split` and `join` both follow this walk, in opposite directions.
    ///
    /// The work is at most proportional to `len` plus the number of runs, however many
    /// columns a row has. Each page that the chunk touches holds a byte of it. Going
    /// through all columns for a stretch of whole rows takes no more steps than one of
    /// these rows has bytes. In a cut row, runs without a byte in the chunk are skipped
    /// as a whole, and of the others only columns with such a byte are visited.
    /// Nothing is allocated.
    fn walk(&self, len: usize, mover: &mut impl Mover) {
        let plan = self.plan(len);
        let row = self.row as usize;
        let block = (BLOCK / row).max(FEWEST);
        let (mut seen, mut outside, mut done) = (0, 0, 0);
        for area in self.areas(len) {
            mover.bytes(seen, outside, area.from - seen);
            outside += area.from - seen;
            seen = area.to;
            let mut raw = area.from + area.cut(row);
            let mut left = area.to.saturating_sub(raw) / row;
            while left > 0 {
                let rows = left.min(block);
                self.whole(&plan, Rows { raw, done, rows }, mover);
                raw += rows * row;
                done += rows;
                left -= rows
            }
        }
        mover.bytes(seen, outside, len - seen);
        self.piece(&plan.first, |column, _| plan.start(column), mover);
        self.piece(
            &plan.last,
            |column, width| plan.body(column, width) + plan.whole * width,
            mover,
        );
    }
    /// The parts of a chunk that hold rows, one for each page it touches. They may be empty.
    fn areas(&self, len: usize) -> impl Iterator<Item = Area> + use<> {
        // Places are counted from the start of the first page, or row if there are no pages.
        let (at, end) = (self.at as usize, self.at as usize + len);
        let (step, lead, used) = match self.page as usize {
            0 => (end.max(1), 0, end),
            page => (page, self.lead as usize, (self.rows * self.row) as usize),
        };
        (0..end).step_by(step).map(move |page| {
            let start = page + lead;
            let from = start.clamp(at, end);
            Area {
                from: from - at,
                to: (start + used).clamp(at, end) - at,
                phase: from.saturating_sub(start),
            }
        })
    }
    fn plan(&self, len: usize) -> Plan {
        let row = self.row as usize;
        let mut plan = Plan {
            outside: len,
            ..Plan::default()
        };
        for area in self.areas(len) {
            plan.outside -= area.to - area.from;
            let cut = area.cut(row);
            if cut > 0 {
                let from = area.phase % row;
                plan.first = Piece {
                    raw: area.from,
                    from,
                    to: from + cut,
                }
            }
            let rest = area.to - area.from - cut;
            plan.whole += rest / row;
            if rest % row > 0 {
                plan.last = Piece {
                    raw: area.to - rest % row,
                    from: 0,
                    to: rest % row,
                }
            }
        }
        plan
    }
    /// Move all columns of a few whole rows.
    fn whole<M: Mover>(&self, plan: &Plan, rows: Rows, mover: &mut M) {
        let stride = self.row as usize;
        let mut column = 0;
        for run in self.runs.iter() {
            // A copy of a length known to the compiler takes one or two instructions.
            macro_rules! by_width {
                ($($width:literal)*) => {
                    match run.width {
                        $($width => columns(plan, rows, column, *run, |raw, split| {
                            mover.values::<$width>(raw, stride, split, rows.rows)
                        }),)*
                        width => columns(plan, rows, column, *run, |raw, split| {
                            let width = width as usize;
                            for i in 0..rows.rows {
                                mover.bytes(raw + i * stride, split + i * width, width)
                            }
                        }),
                    }
                };
            }
            by_width!(1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16);
            column += run.width as usize * run.count as usize
        }
    }
    /// Move the bytes of a cut row. `place` tells where the bytes of a column go, given
    /// its start in the row and its width.
    fn piece(&self, piece: &Piece, place: impl Fn(usize, usize) -> usize, mover: &mut impl Mover) {
        let mut start = 0;
        for run in self.runs.iter() {
            let width = run.width as usize;
            let end = start + width * run.count as usize;
            let (from, to) = (piece.from.max(start), piece.to.min(end));
            if from < to {
                let mut column = from - (from - start) % width;
                while column < to {
                    let (a, b) = (from.max(column), to.min(column + width));
                    mover.bytes(piece.raw + a - piece.from, place(column, width), b - a);
                    column += width
                }
            }
            start = end
        }
    }
}
fn up_to(most: u64, r: &mut Reader<'_>) -> Result<u32> {
    match number(r)? {
        n if n <= most => Ok(n as u32),
        _ => Err(bad("number in the shape of a table is too large")),
    }
}
fn read_runs(r: &mut Reader<'_>, row: u64) -> Result<Arc<[Run]>> {
    let count = up_to(RUNS, r)? as usize;
    // Each run takes two bytes or more, so a short record cannot ask for much memory.
    if count == 0 || count > r.0.len() / 2 {
        return Err(bad("invalid number of columns of a table"));
    }
    let mut runs = Vec::with_capacity(count);
    let mut left = row;
    for _ in 0..count {
        let (width, count) = (up_to(row, r)?, up_to(row, r)?);
        let bytes = u64::from(width) * u64::from(count);
        if bytes == 0 || bytes > left {
            return Err(bad("columns disagree with the rows of a table"));
        }
        left -= bytes;
        runs.push(Run { width, count })
    }
    if left != 0 {
        return Err(bad("columns disagree with the rows of a table"));
    }
    Ok(runs.into())
}

/// A part of the chunk that holds rows only.
struct Area {
    from: usize,
    to: usize,
    /// How far it starts behind the start of the page's first row.
    phase: usize,
}
impl Area {
    /// Bytes before the first row that starts here.
    fn cut(&self, row: usize) -> usize {
        match self.phase % row {
            0 => 0,
            phase => (row - phase).min(self.to - self.from),
        }
    }
}
/// The part of a cut row that is in the chunk.
#[derive(Default)]
struct Piece {
    /// Where it is in the chunk.
    raw: usize,
    /// Which bytes of the row it holds.
    from: usize,
    to: usize,
}
impl Piece {
    /// How many of its bytes are before this one of the row.
    fn before(&self, byte: usize) -> usize {
        byte.clamp(self.from, self.to) - self.from
    }
}
/// What has to be known of a chunk to tell where its columns go.
#[derive(Default)]
struct Plan {
    /// Bytes outside rows.
    outside: usize,
    /// Rows that are there from start to end.
    whole: usize,
    /// The row that the start of the chunk cuts, even if the end cuts it as well.
    first: Piece,
    /// The row that only the end cuts.
    last: Piece,
}
impl Plan {
    /// Where the column that starts at this byte of a row goes.
    fn start(&self, column: usize) -> usize {
        self.outside + self.whole * column + self.first.before(column) + self.last.before(column)
    }
    /// Where its values from whole rows go, behind what the first row has of it.
    fn body(&self, column: usize, width: usize) -> usize {
        self.start(column) + self.first.before(column + width) - self.first.before(column)
    }
}
/// A few whole rows, one after another.
#[derive(Clone, Copy)]
struct Rows {
    /// Where they start in the chunk.
    raw: usize,
    /// Whole rows of the chunk before them.
    done: usize,
    rows: usize,
}
/// Call `copy` for each column of a run with the places of its first value in the chunk
/// and among the split bytes.
#[inline(always)]
fn columns(plan: &Plan, rows: Rows, start: usize, run: Run, mut copy: impl FnMut(usize, usize)) {
    let width = run.width as usize;
    for i in 0..run.count as usize {
        let column = start + i * width;
        copy(
            rows.raw + column,
            plan.body(column, width) + rows.done * width,
        )
    }
}

/// Moves bytes between a chunk and its split form. `raw` is a place in the chunk and
/// `split` one in the split form.
trait Mover {
    fn bytes(&mut self, raw: usize, split: usize, len: usize);
    /// Values that are `stride` bytes apart in the chunk and side by side when split.
    /// There is at least one, and `stride` is at least their width.
    fn values<const W: usize>(&mut self, raw: usize, stride: usize, split: usize, count: usize);
}
struct Gather<'a> {
    raw: &'a [u8],
    out: &'a mut [u8],
}
impl Mover for Gather<'_> {
    #[inline(always)]
    fn bytes(&mut self, raw: usize, split: usize, len: usize) {
        self.out[split..][..len].copy_from_slice(&self.raw[raw..][..len])
    }
    #[inline(always)]
    fn values<const W: usize>(&mut self, raw: usize, stride: usize, split: usize, count: usize) {
        let rows = self.raw[raw..][..(count - 1) * stride + W].chunks(stride);
        let values = self.out[split..][..count * W].as_chunks_mut::<W>().0;
        for (value, row) in values.iter_mut().zip(rows) {
            value.copy_from_slice(&row[..W])
        }
    }
}
struct Scatter<'a> {
    bytes: &'a [u8],
    out: &'a mut [u8],
}
impl Mover for Scatter<'_> {
    #[inline(always)]
    fn bytes(&mut self, raw: usize, split: usize, len: usize) {
        self.out[raw..][..len].copy_from_slice(&self.bytes[split..][..len])
    }
    #[inline(always)]
    fn values<const W: usize>(&mut self, raw: usize, stride: usize, split: usize, count: usize) {
        let rows = self.out[raw..][..(count - 1) * stride + W].chunks_mut(stride);
        let values = self.bytes[split..][..count * W].as_chunks::<W>().0;
        for (value, row) in values.iter().zip(rows) {
            row[..W].copy_from_slice(value)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain generator, so that every run tests the same bytes.
    struct Random(u64);
    impl Random {
        fn next(&mut self) -> usize {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
            (self.0 >> 33) as usize
        }
        fn below(&mut self, n: usize) -> usize {
            self.next() % n
        }
        fn bytes(&mut self, len: usize) -> Vec<u8> {
            (0..len).map(|_| self.next() as u8).collect()
        }
    }
    /// `paged` is the page, its lead and its rows.
    fn shape(paged: (u32, u32, u32), at: u32, runs: &[(u32, u32)]) -> Fixed {
        Fixed {
            page: paged.0,
            lead: paged.1,
            rows: paged.2,
            row: runs.iter().map(|(width, count)| width * count).sum(),
            at,
            runs: runs
                .iter()
                .map(|&(width, count)| Run { width, count })
                .collect(),
        }
    }
    fn written(shape: &Fixed) -> Vec<u8> {
        let mut out = Vec::new();
        shape.write(&mut out);
        out
    }
    /// The definition, one byte at a time: sort the bytes by column and keep their order.
    fn simple(shape: &Fixed, raw: &[u8]) -> Vec<u8> {
        let mut column_of = Vec::new();
        let mut column = 0;
        for run in shape.runs.iter() {
            for _ in 0..run.count {
                column += 1;
                column_of.extend((0..run.width).map(|_| column))
            }
        }
        let mut keyed = Vec::new();
        for (i, byte) in raw.iter().enumerate() {
            let mut at = shape.at as usize + i;
            let mut outside = false;
            if shape.page != 0 {
                at %= shape.page as usize;
                let lead = shape.lead as usize;
                outside = at < lead || at >= lead + (shape.rows * shape.row) as usize;
                at = at.saturating_sub(lead)
            }
            let key = if outside {
                0
            } else {
                column_of[at % shape.row as usize]
            };
            keyed.push((key, *byte))
        }
        keyed.sort_by_key(|(key, _)| *key);
        keyed.into_iter().map(|(_, byte)| byte).collect()
    }
    fn check(shape: &Fixed, raw: &[u8]) {
        let split = shape.split(raw);
        assert!(split[..] == simple(shape, raw), "{shape:?} {}", raw.len());
        assert!(shape.join(&split)[..] == *raw, "{shape:?} {}", raw.len());
    }

    #[test]
    fn stored_form_is_fixed() {
        // Two rows of 2 and 4 bytes on a page with 2 bytes before and 2 behind them.
        let small = shape((16, 2, 2), 5, &[(2, 1), (4, 1)]);
        let raw: Vec<u8> = (0..20).collect();
        let split = [
            9, 10, 11, 12, // outside rows
            3, 4, 13, 14, 19, // first column
            0, 1, 2, 5, 6, 7, 8, 15, 16, 17, 18, // second column
        ];
        assert_eq!(small.split(&raw)[..], split);
        assert_eq!(small.join(&split)[..], raw);
        assert_eq!(written(&small), [16, 2, 2, 6, 5, 2, 2, 1, 4, 1]);
        let long = shape((65536, 200, 2), 300, &[(8, 100), (1, 3)]);
        assert_eq!(
            written(&long),
            [128, 128, 4, 200, 1, 2, 163, 6, 172, 2, 2, 8, 100, 1, 3]
        );
    }
    #[test]
    fn small_shapes_at_every_place() {
        let mut random = Random(1);
        let rows: [&[(u32, u32)]; 7] = [
            &[(1, 1)],
            &[(1, 3)],
            &[(2, 2), (1, 1)],
            &[(3, 1), (4, 1)],
            &[(8, 1), (5, 1)],
            &[(1, 1), (17, 1), (2, 1)],
            &[(8, 2), (3, 1), (1, 2)],
        ];
        for runs in rows {
            let row: u32 = runs.iter().map(|(width, count)| width * count).sum();
            for at in 0..row {
                for len in 0..row as usize * 3 + 2 {
                    check(&shape((0, 0, 0), at, runs), &random.bytes(len))
                }
            }
            for (lead, per_page, end) in [(0, 1, 0), (0, 2, 1), (2, 1, 0), (3, 3, 4)] {
                let page = lead + per_page * row + end;
                for at in 0..page {
                    for len in (0..page as usize * 2 + 3).step_by(1 + page as usize / 20) {
                        let shape = shape((page, lead, per_page), at, runs);
                        check(&shape, &random.bytes(len))
                    }
                }
            }
        }
    }
    #[test]
    fn random_shapes() {
        let mut random = Random(2);
        for round in 0..600 {
            let runs: Vec<(u32, u32)> = (0..1 + random.below(6))
                .map(|_| {
                    let width = [1, 2, 4, 8, 8, 1 + random.below(40)][random.below(6)];
                    (width as u32, 1 + random.below(12) as u32)
                })
                .collect();
            let row: u32 = runs.iter().map(|(width, count)| width * count).sum();
            let (mut paged, mut every) = ((0, 0, 0), row);
            if round % 3 != 0 {
                let (lead, rows) = (random.below(50) as u32, 1 + random.below(40) as u32);
                every = lead + rows * row + random.below(3) as u32 * 7;
                paged = (every, lead, rows)
            }
            let at = random.below(every as usize) as u32;
            // Now and then more rows than one block takes.
            let most = if round % 20 == 0 { 60_000 } else { 3000 };
            let len = random.below(most);
            check(&shape(paged, at, &runs), &random.bytes(len))
        }
    }
    #[test]
    fn far_more_columns_than_bytes() {
        // Walking through all of these columns each time would take minutes.
        let most = LONGEST as u32;
        let mut random = Random(3);
        let raw = random.bytes(1000);
        for _ in 0..200 {
            for len in [0, 1, 1000] {
                let at = random.below(most as usize - 1000) as u32;
                let inside = shape((0, 0, 0), at, &[(1, most)]);
                assert!(inside.split(&raw[..len])[..] == raw[..len]);
            }
            let first = 1 + random.below(999);
            let across = shape((0, 0, 0), most - first as u32, &[(1, most)]);
            let split = across.split(&raw);
            assert!(split[..] == [&raw[first..], &raw[..first]].concat());
            assert!(across.join(&split)[..] == raw);
        }
    }
    #[test]
    fn invalid_shapes_are_refused() {
        let read = |numbers: &[u64]| {
            let mut bytes = Vec::new();
            for n in numbers {
                varint(*n, &mut bytes)
            }
            Fixed::read(&mut Reader(&bytes))
        };
        let most = LONGEST;
        for good in [
            &[0, 0, 0, 6, 5, 2, 2, 1, 4, 1][..],
            &[0, 0, 0, most, most - 1, 1, 1, most],
            &[most, most - 1, 1, 1, most - 1, 1, 1, 1],
            &[14, 2, 2, 6, 13, 1, 3, 2],
        ] {
            assert!(read(good).is_ok(), "{good:?}");
        }
        for wrong in [
            &[0, 0, 0, 0, 0, 1, 1, 1][..],           // empty row
            &[0, 0, 0, 0, 0, 0],                     // empty row without runs
            &[0, 0, 0, most + 1, 0, 1, 1, most + 1], // long row
            &[0, 1, 0, 6, 0, 1, 6, 1],               // lead without pages
            &[0, 0, 1, 6, 0, 1, 6, 1],               // rows without pages
            &[0, 0, 0, 6, 6, 1, 6, 1],               // starts behind the row
            &[most + 1, 0, 1, 6, 0, 1, 6, 1],        // long page
            &[14, 2, 0, 6, 0, 1, 6, 1],              // page without rows
            &[13, 2, 2, 6, 0, 1, 6, 1],              // rows longer than the page
            &[14, 2, 1 << 62, 6, 0, 1, 6, 1],        // far too many rows
            &[14, 2, 2, 6, 14, 1, 6, 1],             // starts behind the page
            &[0, 0, 0, 6, 0, 0],                     // no runs
            &[0, 0, 0, 6, 0, 2, 6, 1],               // fewer runs than promised
            &[0, 0, 0, 6, 0, 2, 0, 1, 6, 1],         // width 0
            &[0, 0, 0, 6, 0, 2, 1, 0, 6, 1],         // count 0
            &[0, 0, 0, 6, 0, 1, 5, 1],               // runs too short
            &[0, 0, 0, 6, 0, 2, 6, 1, 1, 1],         // runs too long
            &[0, 0, 0, 6, 0, 1, 1 << 32, 1 << 32],   // product overflows
            &[0, 0, 0, 6, 0, 1, (1 << 32) + 6, 1],   // width overflows
        ] {
            assert!(read(wrong).is_err(), "{wrong:?}");
        }
        let many = |runs: u64| {
            let mut numbers = vec![0, 0, 0, runs, 0, runs];
            numbers.extend((0..runs * 2).map(|_| 1));
            read(&numbers)
        };
        assert!(many(RUNS).is_ok());
        assert!(many(RUNS + 1).is_err());
    }
    #[test]
    fn mutated_shapes_never_panic() {
        let mut random = Random(4);
        let shapes = [
            shape((0, 0, 0), 3, &[(8, 3), (2, 1)]),
            shape((40, 3, 3), 20, &[(2, 2), (4, 1), (3, 1)]),
            shape((65536, 32, 12), 40_000, &[(8, 600), (30, 2)]),
        ];
        let mut accepted = 0;
        for shape in &shapes {
            let bytes = written(shape);
            assert_eq!(Fixed::read(&mut Reader(&bytes)).unwrap(), *shape);
            for end in 0..bytes.len() {
                assert!(Fixed::read(&mut Reader(&bytes[..end])).is_err());
            }
            for _ in 0..20_000 {
                let mut bytes = bytes.clone();
                for _ in 0..1 + random.below(3) {
                    let at = random.below(bytes.len());
                    bytes[at] = match random.below(3) {
                        0 => random.next() as u8,
                        1 => bytes[at].wrapping_add(1),
                        _ => bytes[at].wrapping_sub(1),
                    }
                }
                let Ok(shape) = Fixed::read(&mut Reader(&bytes)) else {
                    continue;
                };
                accepted += 1;
                let len = random.below(300);
                let raw = random.bytes(len);
                assert!(shape.join(&shape.split(&raw))[..] == raw, "{shape:?}");
                assert!(shape.split(&shape.join(&raw))[..] == raw, "{shape:?}");
            }
        }
        assert!(accepted > 1000, "{accepted}");
    }
}
