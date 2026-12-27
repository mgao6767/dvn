//! Rows that are paired by a key, wherever they stand in both versions.
//!
//! Every row is noted by a hash of its key and one of all its shared values. Sorted, the
//! same keys of both versions meet. Then only the rows whose values differ are read again.
//! If the notes of all rows do not fit the memory, the keys are taken in several rounds.
//! What is found does not depend on that.
//!
//! A key that a version has twice does not tell which rows belong together, so nothing is
//! compared then.
use super::*;
use std::cmp::Ordering;

/// What is noted about a row.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Row {
    key: [u64; 2],
    at: u64,
    values: [u64; 2],
}
/// Memory that is used however little there should be.
const LEAST: usize = 16 << 20;
/// Rows that are not wanted are read along between those that are, if they are this few.
const NEAR: u64 = 64;
/// Rows that are read again at a time.
const BATCH: usize = 1 << 16;
/// Stands for a row without a partner.
const NONE: u32 = u32::MAX;

fn half(hash: &blake3::Hasher) -> [u64; 2] {
    let hash = hash.finalize();
    let part = |n: usize| {
        let bytes = hash.as_bytes()[8 * n..].first_chunk();
        u64::from_le_bytes(bytes.copied().unwrap_or_default())
    };
    [part(0), part(1)]
}
/// A number that is written in decimal, in the one form that all its writings share: the
/// sign, the digits without zeros at either end, and the power of ten of the last digit.
/// So 7, 007, 7.0 and 70e-1 are one, and no digit is lost however long the number is.
/// Nothing for text that is no such number.
fn number(text: &[u8]) -> Option<Vec<u8>> {
    let (minus, digits, power) = parts(text)?;
    if digits.is_empty() {
        return Some(b"0".to_vec());
    }
    let mut out = Vec::with_capacity(digits.len() + 8);
    if minus {
        out.push(b'-')
    }
    out.extend(digits);
    out.extend(format!("e{power}").bytes());
    Some(out)
}
/// The parts of such a number: whether it is below zero, its digits without zeros at
/// either end, and the power of ten of the last digit. Zero has no digits.
pub(super) fn parts(text: &[u8]) -> Option<(bool, Vec<u8>, i64)> {
    let text = text.trim_ascii();
    let (minus, text) = match text.split_first()? {
        (b'-', rest) => (true, rest),
        (b'+', rest) => (false, rest),
        _ => (false, text),
    };
    let end = text.iter().position(|b| matches!(b, b'e' | b'E'));
    let (mantissa, power) = match end {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let mut power: i64 = match power {
        Some(power) => str::from_utf8(power).ok()?.parse().ok()?,
        None => 0,
    };
    let point = mantissa.iter().position(|&b| b == b'.');
    let (whole, part) = match point {
        Some(at) => (&mantissa[..at], &mantissa[at + 1..]),
        None => (mantissa, &[][..]),
    };
    let digits = || whole.iter().chain(part);
    if digits().count() == 0 || !digits().all(u8::is_ascii_digit) {
        return None;
    }
    power = power.checked_sub(part.len() as i64)?;
    let mut digits: Vec<u8> = digits().copied().skip_while(|&b| b == b'0').collect();
    while digits.last() == Some(&b'0') {
        digits.pop();
        power = power.checked_add(1)?
    }
    let minus = minus && !digits.is_empty();
    Some((minus, digits, power))
}
/// Keys that a version has more than once.
#[derive(Default)]
struct Twice {
    count: u64,
    /// The first row that has the key of an earlier one, and that one.
    first: Option<(u64, u64)>,
}
impl Twice {
    /// Keep the earliest row of each key, so later batches can repeat it too.
    fn reduce(&mut self, rows: &mut Vec<Row>) {
        rows.sort_unstable();
        rows.dedup_by(|later, first| {
            if later.key != first.key {
                return false;
            }
            self.count += 1;
            let found = (later.at, first.at);
            self.first = Some(self.first.map_or(found, |a| a.min(found)));
            true
        });
    }
}

#[test]
fn repeated_keys_take_one_place_each_across_batches() {
    let mut seen = Twice::default();
    let mut rows = Vec::new();
    for batch in 0..10 {
        for at in batch * 1000..(batch + 1) * 1000 {
            rows.push(Row {
                key: [at % 17, 0],
                at,
                values: [at, 0],
            });
        }
        seen.reduce(&mut rows);
        assert_eq!(rows.len(), 17);
        assert_eq!(seen.first, Some((17, 0)));
        assert_eq!(seen.count, (batch + 1) * 1000 - 17);
        assert!(rows.iter().all(|r| r.at == r.key[0] && r.values[0] == r.at));
    }
}

impl Tables<'_> {
    /// Note the rows whose keys belong to this round.
    fn mark(
        &mut self,
        mut rows: Range<u64>,
        (new, most): (bool, usize),
        keys: &[usize],
        (round, rounds): (u64, u64),
        out: &mut Vec<Row>,
    ) -> Result<bool> {
        let columns = self.columns;
        let side = if new { &mut *self.new } else { &mut *self.old };
        let mut window = Window::new(side.width());
        while !rows.is_empty() {
            crate::watch::check()?;
            let next = rows.start..rows.end.min(rows.start + most as u64);
            if !side.read(next.clone(), &mut window.bytes)? {
                return Ok(false);
            }
            for (at, row) in next.clone().zip(window.iter()) {
                let value = |side: &dyn Rows, hash: &mut blake3::Hasher, pair: &Pair| {
                    let value = match new {
                        true => side.value(pair.new, &row[pair.now.clone()]),
                        false => side.value(pair.old, &row[pair.was.clone()]),
                    };
                    hash.update(&(value.len() as u64).to_le_bytes());
                    hash.update(&value);
                };
                let mut hash = blake3::Hasher::new();
                for &k in keys {
                    let pair = &columns.shared[k];
                    if !columns.numbers {
                        value(&*side, &mut hash, pair);
                        continue;
                    }
                    let (column, cell) = match new {
                        true => (pair.new, &row[pair.now.clone()]),
                        false => (pair.old, &row[pair.was.clone()]),
                    };
                    // A number in its one form, and anything else as without this. The
                    // first byte keeps the two apart whatever their bytes are.
                    let written = side.written(at, column, cell)?;
                    let (kind, key) = match written.as_deref().and_then(number) {
                        Some(number) => (1, number),
                        None => (0, side.value(column, cell)),
                    };
                    hash.update(&[kind]);
                    hash.update(&(key.len() as u64).to_le_bytes());
                    hash.update(&key);
                }
                let key = half(&hash);
                if key[0] % rounds != round {
                    continue;
                }
                hash.reset();
                for &(x, y, n) in &columns.spans {
                    let at = if new { y } else { x };
                    hash.update(&row[at..at + n]);
                }
                let loose = columns.loose.iter();
                loose.for_each(|&k| value(&*side, &mut hash, &columns.shared[k]));
                let values = half(&hash);
                out.push(Row { key, at, values })
            }
            rows.start = next.end
        }
        Ok(true)
    }
    /// The same for a whole version, on all workers if there are any. The rows are sorted.
    fn marks(
        &mut self,
        (new, most): (bool, usize),
        keys: &[usize],
        round: (u64, u64),
        crew: Option<&Crew<'_>>,
        twice: &mut Twice,
    ) -> Result<Option<Vec<Row>>> {
        let count = if new {
            self.new.count()
        } else {
            self.old.count()
        };
        // The count can come from a damaged header. Reserve at most a window
        // until the reader has seen the rows.
        let expected = count.div_ceil(round.1) as usize;
        let mut all = Vec::with_capacity(most.min(expected));
        // Repetitions of a key all fall in the same round. When a round
        // outgrows its share, count them before taking another batch.
        // Leave slack so an uneven split of unique keys rarely sorts again.
        let mut limit = expected + expected / 4;
        let mut fit = |rows: &mut Vec<Row>| {
            if rows.len() > limit {
                twice.reduce(rows);
                limit = limit.max(rows.len() + rows.len() / 4);
            }
        };
        let mut sound = true;
        match crew {
            None => {
                let batch = if round.1 == 1 {
                    count.max(1) as usize
                } else {
                    BATCH
                };
                for at in (0..count).step_by(batch) {
                    let rows = at..count.min(at + batch as u64);
                    if !self.mark(rows, (new, most), keys, round, &mut all)? {
                        return Ok(None);
                    }
                    fit(&mut all);
                }
            }
            Some(crew) => {
                let columns = self.columns;
                let width = self.old.width().max(self.new.width());
                let stride = (STRIDE / width).clamp(1, BATCH) as u64;
                crate::parallel::ordered(
                    crew.limits,
                    |rows: &Range<u64>| {
                        let len = (rows.end - rows.start) as usize;
                        let span = match new {
                            true => (0..0, rows.clone()),
                            false => (rows.clone(), 0..0),
                        };
                        (crew.cost)(&span) + len.min(most) * width + len * size_of::<Row>()
                    },
                    |rows| {
                        let mut some = Vec::new();
                        let sound = (crew.run)(&mut |old, new_side| {
                            let mut tables = Tables {
                                old,
                                new: new_side,
                                columns,
                            };
                            tables.mark(rows.clone(), (new, most), keys, round, &mut some)
                        })?;
                        Ok((sound, some))
                    },
                    |(good, some)| {
                        sound &= good;
                        all.extend(some);
                        fit(&mut all);
                        Ok(())
                    },
                    |push| {
                        let starts = (0..count).step_by(stride as usize);
                        starts
                            .map(|at| at..count.min(at + stride))
                            .try_for_each(push)
                    },
                )?
            }
        }
        twice.reduce(&mut all);
        Ok(sound.then_some(all))
    }
}
/// Read these rows, which ascend, and hand over each with its place in the list.
fn gather(
    from: &mut dyn Rows,
    rows: &[u64],
    most: usize,
    mut each: impl FnMut(usize, &[u8]),
) -> Result<bool> {
    let mut window = Window::new(from.width());
    let mut i = 0;
    while i < rows.len() {
        crate::watch::check()?;
        let first = rows[i];
        let mut end = i + 1;
        while end < rows.len()
            && rows[end] - first < most as u64
            && rows[end] - rows[end - 1] <= NEAR
        {
            end += 1
        }
        if !from.read(first..rows[end - 1] + 1, &mut window.bytes)? {
            return Ok(false);
        }
        for (n, row) in rows.iter().enumerate().take(end).skip(i) {
            each(n, window.row((row - first) as usize))
        }
        i = end
    }
    Ok(true)
}

