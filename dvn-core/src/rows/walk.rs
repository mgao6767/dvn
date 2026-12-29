//! Walk aligned records and report the edits between them.
use super::{
    Around, Frame, Job, Piece, Reading, Row, Shared, Step, Text, Walk, Window,
    align::{read, shared_end, split},
    fields,
    fields::{content, lead, mix, pairs},
    note,
    records::{Seek, line_start},
};
use crate::{
    Result,
    diff::Span,
    guide::{self, Known, Notes},
    parallel::{More, Spare},
};
use std::ops::Range;

struct Pairing<'a, 'b, const NAMED: bool> {
    was: &'a Window,
    now: &'a Window,
    comma: Option<u8>,
    known: &'a mut Known<'b>,
    steps: &'a mut Vec<Step>,
    /// Steps up to the last pair that is more than a guess. Later lines may have their
    /// partners beyond the windows.
    sure: usize,
}

impl<const NAMED: bool> Pairing<'_, '_, NAMED> {
    fn push(&mut self, step: Step) {
        match (self.steps.last_mut(), step) {
            (Some(Step::Same(n)), Step::Same(k)) => *n += k,
            _ => self.steps.push(step),
        }
    }
    /// The last step is a sure pair. Equal lines are left for the next round, which passes
    /// them unread. Rows that agree only in the shared columns would not be passed.
    fn settle(&mut self) {
        let left = !NAMED && matches!(self.steps.last(), Some(Step::Same(_)));
        self.sure = self.steps.len() - usize::from(left)
    }
    fn apart(&mut self, x: Range<usize>, y: Range<usize>) {
        x.for_each(|_| self.push(Step::Removed));
        y.for_each(|_| self.push(Step::Added));
    }
    /// One old line and the new line that belongs to it.
    fn one(&mut self, i: usize, j: usize) {
        let same = self.was.row::<NAMED>(i) == self.now.row::<NAMED>(j);
        self.push(if same { Step::Same(1) } else { Step::Changed })
    }
    /// Lines that have no equal partner. They are one row if their first fields are equal,
    /// or half of all fields are.
    fn block(&mut self, x: Range<usize>, y: Range<usize>) {
        let Some(comma) = self.comma.filter(|_| !x.is_empty() && !y.is_empty()) else {
            return self.apart(x, y);
        };
        let split = |w: &Window, lines: Range<usize>| {
            // There is at least a separator between two of them.
            let bytes: usize = lines.clone().map(|i| w.row::<NAMED>(i).len()).sum();
            let mut all = guide::Fields::new(lines.len(), bytes + lines.len());
            lines.for_each(|i| all.push(fields(content(w.row::<NAMED>(i)), comma).map(mix)));
            all
        };
        let (a, b) = (split(self.was, x.clone()), split(self.now, y.clone()));
        let (mut i, mut j) = (x.start, y.start);
        for pair in guide::partners(&a, &b, self.known) {
            let (old, new) = (x.start + pair.old, y.start + pair.new);
            self.apart(i..old, j..new);
            self.one(old, new);
            if pair.sure {
                self.settle()
            }
            (i, j) = (old + 1, new + 1)
        }
        self.apart(i..x.end, j..y.end)
    }
    /// Pair every line of both windows.
    fn run(&mut self) {
        let hashes = |w: &Window| -> Vec<u64> {
            (0..w.ends.len()).map(|i| mix(w.row::<NAMED>(i))).collect()
        };
        let (a, b) = (hashes(self.was), hashes(self.now));
        let (mut i, mut j) = (0, 0);
        // Equal hashes are a guess. The lines themselves decide.
        let same = |this: &mut Self, i: usize, j: usize, n: usize| {
            for k in 0..n {
                if this.was.row::<NAMED>(i + k) == this.now.row::<NAMED>(j + k) {
                    this.push(Step::Same(1));
                    this.settle()
                } else {
                    this.block(i + k..i + k + 1, j + k..j + k + 1)
                }
            }
        };
        for (x, y) in pairs(&a, &b) {
            same(self, i, j, x.start - i);
            self.block(x.clone(), y.clone());
            (i, j) = (x.end, y.end);
        }
        same(self, i, j, a.len() - i);
    }
}

