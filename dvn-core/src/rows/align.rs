//! Find equal runs and the next place to pair records in a bounded window.
use super::{
    Around, Frame, Job, Shared, Text, Walk, Window,
    delimited::{fields, open},
    fields::{content, mix},
    records::{Seek, line_end, line_start},
};
use crate::{
    Result,
    diff::{Span, common_suffix},
};
use std::ops::Range;

/// Where the lines that two ranges share at their end begin.
pub(super) fn shared_end<T: Text>(
    old: &mut T,
    new: &mut T,
    (x, y): &Span,
    around: Around,
    frame: &Frame,
) -> Result<std::result::Result<(u64, u64), Walk>> {
    let (mut a, mut b) = (x.end, y.end);
    while a > x.start && b > y.start {
        let (i, j) = (old.piece(a - 1), new.piece(b - 1));
        if i.0 == j.0 && i.1 == j.1 {
            let n = (i.1 + 1).min(a - x.start).min(b - y.start);
            a -= n;
            b -= n;
            continue;
        }
        let (s, t) = (old.before(a, x.start)?, new.before(b, y.start)?);
        let n = common_suffix(s, t);
        let all = n == s.len().min(t.len());
        a -= n as u64;
        b -= n as u64;
        if !all {
            break;
        }
    }
    // Whether a line starts where the range does. The versions hold the same bytes before
    // it, back to the floor.
    let edge = match around.floor {
        None => true,
        Some(floor) if floor < x.start => old.before(x.start, floor)?.last() == Some(&b'\n'),
        Some(_) => x.start == 0,
    };
    let starts = |side: &mut T, at: u64, begin: u64| -> Result<bool> {
        Ok(match at == begin {
            true => edge,
            false => side.before(at, begin)?.last() == Some(&b'\n'),
        })
    };
    if starts(old, a, x.start)? && starts(new, b, y.start)? {
        return Ok(Ok((a, b)));
    }
    // The shared bytes begin within a line. That line differs, and it ends at the next
    // line break. The versions agree from here to the end of the range, and beyond it as
    // far as the ceiling.
    let limit = around.ceiling.unwrap_or(x.end);
    Ok(match line_end(old, a, limit, frame)? {
        Seek::At(ahead) => Ok((a + ahead, b + ahead)),
        // No line break is left where the range ends a line, or where the file ends.
        Seek::End(ahead) if around.ceiling.is_none_or(|c| c == around.size) => {
            Ok((a + ahead, b + ahead))
        }
        Seek::End(_) => Err(Walk::Stuck),
        Seek::Long => Err(Walk::NotText),
    })
}