/// Compare all rows by their keys, and describe what changed.
pub(super) fn compare(
    (old, new): (&mut dyn Rows, &mut dyn Rows),
    (columns, keys): (&Columns, &[usize]),
    (plan, most): (Plan<'_>, usize),
    crew: Option<&Crew<'_>>,
    report: &mut Report<'_>,
) -> Result<Answer<()>> {
    let counts = (old.count(), new.count());
    if counts.0.max(counts.1) >= u64::from(NONE) {
        return Ok(Err("a key takes no more than 4 billion rows"));
    }
    let mut tables = Tables { old, new, columns };
    let room = (report.room / 2).max(LEAST);
    let all = (counts.0 + counts.1) * size_of::<Row>() as u64;
    let mut rounds = all.div_ceil(room as u64).max(1);
    let (mut added, mut removed, mut differ) = (Vec::new(), Vec::new(), Vec::new());
    let mut partners = Vec::new();
    let mut twice = (Twice::default(), Twice::default());
    // A whole array shares a name. Sorting billions of copies of that
    // name would put them all in the same round, however small the budget.
    if let [key] = keys {
        let pair = &columns.shared[*key];
        for (side, column, seen) in [
            (&*tables.old, pair.old, &mut twice.0),
            (&*tables.new, pair.new, &mut twice.1),
        ] {
            let mut names = BTreeMap::new();
            side.groups(column, &mut |name, rows| {
                // With --key-numbers, even two different names may be
                // the same key. Then every row of the second group repeats.
                let first = if columns.numbers
                    && let Some(key) = number(name.as_bytes())
                {
                    *names.entry(key).or_insert(rows.start)
                } else {
                    rows.start
                };
                let next = (first + 1).max(rows.start);
                if next < rows.end {
                    seen.first.get_or_insert((next, first));
                    seen.count += rows.end - next;
                }
            });
            if seen.first.is_some() {
                rounds = 0;
                break;
            }
        }
    }
    for round in 0..rounds {
        let round = (round, rounds);
        let Some(was) = tables.marks((false, most), keys, round, crew, &mut twice.0)? else {
            return Ok(Err(ASTRAY));
        };
        if twice.0.first.is_some() {
            continue;
        }
        let Some(now) = tables.marks((true, most), keys, round, crew, &mut twice.1)? else {
            return Ok(Err(ASTRAY));
        };
        if twice.1.first.is_some() {
            continue;
        }
        // Only once both versions have been read, make room for the partner
        // of each old row, to see whether they keep their order.
        if round.0 == 0 {
            partners.resize(counts.0 as usize, NONE)
        }
        let (mut a, mut b) = (&was[..], &now[..]);
        while let (Some(x), Some(y)) = (a.first(), b.first()) {
            match x.key.cmp(&y.key) {
                Ordering::Less => {
                    removed.push(x.at);
                    a = &a[1..]
                }
                Ordering::Greater => {
                    added.push(y.at);
                    b = &b[1..]
                }
                Ordering::Equal => {
                    partners[x.at as usize] = y.at as u32;
                    if x.values != y.values {
                        differ.push((y.at, x.at))
                    }
                    (a, b) = (&a[1..], &b[1..])
                }
            }
        }
        removed.extend(a.iter().map(|r| r.at));
        added.extend(b.iter().map(|r| r.at));
    }
    for (new, twice) in [(false, &twice.0), (true, &twice.1)] {
        let Some((later, first)) = twice.first else {
            continue;
        };
        let (side, which) = match new {
            true => (&mut *tables.new, "new"),
            false => (&mut *tables.old, "old"),
        };
        let mut what = "rows";
        let mut place = |row| -> Result<String> {
            let line = side.line(row)?;
            if line.is_some() {
                what = "lines"
            }
            Ok(group(line.unwrap_or(row + 1)))
        };
        let (first, later) = (place(first)?, place(later)?);
        let more = match twice.count {
            1 => String::new(),
            n => format!(", and {} more repeat one", group(n - 1)),
        };
        let key = report::join(&report.opts.key);
        report.refused = Some(format!(
            "the key {key} does not tell the rows apart: {what} {first} and {later} of the {which} version have the same one{more}. Add a column to --key"
        ));
        return Ok(Err(ASTRAY));
    }
    added.sort_unstable();
    removed.sort_unstable();
    differ.sort_unstable();
    let paired = partners.iter().filter(|p| **p != NONE);
    let moved = !paired.is_sorted();
    drop(partners);

    let pick = &columns.pick(report.opts, tables.old, tables.new);
    let mut found = Tally::new(columns.shared.len(), pick);
    found.moved = moved;
    let widths = (tables.old.width(), tables.new.width());
    let batch = (room / 2 / (widths.0 + widths.1 + 32)).clamp(1, BATCH);
    let mut came = added.iter().copied().peekable();
    let come = |found: &mut Tally<'_>, at: u64| {
        found.added += 1;
        found.keep(Mark::Added, (0, at), |_| false)
    };
    for some in differ.chunks(batch) {
        let mut order: Vec<usize> = (0..some.len()).collect();
        order.sort_unstable_by_key(|&n| some[n].1);
        let olds: Vec<u64> = order.iter().map(|&n| some[n].1).collect();
        let news: Vec<u64> = some.iter().map(|pair| pair.0).collect();
        let mut was = vec![0; some.len() * widths.0];
        let mut now = vec![0; some.len() * widths.1];
        let sound = gather(tables.old, &olds, most, |n, row| {
            was[order[n] * widths.0..][..widths.0].copy_from_slice(row)
        })? && gather(tables.new, &news, most, |n, row| {
            now[n * widths.1..][..widths.1].copy_from_slice(row)
        })?;
        if !sound {
            return Ok(Err(ASTRAY));
        }
        let rows = was.chunks_exact(widths.0).zip(now.chunks_exact(widths.1));
        for (&(new, old), (a, b)) in some.iter().zip(rows) {
            while let Some(at) = came.next_if(|at| *at < new) {
                come(&mut found, at)
            }
            tables.changed(a, b, (old, new), &mut found)
        }
    }
    came.for_each(|at| come(&mut found, at));
    for at in removed {
        found.removed += 1;
        found.keep(Mark::Removed, (at, 0), |_| false)
    }
    found.marked = (tables.old.marked(), tables.new.marked());
    let mut tally = Tally::new(columns.shared.len(), pick);
    let mut kept = Kept::default();
    tally.join(found, &mut kept)?;
    let Tables { old, new, .. } = tables;
    let mut old = Ahead {
        rows: old,
        bytes: BTreeMap::new(),
        shown: BTreeMap::new(),
        full: BTreeMap::new(),
        lines: BTreeMap::new(),
    };
    let mut tables = Tables {
        old: &mut old,
        new,
        columns,
    };
    tables.print((tally, kept), (plan.outside, plan.numbers), None, report)
}