/// Pair the lines of two windows, and tell how many steps are settled whatever comes next.
pub(super) fn pair<const NAMED: bool>(
    was: &Window,
    now: &Window,
    (comma, known): (Option<u8>, &mut Known),
    steps: &mut Vec<Step>,
) -> usize {
    let mut pairing = Pairing::<NAMED> {
        was,
        now,
        comma,
        known,
        steps,
        sure: 0,
    };
    pairing.run();
    pairing.sure
}

/// Report the lines in which two ranges differ, in the order of the file. A range that
/// starts or ends within a line is widened to whole lines first, into what the versions
/// share around it. With `shared`, lines that agree in the shared columns are equal. Equal
/// bytes then say nothing about two rows, and the ranges have to cover both files. `by` are
/// columns that told rows apart all over both versions, if they are known.
pub(crate) fn walk<T: Text>(
    old: &mut T,
    new: &mut T,
    (span, around): Job,
    comma: Option<u8>,
    shared: Option<&Shared>,
    (frame, by, spare): (&Frame, &[usize], &Spare),
    emit: &mut impl FnMut(Row<'_>),
) -> Result<Walk> {
    let job = (span.clone(), around);
    let more = &mut More::new(spare);
    let end = pass(old, new, job, comma, shared, (frame, true, by), more, emit)?;
    let Walk::Lost(p, q) = end else {
        return Ok(end);
    };
    // No line of either window is in the other one. Look for them in all that is left.
    let floor = None;
    let rest = ((p..span.0.end, q..span.1.end), Around { floor, ..around });
    let (cuts, by) = search(old, new, &rest, (comma, shared), frame)?;
    for job in guided(rest, cuts) {
        let end = pass(
            old,
            new,
            job,
            comma,
            shared,
            (frame, false, &by),
            more,
            emit,
        )?;
        if end != Walk::Done {
            return Ok(end);
        }
    }
    Ok(Walk::Done)
}

/// Look at all lines of a range for places where both versions belong together.
pub(super) fn search<T: Text>(
    old: &mut T,
    new: &mut T,
    job: &Job,
    columns: (Option<u8>, Option<&Shared>),
    frame: &Frame,
) -> Result<guide::Cuts> {
    let ((x, y), _) = job;
    let read = reading(old, new, job, columns, frame)?;
    let whole = |range: &Range<u64>| pieces(range, starts(job), u64::MAX).next();
    guide::cuts((x, y), read.0.width(), steps(frame), |ask| {
        let notes = |side: &mut T, range, reading| match whole(range) {
            Some(piece) => note(side, &piece, reading, ask, frame),
            None => Ok(Notes::new(ask)),
        };
        Ok((notes(old, x, &read.0)?, notes(new, y, &read.1)?))
    })
}

/// The jobs between these cuts.
pub(crate) fn guided(((x, y), around): Job, cuts: Vec<(u64, u64)>) -> impl Iterator<Item = Job> {
    let (start, end) = ((x.start, y.start), (x.end, y.end));
    guide::parts((x, y), cuts).map(move |(x, y)| {
        let floor = around.floor.filter(|_| (x.start, y.start) == start);
        let ceiling = around.ceiling.filter(|_| (x.end, y.end) == end);
        let around = Around {
            floor,
            ceiling,
            ..around
        };
        ((x, y), around)
    })
}

/// The same, which gives up if `seek` is set and no line finds its partner nearby.
#[allow(clippy::too_many_arguments)]
pub(super) fn pass<T: Text>(
    old: &mut T,
    new: &mut T,
    (span, around): Job,
    comma: Option<u8>,
    shared: Option<&Shared>,
    (frame, seek, by): (&Frame, bool, &[usize]),
    more: &mut More<'_>,
    emit: &mut impl FnMut(Row<'_>),
) -> Result<Walk> {
    let still = shared.is_none();
    let (a1, b1) = match still {
        true => match shared_end(old, new, &span, around, frame)? {
            Ok(ends) => ends,
            Err(end) => return Ok(end),
        },
        false => (span.0.end, span.1.end),
    };
    // Fields that were picked have a zero byte between them.
    let comma = if shared.is_some() { Some(0) } else { comma };
    let (mut p, mut q) = (span.0.start, span.1.start);
    // How far back the start of a line is looked for, and whether a line starts there.
    let mut floor = around.floor.map_or((p, true), |floor| (floor, floor == 0));
    let (mut was, mut now) = (Window::default(), Window::default());
    let mut steps = Vec::new();
    let mut size = frame.first;
    let mut known = Known::new(by);
    loop {
        let same = match still {
            true => lead(old, new, p..a1, q..b1)?,
            false => 0,
        };
        if p + same == a1 && q + same == b1 {
            return Ok(Walk::Done);
        }
        let back = match line_start(old, p + same, floor.0, frame)? {
            Seek::At(back) => back,
            Seek::End(back) if floor.1 => back,
            Seek::End(_) => return Ok(Walk::Stuck),
            Seek::Long => return Ok(Walk::NotText),
        };
        // The first time this may lead back before the range.
        p = p + same - back;
        q = q + same - back;
        if size <= frame.near && more.held() {
            // The next lines are near each other again.
            (was, now, steps) = Default::default();
            more.release()
        }
        was.clear();
        now.clear();
        // The steps that are settled. Those after them wait for the next windows.
        let settled = loop {
            if size > frame.near {
                more.take()
            }
            if !was.fill(old, (p, a1), size, frame.lines)?
                || !now.fill(new, (q, b1), size, frame.lines)?
            {
                return Ok(Walk::NotText);
            }
            if was.short() || now.short() {
                if size >= frame.most {
                    return Ok(Walk::NotText);
                }
                size *= 2;
                continue;
            }
            if let Some(shared) = shared {
                was.pick(shared, false);
                now.pick(shared, true);
                if was.open || now.open {
                    return Ok(Walk::Open);
                }
            }
            steps.clear();
            let sure = match shared.is_some() {
                true => pair::<true>(&was, &now, (comma, &mut known), &mut steps),
                false => pair::<false>(&was, &now, (comma, &mut known), &mut steps),
            };
            if was.whole && now.whole {
                break steps.len();
            }
            if sure != 0 {
                size = frame.first;
                break sure;
            }
            let over = was.over() || now.over();
            if size < frame.most && !over {
                size *= 2;
                continue;
            }
            if seek && !over && !was.whole && !now.whole {
                return Ok(Walk::Lost(p, q));
            }
            // If one side has far more left, the other one lacks its next lines.
            let left = (a1 - p, b1 - q);
            if left.0 / 2 > left.1 && !was.whole {
                steps.clear();
                steps.resize(was.ends.len(), Step::Removed);
                break steps.len();
            }
            if left.1 / 2 > left.0 && !now.whole {
                steps.clear();
                steps.resize(now.ends.len(), Step::Added);
                break steps.len();
            }
            let paired = |s: &Step| matches!(s, Step::Same(_) | Step::Changed);
            if let Some(last) = steps.iter().rposition(paired) {
                size = frame.first;
                break last + 1;
            }
            // Nothing pairs within the largest windows, so these lines were replaced. A
            // side that is at its end keeps its lines for what the other side holds later.
            steps.clear();
            if !was.whole {
                steps.resize(was.ends.len(), Step::Removed)
            }
            if !now.whole {
                steps.resize(steps.len() + now.ends.len(), Step::Added)
            }
            break steps.len();
        };
        if settled == 0 {
            // The first lines differ, so they cannot be a pair. Never loop on a mistake.
            return Ok(Walk::NotText);
        }
        let (mut i, mut j) = (0, 0);
        for step in &steps[..settled] {
            let at = |w: &Window, from: u64, n: usize| from + w.start(n) as u64;
            let (x, y) = (at(&was, p, i), at(&now, q, j));
            match *step {
                Step::Same(n) => {
                    i += n;
                    j += n;
                    continue;
                }
                Step::Changed => {
                    i += 1;
                    j += 1
                }
                Step::Removed => i += 1,
                Step::Added => j += 1,
            }
            let (old, new) = (x..at(&was, p, i), y..at(&now, q, j));
            emit(Row {
                was: &was.bytes[(old.start - p) as usize..(old.end - p) as usize],
                now: &now.bytes[(new.start - q) as usize..(new.end - q) as usize],
                old,
                new,
            });
        }
        p += was.start(i) as u64;
        q += now.start(j) as u64;
        floor = (p, true);
    }
}

/// Give every range in which the chunks differ to `push`, a long one in parts, from the
/// range `next` on. If the ranges are not `settled`, each comparison widens its own to whole
/// lines and tells when it cannot. Stops where a range cannot be cut, and returns what is
/// left of it, and the number of the range after it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan<T: Text>(
    old: &mut T,
    new: &mut T,
    (ranges, next, size): (&[Span], usize, u64),
    settled: bool,
    comma: Option<u8>,
    shared: Option<&Shared>,
    frame: &Frame,
    mut push: impl FnMut(Job) -> Result<()>,
) -> Result<Option<(usize, Job)>> {
    for (n, (x, y)) in ranges.iter().enumerate().skip(next) {
        let around = Around {
            floor: (!settled).then(|| n.checked_sub(1).map_or(0, |n| ranges[n].0.end)),
            ceiling: (!settled).then(|| ranges.get(n + 1).map_or(size, |next| next.0.start)),
            size,
        };
        let job = ((x.clone(), y.clone()), around);
        let long = (x.end - x.start).max(y.end - y.start);
        if long < (2 * frame.stride).min(frame.most as u64) {
            push(job)?;
            continue;
        }
        let mut frame = *frame;
        if long < 2 * frame.stride {
            frame.stride = frame.stride.min(frame.most as u64)
        }
        if let Some(rest) = split(old, new, job, comma, shared, &frame, &mut push)? {
            return Ok(Some((n + 1, rest)));
        }
    }
    Ok(None)
}

impl Piece {
    pub fn reach(&self) -> Range<u64> {
        self.from..self.end.min(self.bytes.end + 1)
    }
}

/// Whether a line starts where the job does.
pub(crate) fn starts(((x, _), around): &Job) -> bool {
    around.floor.is_none() || x.start == 0
}

/// Cut a range into pieces. Each has the lines that start in it.
pub(crate) fn pieces(range: &Range<u64>, line: bool, size: u64) -> impl Iterator<Item = Piece> {
    let (mut at, end) = (range.start, range.end);
    let first = at;
    std::iter::from_fn(move || {
        let start = at;
        (start < end).then(|| {
            at = end.min(start.saturating_add(size));
            Piece {
                bytes: start..at,
                end,
                from: if start == first { start } else { start - 1 },
                line: line && start == first,
            }
        })
    })
}

impl Reading {
    pub fn width(&self) -> usize {
        self.picks.len()
    }
}

/// How to read the lines of both versions. Without names, columns go by their place.
pub(crate) fn reading<T: Text>(
    old: &mut T,
    new: &mut T,
    job: &Job,
    (comma, shared): (Option<u8>, Option<&Shared>),
    frame: &Frame,
) -> Result<(Reading, Reading)> {
    let of = |count, picks| Reading {
        comma,
        count,
        picks,
    };
    if let Some(shared) = shared {
        let picks = shared.places.iter().copied();
        let (a, b): (Vec<_>, Vec<_>) = picks.unzip();
        return Ok((of(shared.counts.0, a), of(shared.counts.1, b)));
    }
    let Some(comma) = comma else {
        return Ok((of(1, vec![0]), of(1, vec![0])));
    };
    let count = |side: &mut T, range: &Range<u64>| -> Result<usize> {
        let mut size = frame.first as u64;
        let mut bytes = Vec::new();
        loop {
            let end = range.end.min(range.start + size);
            read(side, range.start..end, &mut bytes)?;
            let mut lines = bytes.split_inclusive(|&b| b == b'\n');
            if !starts(job) {
                lines.next();
            }
            match lines.next() {
                Some(line) if line.ends_with(b"\n") => {
                    return Ok(fields(content(line), comma).count());
                }
                _ if end == range.end || size >= frame.most as u64 => return Ok(1),
                _ => size *= 2,
            }
        }
    };
    let counts = (count(old, &job.0.0)?, count(new, &job.0.1)?);
    let both: Vec<_> = (0..counts.0.min(counts.1)).collect();
    Ok((of(counts.0, both.clone()), of(counts.1, both)))
}
pub(crate) fn steps(frame: &Frame) -> guide::Steps {
    guide::Steps {
        jump: frame.most as u64 / 4,
        stride: frame.stride,
    }
}
