//! Compare rows in order, resuming after equal stretches.
use super::{
    super::{layout::Format, show::Mark},
    Pair, Tables, Tally, Window,
    partition::{NEEDLE, STRIDE, batches},
};
use crate::{
    Result,
    diff::{Gap, Span},
    guide::{self, Ask, Fields, Known, Notes},
    rows::{self, Step},
};
use std::ops::Range;

impl Tables<'_> {
    /// Hashes that are equal for rows with equal values in all shared columns.
    fn hashes(&self, window: &Window, new: bool) -> Vec<u64> {
        let columns = self.columns;
        let read = |pair: &Pair, row: &[u8]| {
            let value = match new {
                true => self.new.value(pair.new, &row[pair.now.clone()]),
                false => self.old.value(pair.old, &row[pair.was.clone()]),
            };
            rows::mix(&value)
        };
        let all = |row: &[u8]| {
            let join =
                |h: u64, next: u64| (h.rotate_left(23) ^ next).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let h = columns.spans.iter().fold(0, |h, &(x, y, n)| {
                let at = if new { y } else { x };
                join(h, rows::mix(&row[at..at + n]))
            });
            let loose = columns.loose.iter();
            loose.fold(h, |h, &k| join(h, read(&columns.shared[k], row)))
        };
        window.iter().map(all).collect()
    }
    /// Pair the rows of two windows by their values. Rows without an equal partner are
    /// paired by the columns that stayed the same, or with the row most like them. Also
    /// tells how many steps are settled, whatever comes after the windows.
    fn pair(&self, was: &Window, now: &Window, known: &mut Known) -> (Vec<Step>, usize) {
        let (a, b) = (self.hashes(was, false), self.hashes(now, true));
        let mut steps = Vec::with_capacity(a.len().max(b.len()));
        let mut sure = 0;
        // Equal hashes are a guess. The rows themselves decide.
        let one = |steps: &mut Vec<Step>, i: usize, j: usize| {
            steps.push(match self.equal(was.row(i), now.row(j)) {
                true => Step::Same(1),
                false => Step::Changed,
            })
        };
        let apart = |steps: &mut Vec<Step>, removed: usize, added: usize| {
            steps.extend(std::iter::repeat_n(Step::Removed, removed));
            steps.extend(std::iter::repeat_n(Step::Added, added))
        };
        between(&rows::pairs(&a, &b), (a.len(), b.len()), |part| {
            let (x, y) = match part {
                Part::Paired(i, j) => {
                    one(&mut steps, i, j);
                    sure = steps.len();
                    return;
                }
                Part::Gap(x, y) if x.is_empty() || y.is_empty() => {
                    return apart(&mut steps, x.len(), y.len());
                }
                Part::Gap(x, y) => (x, y),
            };
            let fields = |window: &Window, rows: Range<usize>, new: bool| {
                let most = rows.len() * self.columns.shared.len();
                let mut all = Fields::new(rows.len(), most);
                rows.for_each(|n| all.push(self.values_of(window.row(n), new)));
                all
            };
            let (a, b) = (fields(was, x.clone(), false), fields(now, y.clone(), true));
            let (mut i, mut j) = (0, 0);
            for pair in guide::partners(&a, &b, known) {
                apart(&mut steps, pair.old - i, pair.new - j);
                one(&mut steps, x.start + pair.old, y.start + pair.new);
                if pair.sure {
                    sure = steps.len()
                }
                (i, j) = (pair.old + 1, pair.new + 1)
            }
            apart(&mut steps, x.len() - i, y.len() - j)
        });
        (steps, sure)
    }
    /// Values that a list of steps reports. A row that came or went counts with all.
    fn cost(&self, was: &Window, now: &Window, steps: &[Step]) -> usize {
        let (mut i, mut j) = (0, 0);
        let mut cost = 0;
        for step in steps {
            let (old, new) = taken(step);
            cost += match step {
                Step::Same(_) => 0,
                Step::Changed => self.differing(was.row(i), now.row(j)),
                _ => self.columns.shared.len(),
            };
            i += old;
            j += new
        }
        cost
    }
    /// Hashes of all shared values of some rows.
    fn values(&self, window: &Window, new: bool) -> rows::Values {
        let shared = &self.columns.shared;
        let mut values = rows::Values::new(shared.len());
        for row in window.iter() {
            values.push(Some(self.values_of(row, new)))
        }
        values
    }
    fn values_of(&self, row: &[u8], new: bool) -> impl Iterator<Item = u64> {
        let shared = self.columns.shared.iter();
        shared.map(move |pair| match (pair.exact, new) {
            (true, true) => rows::mix(&row[pair.now.clone()]),
            (true, false) => rows::mix(&row[pair.was.clone()]),
            (false, true) => rows::mix(&self.new.value(pair.new, &row[pair.now.clone()])),
            (false, false) => rows::mix(&self.old.value(pair.old, &row[pair.was.clone()])),
        })
    }
    /// Note the rows of one version, up to `most` at a time. None if they cannot be read.
    pub(super) fn note(
        &mut self,
        rows: Range<u64>,
        most: usize,
        new: bool,
        ask: &Ask,
    ) -> Result<Option<Notes>> {
        let side = if new { &self.new } else { &self.old };
        let mut window = Window::new(side.width());
        let mut notes = Notes::new(ask);
        let mut values = Vec::new();
        for next in batches(rows, most as u64) {
            let side = if new { &mut self.new } else { &mut self.old };
            if !side.read(next.clone(), &mut window.bytes)? {
                return Ok(None);
            }
            for (at, row) in next.zip(window.iter()) {
                values.clear();
                values.extend(self.values_of(row, new));
                notes.take(ask, at, &values)
            }
        }
        Ok(Some(notes))
    }
    /// Compare the rows of one part. If the versions lose each other, all rows that are left
    /// are searched for those that belong together. `by` are columns that told rows apart all
    /// over both versions, if they are known. False if they cannot be read.
    pub(super) fn walk(
        &mut self,
        part: Span,
        (most, by): (usize, &[usize]),
        tally: &mut Tally<'_>,
    ) -> Result<bool> {
        let (x, y) = match self.pass(part, (most, true, by), tally)? {
            End::Lost(rest) => rest,
            end => return Ok(end == End::Done),
        };
        let mut sound = true;
        let steps = steps(most, (STRIDE / self.old.width().max(1)) as u64);
        let (cuts, by) = guide::cuts((&x, &y), self.columns.shared.len(), steps, |ask| {
            let mut read = |rows: &Range<u64>, new| -> Result<Notes> {
                let notes = self.note(rows.clone(), most, new, ask)?;
                sound &= notes.is_some();
                Ok(notes.unwrap_or_else(|| Notes::new(ask)))
            };
            Ok((read(&x, false)?, read(&y, true)?))
        })?;
        for part in guide::parts((x, y), cuts) {
            sound = sound && self.pass(part, (most, false, &by), tally)? == End::Done
        }
        Ok(sound)
    }
    /// Cut a long part into parts of about `stride` rows that can be compared side by
    /// side. A cut is a place where a few rows of both versions agree in all columns but the
    /// ones that changed, at most `reach` rows from where they should be. A cut that chance
    /// puts in the wrong place makes the report longer. It cannot make it wrong, because
    /// every part is compared in full. Returns what is left where no cut was found.
    pub(super) fn cut(
        &mut self,
        (x, y): Span,
        (stride, reach): (u64, u64),
        push: &mut dyn FnMut(Span) -> Result<()>,
    ) -> Result<Option<Span>> {
        let mut was = Window::new(self.old.width());
        let mut now = Window::new(self.new.width());
        let (mut p, mut q) = (x.start, y.start);
        let mut target = p + stride;
        while target + stride / 2 < x.end && q < y.end {
            let few = target..x.end.min(target + NEEDLE);
            let found = match self.old.read(few, &mut was.bytes)? {
                true => self.resume((target - p, x.end - p), q..y.end, reach, &was, &mut now)?,
                // Whoever compares these rows finds out as well.
                false => None,
            };
            match found {
                Some(to) => {
                    push((p..target, q..to))?;
                    (p, q) = (target, to)
                }
                None => return Ok(Some((p..x.end, q..y.end))),
            }
            target += stride
        }
        let (old, new) = (x.end - p, y.end - q);
        if old != 0 && new != 0 && old.abs_diff(new) > stride {
            return Ok(Some((p..x.end, q..y.end)));
        }
        push((p..x.end, q..y.end))?;
        Ok(None)
    }
    /// Where in `y` the rows of `was` are, which come after `gone` of `all` old ones.
    fn resume(
        &mut self,
        (gone, all): (u64, u64),
        y: Range<u64>,
        reach: u64,
        was: &Window,
        now: &mut Window,
    ) -> Result<Option<u64>> {
        let left = y.end - y.start;
        // With as many rows on both sides they are most likely where they were.
        let still = left == all;
        if still {
            let at = y.start + gone;
            let rows = was.iter().count() as u64;
            if !self.new.read(at..at + rows, &mut now.bytes)? {
                return Ok(None);
            }
            if was.iter().zip(now.iter()).all(|(a, b)| self.equal(a, b)) {
                return Ok(Some(at));
            }
        }
        // Either nothing came or went since the last cut, or it did so evenly.
        let even = (u128::from(gone) * u128::from(left) / u128::from(all)) as u64;
        let old = self.values(was, false);
        for guess in [gone, even] {
            let at = y.start + guess;
            let lo = at.saturating_sub(reach).clamp(y.start, y.end);
            let hi = y.end.min(at + reach + NEEDLE);
            if lo < hi && self.new.read(lo..hi, &mut now.bytes)? {
                let expected = still.then_some((at - lo) as usize);
                if let Some(n) = rows::resume(&old, &self.values(now, true), expected) {
                    return Ok(Some(lo + n as u64));
                }
            }
            if even == gone {
                break;
            }
        }
        Ok(None)
    }
    /// The same, which gives up if `seek` is set and no row finds its partner nearby.
    fn pass(
        &mut self,
        (mut x, mut y): Span,
        (most, seek, by): (usize, bool, &[usize]),
        tally: &mut Tally<'_>,
    ) -> Result<End> {
        let mut was = Window::new(self.old.width());
        let mut now = Window::new(self.new.width());
        let mut known = Known::new(by);
        while !x.is_empty() || !y.is_empty() {
            // Array spans pair the same coordinates of the same variable.
            // A stored value on either side still needs the ordinary comparison.
            if self.columns.renamed.is_empty()
                && let Some((a, i)) = self.old.sparse(x.start)
                && let Some((b, j)) = self.new.sparse(y.start)
                && a == b
                && x.end - x.start == y.end - y.start
            {
                let skip = i.min(j).min(x.end - x.start);
                x.start += skip;
                y.start += skip;
                if x.is_empty() {
                    break;
                }
            }
            let next = |r: &Range<u64>| r.start..r.end.min(r.start + most as u64);
            let (u, v) = (next(&x), next(&y));
            if !self.old.read(u.clone(), &mut was.bytes)?
                || !self.new.read(v.clone(), &mut now.bytes)?
            {
                return Ok(End::Astray);
            }
            // Equal bytes need no list of steps when the rows still line
            // up and each sample has the same meaning in both versions.
            if self.columns.still
                && x.end - x.start == y.end - y.start
                && was.bytes.len() == (u.end - u.start) as usize * was.row
                && was.bytes == now.bytes
            {
                (x.start, y.start) = (u.end, v.end);
                continue;
            }
            let whole = u.end == x.end && v.end == y.end;
            // As many rows as before: they are compared in place, unless a row came and
            // another one went, which shows in how much differs.
            let mut settled = Vec::new();
            let mut changed = 0;
            if x.end - x.start == y.end - y.start {
                settled.extend(was.iter().zip(now.iter()).map(|(a, b)| {
                    let same = self.equal(a, b);
                    changed += usize::from(!same);
                    if same { Step::Same(1) } else { Step::Changed }
                }))
            }
            // Moving a signal changes the readings at both positions.
            let grid = matches!(
                self.old.coding().0,
                Format::Npy
                    | Format::Npz
                    | Format::Fits
                    | Format::Nifti
                    | Format::Mrc
                    | Format::Hdf5
                    | Format::Netcdf
                    | Format::Mat
            );
            if settled.is_empty() || changed > 1 && !grid {
                let (steps, sure) = self.pair(&was, &now, &mut known);
                let place = self.cost(&was, &now, &settled);
                // Rows that share less than half with what is in their place are others.
                let others = place * 2 > changed * self.columns.shared.len();
                let lost = sure == 0 && !whole && (settled.is_empty() || others);
                if seek && lost && u.end != x.end && v.end != y.end {
                    return Ok(End::Lost((x, y)));
                }
                // A row that both versions hold in full is the same row, as it is for lines
                // of text. So the way that leaves more rows as they were is the truer one,
                // even where rows in place share a value that many rows have.
                let same = |steps: &[Step]| -> usize {
                    let same = steps.iter().map(|step| match step {
                        Step::Same(rows) => *rows,
                        _ => 0,
                    });
                    same.sum()
                };
                let paired = self.cost(&was, &now, &steps);
                let truer = same(&steps) > same(&settled);
                if settled.is_empty() || paired < place || truer {
                    settled = steps;
                    if !whole {
                        let rows = (was.iter().count(), now.iter().count());
                        defer(&mut settled, sure, (x.end - x.start, y.end - y.start), rows)
                    }
                }
            }
            let (mut i, mut j) = (0, 0);
            for step in &settled {
                let (old, new) = taken(step);
                let place = (x.start + i as u64, y.start + j as u64);
                match step {
                    Step::Same(_) => {}
                    Step::Changed => self.changed(was.row(i), now.row(j), place, tally),
                    Step::Removed => {
                        tally.removed += 1;
                        tally.keep(Mark::Removed, place, |_| false)
                    }
                    Step::Added => {
                        tally.added += 1;
                        tally.keep(Mark::Added, place, |_| false)
                    }
                }
                i += old;
                j += new
            }
            if i + j == 0 {
                // Every round takes a row. Never loop on a mistake.
                return Ok(End::Astray);
            }
            x.start += i as u64;
            y.start += j as u64;
        }
        Ok(End::Done)
    }
    pub(super) fn changed(&self, a: &[u8], b: &[u8], place: (u64, u64), tally: &mut Tally<'_>) {
        let (mut differs, mut near) = (false, false);
        for (n, pair) in self.columns.shared.iter().enumerate() {
            if self.agree(pair, a, b) {
                continue;
            }
            let apart = self.apart(pair, a, b);
            if let Some((far, _)) = apart {
                tally.largest[n] = tally.largest[n].max(far)
            }
            if apart.is_some_and(|(_, near)| near) {
                tally.within[n] += 1;
                near = true
            } else {
                tally.columns[n] += 1;
                differs = true
            }
        }
        if near && !differs {
            tally.alike += 1;
            return;
        }
        tally.changed += 1;
        if !differs && self.columns.line_breaks {
            tally.endings += 1;
            if !tally.pick.endings {
                return;
            }
        }
        let shared = &self.columns.shared;
        tally.keep(Mark::Changed, place, |n| !self.settled(&shared[n], a, b))
    }
}