/// An old version whose rows are shown in the order of the new one. Some formats can only
/// go forward, so what will be shown is read before that, in the order of the file.
struct Ahead<'a> {
    rows: &'a mut dyn Rows,
    bytes: BTreeMap<u64, Vec<u8>>,
    shown: BTreeMap<(u64, usize), String>,
    full: BTreeMap<(u64, usize), Value>,
    lines: BTreeMap<u64, u64>,
}
impl Rows for Ahead<'_> {
    fn columns(&self) -> &[Column] {
        self.rows.columns()
    }
    fn width(&self) -> usize {
        self.rows.width()
    }
    fn count(&self) -> u64 {
        self.rows.count()
    }
    fn coding(&self) -> (Format, bool) {
        self.rows.coding()
    }
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        match self.bytes.get(&rows.start) {
            Some(row) if rows.end == rows.start + 1 => {
                into.clone_from(row);
                Ok(true)
            }
            _ => self.rows.read(rows, into),
        }
    }
    fn value(&self, column: usize, cell: &[u8]) -> Vec<u8> {
        self.rows.value(column, cell)
    }
    fn written(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Option<Vec<u8>>> {
        self.rows.written(row, column, cell)
    }
    fn named(&self) -> bool {
        self.rows.named()
    }
    fn narrow(&self, column: usize) -> bool {
        self.rows.narrow(column)
    }
    fn amount(&self, column: usize, cell: &[u8]) -> Option<Number> {
        self.rows.amount(column, cell)
    }
    fn decimal<'a>(&self, cell: &'a [u8]) -> Option<&'a [u8]> {
        self.rows.decimal(cell)
    }
    fn show(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        match self.shown.get(&(row, column)) {
            Some(text) => Ok(text.clone()),
            None => self.rows.show(row, column, cell),
        }
    }
    fn exact(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        self.rows.exact(row, column, cell)
    }
    fn full(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<Value> {
        match self.full.get(&(row, column)) {
            Some(value) => Ok(value.clone()),
            None => self.rows.full(row, column, cell),
        }
    }
    fn holds(&self, column: usize) -> &'static str {
        self.rows.holds(column)
    }
    fn offset(&mut self, row: u64) -> Result<Option<u64>> {
        self.rows.offset(row)
    }
    fn line(&mut self, row: u64) -> Result<Option<u64>> {
        match self.lines.get(&row) {
            Some(line) => Ok(Some(*line)),
            None => self.rows.line(row),
        }
    }
    fn batch(&self) -> usize {
        let cells = (1 << 18) / self.columns().len().max(1);
        cells
            .min((16 << 20) / self.width().max(1))
            .clamp(1, BATCH)
            .min(self.rows.batch())
    }
    fn ahead(&mut self, rows: &[u64], columns: &[usize], full: bool) -> Result<bool> {
        (self.shown, self.full, self.lines) = Default::default();
        let mut bytes = BTreeMap::new();
        let sound = gather(self.rows, rows, ROWS, |n, row| {
            bytes.insert(rows[n], row.to_vec());
        })?;
        for (&row, cells) in &bytes {
            if let Some(line) = self.rows.line(row)? {
                self.lines.insert(row, line);
            }
            for &column in columns {
                let cell = &cells[place(&self.rows.columns()[column])];
                if full {
                    let value = self.rows.full(row, column, cell)?;
                    self.full.insert((row, column), value);
                } else {
                    let text = plain(self.rows, row, column, cell)?;
                    self.shown.insert((row, column), text);
                }
            }
        }
        self.bytes = bytes;
        Ok(sound)
    }
    fn marked(&self) -> bool {
        self.rows.marked()
    }
    fn notes(&self, rows: u64) -> Option<Vec<String>> {
        self.rows.notes(rows)
    }
    fn unread(&self) -> Vec<(String, &'static str)> {
        self.rows.unread()
    }
}