impl Window {
    pub(super) fn clear(&mut self) {
        self.bytes.clear();
        self.ends.clear();
        self.cells = None;
        self.whole = false
    }
    /// Hold up to `size` bytes from `from`. False if they are not text.
    pub(super) fn fill<T: Text>(
        &mut self,
        side: &mut T,
        (from, end): (u64, u64),
        size: usize,
        lines: usize,
    ) -> Result<bool> {
        let want = (end - from).min(size as u64) as usize;
        while self.bytes.len() < want {
            let part = side.after(from + self.bytes.len() as u64, end)?;
            let part = &part[..part.len().min(want - self.bytes.len())];
            if memchr::memchr(0, part).is_some() {
                return Ok(false);
            }
            self.bytes.extend_from_slice(part);
        }
        let mut at = self.ends.last().map_or(0, |&e| e as usize);
        while self.ends.len() < lines && at < self.bytes.len() {
            match memchr::memchr(b'\n', &self.bytes[at..]) {
                Some(n) => at += n + 1,
                // The last line of a file may end without a line break.
                None if from + self.bytes.len() as u64 == end => at = self.bytes.len(),
                None => break,
            }
            self.ends.push(at as u32);
        }
        self.whole = from + at as u64 == end;
        Ok(true)
    }
    pub(super) fn start(&self, i: usize) -> usize {
        if i == 0 { 0 } else { self.ends[i - 1] as usize }
    }
    fn line(&self, i: usize) -> &[u8] {
        &self.bytes[self.start(i)..self.ends[i] as usize]
    }
    /// Pick the shared fields of the lines that came since the last time. There is a zero
    /// byte between them, which no field holds, so equal bytes are equal fields. A line
    /// that does not have a field for every name keeps all it has, with a mark that makes
    /// it differ from every line that does.
    pub(super) fn pick(&mut self, shared: &Shared, new: bool) {
        let place = |&(was, now): &(usize, usize)| if new { now } else { was };
        let count = place(&shared.counts);
        let (cells, stops) = self.cells.get_or_insert_default();
        let mut all = Vec::new();
        for i in stops.len()..self.ends.len() {
            let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
            let line = &self.bytes[start..self.ends[i] as usize];
            let text = content(line);
            self.open |= open(text);
            all.clear();
            all.extend(fields(text, shared.comma));
            let mut put = |field: &[u8]| {
                cells.extend_from_slice(field);
                cells.push(0)
            };
            if all.len() == count {
                shared.places.iter().for_each(|p| put(all[place(p)]));
                cells.pop();
            } else {
                all.iter().for_each(|field| put(field));
                cells.extend_from_slice(b"\n\0")
            }
            cells.extend_from_slice(&line[text.len()..]);
            stops.push(cells.len() as u32)
        }
    }
    /// What a line is compared by: the line, or its shared fields if it is compared by
    /// name. This is asked for every line, so the choice is made when dvn is built.
    #[inline]
    pub(super) fn row<const NAMED: bool>(&self, i: usize) -> &[u8] {
        if !NAMED {
            return self.line(i);
        }
        match &self.cells {
            None => self.line(i),
            Some((cells, stops)) => {
                let start = if i == 0 { 0 } else { stops[i - 1] as usize };
                &cells[start..stops[i] as usize]
            }
        }
    }
    /// Has no line yet, though the range goes on.
    pub(super) fn short(&self) -> bool {
        !self.whole && self.ends.is_empty()
    }
    /// Has no line, and none will come.
    pub(super) fn over(&self) -> bool {
        self.whole && self.ends.is_empty()
    }
}

/// Widen the ranges in which two versions differ to whole lines, and join those that then
/// touch. Outside the ranges the versions are equal, so the old one alone is read. None if
/// a line is too long to be a row.
pub(crate) fn settle<T: Text>(
    old: &mut T,
    ranges: &[Span],
    size: u64,
    frame: &Frame,
) -> Result<Option<Vec<Span>>> {
    let mut out: Vec<Span> = Vec::new();
    for (n, (x, y)) in ranges.iter().enumerate() {
        let floor = out.last().map_or(0, |(x, _)| x.end);
        let ceiling = ranges.get(n + 1).map_or(size, |(x, _)| x.start);
        let (Seek::At(back) | Seek::End(back)) = line_start(old, x.start, floor, frame)? else {
            return Ok(None);
        };
        let (Seek::At(ahead) | Seek::End(ahead)) = line_end(old, x.end, ceiling, frame)? else {
            return Ok(None);
        };
        let span = (x.start - back..x.end + ahead, y.start - back..y.end + ahead);
        match out.last_mut() {
            Some(last) if last.0.end == span.0.start => {
                last.0.end = span.0.end;
                last.1.end = span.1.end
            }
            _ => out.push(span),
        }
    }
    Ok(Some(out))
}
pub(crate) fn read<T: Text>(side: &mut T, range: Range<u64>, into: &mut Vec<u8>) -> Result<()> {
    into.clear();
    while (into.len() as u64) < range.end - range.start {
        let part = side.after(range.start + into.len() as u64, range.end)?;
        if part.is_empty() {
            return Err(crate::bad("a file ended too early"));
        }
        into.extend_from_slice(part)
    }
    Ok(())
}