impl Window {
    pub(super) fn new(row: usize) -> Self {
        Self {
            bytes: Vec::new(),
            row,
        }
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = &[u8]> {
        self.bytes.chunks_exact(self.row)
    }
    pub(super) fn row(&self, i: usize) -> &[u8] {
        &self.bytes[i * self.row..][..self.row]
    }
}

/// Old and new rows that a step takes.
pub(super) fn taken(step: &Step) -> (usize, usize) {
    match *step {
        Step::Same(n) => (n, n),
        Step::Changed => (1, 1),
        Step::Removed => (1, 0),
        Step::Added => (0, 1),
    }
}
enum Part {
    Paired(usize, usize),
    Gap(Range<usize>, Range<usize>),
}

/// Go through the gaps between two lists and through the pairs around them, in order.
fn between(gaps: &[Gap], ends: (usize, usize), mut each: impl FnMut(Part)) {
    let (mut i, mut j) = (0, 0);
    let end = (ends.0..ends.0, ends.1..ends.1);
    for (x, y) in gaps.iter().chain([&end]) {
        (i..x.start).for_each(|k| each(Part::Paired(k, j + k - i)));
        each(Part::Gap(x.clone(), y.clone()));
        (i, j) = (x.end, y.end)
    }
}

/// Leave the rows after the last sure pair for the next windows, which may hold their
/// partners. `left` is how many rows either side has from here to the end of the part, and
/// `rows` how many of them are in the windows.
fn defer(steps: &mut Vec<Step>, sure: usize, left: (u64, u64), rows: (usize, usize)) {
    let only = |step, n| std::iter::repeat_n(step, n).collect();
    if sure != 0 {
        steps.truncate(sure)
    } else if left.0 / 2 > left.1 {
        // If one side has far more left, the other one lacks its next rows.
        *steps = only(Step::Removed, rows.0)
    } else if left.1 / 2 > left.0 {
        *steps = only(Step::Added, rows.1)
    } else if !steps.contains(&Step::Changed) {
        // The longer side holds rows that the other one lacks, most likely these. The
        // shorter side keeps its rows for what comes after them.
        steps.retain(|s| match s {
            Step::Removed => left.0 >= left.1,
            _ => left.1 >= left.0,
        })
    }
}

/// How the comparison of a part ended.
#[derive(PartialEq)]
enum End {
    Done,
    /// Rows are not where they should be.
    Astray,
    /// None of these rows has a partner nearby.
    Lost(Span),
}

/// How far apart cuts may be, given the rows of a window and of an ordinary part.
pub(super) fn steps(most: usize, stride: u64) -> guide::Steps {
    guide::Steps {
        jump: (most as u64 / 4).max(1),
        stride: stride.max(2 * NEEDLE),
    }
}