/// Where in `hay` the `lines` are, if that is one place only. Failing that, where rows
/// with the same first fields are.
pub(super) fn find(
    hay: &[u8],
    lines: &[u8],
    comma: Option<u8>,
    shared: Option<&Shared>,
    first: bool,
) -> Option<usize> {
    let starts = || {
        let rest = memchr::memchr_iter(b'\n', hay).map(|n| n + 1);
        first.then_some(0).into_iter().chain(rest)
    };
    let mut equal = starts().filter(|&at| hay[at..].starts_with(lines));
    if let Some(at) = equal.next() {
        return equal.next().is_none().then_some(at);
    }
    // First fields tell rows apart only if every one differs from the others.
    let comma = comma?;
    let (was, now) = shared.map_or((0, 0), |s| s.places[0]);
    let field = |line, n| fields(content(line), comma).nth(n).unwrap_or_default();
    let keys: Vec<&[u8]> = lines
        .split_inclusive(|&b| b == b'\n')
        .map(|l| field(l, was))
        .collect();
    let apart = (0..keys.len()).all(|i| !keys[i].is_empty() && !keys[..i].contains(&keys[i]));
    if keys.len() < 3 || !apart {
        return None;
    }
    let mut alike = starts().filter(|&at| {
        let mut rows = hay[at..].split_inclusive(|&b| b == b'\n');
        keys.iter().all(|k| {
            rows.next()
                .is_some_and(|row| row.ends_with(b"\n") && field(row, now) == *k)
        })
    });
    let at = alike.next()?;
    alike.next().is_none().then_some(at)
}

/// Hashes of the values of some rows, column by column in the same order for both versions.
pub(crate) struct Values {
    width: usize,
    hashes: Vec<u64>,
    /// Rows that do not have a value for every column. They are like no other row.
    broken: Vec<bool>,
}

impl Values {
    pub fn new(width: usize) -> Self {
        Self {
            width,
            hashes: Vec::new(),
            broken: Vec::new(),
        }
    }
    /// Take the values of the next row, or None if it has other columns.
    pub fn push(&mut self, row: Option<impl Iterator<Item = u64>>) {
        self.broken.push(row.is_none());
        self.hashes.extend(row.into_iter().flatten());
        self.hashes.resize(self.broken.len() * self.width, 0)
    }
    fn row(&self, n: usize) -> &[u64] {
        &self.hashes[n * self.width..][..self.width]
    }
}

/// Where among the rows of `now` those of `was` start, told by the columns that did not
/// change. That is the place where the most columns agree in each of the first rows. They
/// have to be half of all columns, and most rows after the first ones have to agree in them
/// as well. If several places are as good, only the `expected` one is taken.
pub(crate) fn resume(was: &Values, now: &Values, expected: Option<usize>) -> Option<usize> {
    const FIRST: usize = 8;
    let (rows, all) = (was.broken.len(), now.broken.len());
    let first = rows.min(FIRST);
    if first < 3 || all < first || was.broken[..first].contains(&true) {
        return None;
    }
    let agrees = |at: usize, column: usize| {
        (0..first).all(|n| was.row(n)[column] == now.row(at + n)[column])
    };
    let count = |at: usize| match now.broken[at..at + first].contains(&true) {
        true => 0,
        false => (0..was.width).filter(|&c| agrees(at, c)).count(),
    };
    let (mut best, mut place, mut single) = (0, 0, false);
    for at in 0..=all - first {
        let n = count(at);
        if n > best {
            (best, place, single) = (n, at, true)
        } else if n == best {
            single = false
        }
    }
    if best == 0 || best * 2 < was.width {
        return None;
    }
    match expected.filter(|&at| at <= all - first && count(at) == best) {
        Some(at) => place = at,
        None if !single => return None,
        None => {}
    }
    let same: Vec<usize> = (0..was.width).filter(|&c| agrees(place, c)).collect();
    let rest = first..rows.min(all - place);
    let others = rest.len();
    let like = |n: &usize| {
        let (a, b) = (was.row(*n), now.row(place + n));
        !was.broken[*n] && !now.broken[place + n] && same.iter().all(|&c| a[c] == b[c])
    };
    (rest.filter(like).count() * 2 >= others).then_some(place)
}

/// The same for lines of text: `lines` are whole lines of the old version, and `first` says
/// whether `hay` starts with a whole line of the new one.
fn realign(
    hay: &[u8],
    lines: &[u8],
    comma: Option<u8>,
    shared: Option<&Shared>,
    first: bool,
) -> Option<usize> {
    let comma = comma?;
    let whole =
        |text| <[u8]>::split_inclusive(text, |&b| b == b'\n').filter(|l| l.ends_with(b"\n"));
    let count = whole(lines)
        .next()
        .map(|l| fields(content(l), comma).count())?;
    let (counts, width) = match shared {
        Some(shared) => (shared.counts, shared.places.len()),
        None => ((count, count), count),
    };
    let mut all: Vec<u64> = Vec::new();
    let mut take = |values: &mut Values, line: &[u8], new: bool| {
        all.clear();
        let count = if new { counts.1 } else { counts.0 };
        all.extend(fields(content(line), comma).with_width(count).map(mix));
        let sound = all.len() == count;
        let place = |n: usize| match shared.map(|s| s.places[n]) {
            Some((was, now)) => all[if new { now } else { was }],
            None => all[n],
        };
        values.push(sound.then(|| (0..width).map(place)))
    };
    let (mut was, mut now) = (Values::new(width), Values::new(width));
    whole(lines).for_each(|line| take(&mut was, line, false));
    let mut at = match first {
        true => 0,
        false => hay.iter().position(|&b| b == b'\n')? + 1,
    };
    let mut starts = Vec::new();
    for line in whole(&hay[at..]) {
        starts.push(at);
        take(&mut now, line, true);
        at += line.len()
    }
    resume(&was, &now, None).map(|n| starts[n])
}

/// Cut a long range into parts that can be compared side by side. A cut is a place where
/// both versions hold the same lines, or rows with the same first fields, or rows that
/// agree in all columns but the ones that changed. It is looked
/// for where the lines of the old version should be in the new one. A cut that chance
/// puts in the wrong place makes the report longer. It cannot make it wrong, because
/// every part is compared in full. Returns what is left where no cut was found.
pub(crate) fn split<T: Text>(
    old: &mut T,
    new: &mut T,
    ((x, y), around): Job,
    comma: Option<u8>,
    shared: Option<&Shared>,
    frame: &Frame,
    mut push: impl FnMut(Job) -> Result<()>,
) -> Result<Option<Job>> {
    let (mut p, mut q) = (x.start, y.start);
    // What is before the part that comes next. After a cut it starts a line.
    let mut floor = around.floor;
    let (mut lines, mut hay) = (Vec::new(), Vec::new());
    let mut target = p + frame.stride;
    while target + frame.stride / 2 < x.end && q < y.end {
        let Seek::At(ahead) = line_end(old, target, x.end, frame)? else {
            break;
        };
        let from = target + ahead;
        // Long rows need more bytes for a few of them.
        let mut most = frame.needle as u64;
        loop {
            read(old, from..x.end.min(from + most), &mut lines)?;
            let few = lines.iter().filter(|b| **b == b'\n').nth(2).is_none();
            if !few || most >= x.end - from || most >= frame.reach / 2 {
                break;
            }
            most *= 2
        }
        // Whole lines: two at least, eight at most.
        let mut ends = lines
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .map(|(n, _)| n + 1);
        let found = match ends.nth(1) {
            None => None,
            Some(second) => {
                let more = &lines[..];
                let lines = &lines[..ends.take(6).last().unwrap_or(second)];
                // Either nothing came or went since the last cut, or it did so evenly.
                let gone = from - p;
                let even = (gone as u128 * (y.end - q) as u128 / (x.end - p) as u128) as u64;
                let mut found = None;
                for guess in [gone, even] {
                    let lo = (q + guess).saturating_sub(frame.reach).max(q).min(y.end);
                    let hi = y.end.min(q + guess + frame.reach + lines.len() as u64);
                    if found.is_none() && lo < hi {
                        read(new, lo..hi, &mut hay)?;
                        let first = lo == q && floor.is_none();
                        found = find(&hay, lines, comma, shared, first)
                            .or_else(|| realign(&hay, more, comma, shared, first))
                            .map(|n| lo + n as u64);
                    }
                }
                found
            }
        };
        match found {
            Some(to) => {
                let part = Around {
                    floor,
                    ceiling: None,
                    ..around
                };
                push(((p..from, q..to), part))?;
                (p, q) = (from, to);
                floor = None
            }
            None => return Ok(Some(((p..x.end, q..y.end), Around { floor, ..around }))),
        }
        target = from + frame.stride;
    }
    let rest = ((p..x.end, q..y.end), Around { floor, ..around });
    let (old, new) = (x.end - p, y.end - q);
    if old != 0 && new != 0 && old.abs_diff(new) > frame.most as u64 {
        return Ok(Some(rest));
    }
    push(rest)?;
    Ok(None)
}
