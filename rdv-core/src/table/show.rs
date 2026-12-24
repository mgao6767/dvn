//! A table of the rows that differ, for a person at a terminal.
//!
//! It follows the Tabular Diff Format of Frictionless Data: a column of tags says what
//! happened to each row, a row above the names says what happened to each column, and a
//! changed cell holds the old and the new value with an arrow between them.
//!
//! Nothing here holds all rows. They are gone through three times: to find the columns
//! that changed, to measure the columns that may fit, and to print.
pub(crate) use crate::diff::Change as Mark;
use crate::{
    Result, Row, RowDiff, ShowItem, Value,
    diff::Span,
    found::{Each, Held, give},
    json,
    list::Entry,
    rows,
};
use anstyle::{AnsiColor, Style};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    rc::Rc,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const PLAIN: Style = Style::new();
pub(crate) const BOLD: Style = Style::new().bold();
const DIM: Style = Style::new().dimmed();
pub(crate) const GREEN: Style = AnsiColor::Green.on_default();
pub(crate) const RED: Style = AnsiColor::Red.on_default();
const YELLOW: Style = AnsiColor::Yellow.on_default();

/// How wide the lines of a table may be, and whether they are coloured.
#[derive(Clone, Copy)]
pub(crate) struct Look {
    pub width: usize,
    pub color: bool,
}
impl Look {
    /// Text in a style, or as it is.
    pub fn paint(&self, style: Style, text: &str) -> String {
        match self.color && style != PLAIN && !text.is_empty() {
            true => format!("{style}{text}{style:#}"),
            false => text.into(),
        }
    }
    /// A line above or below the table.
    pub fn note(&self, out: &mut (impl Write + ?Sized), text: &str) -> Result<()> {
        Ok(writeln!(out, "  {}", self.paint(DIM, text))?)
    }
}

/// Where a column is in the old and in the new version. One of them has it at least.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Column {
    pub old: Option<usize>,
    pub new: Option<usize>,
    /// Whether it stands among other columns than before.
    pub moved: bool,
}
impl Column {
    fn tag(&self) -> (&'static str, Style) {
        match (self.old, self.new) {
            (None, _) => ("+++", GREEN),
            (_, None) => ("---", RED),
            _ if self.moved => (":", YELLOW),
            _ => ("", PLAIN),
        }
    }
    /// Whether the column itself came, went or moved.
    pub fn differs(&self) -> bool {
        self.moved || self.old.is_none() || self.new.is_none()
    }
}
/// All columns of two versions: those of the new one in its order, and each one that went
/// after the column that it followed. `shared` are the places of those that both have, in
/// the order of the old version.
pub(crate) fn columns(counts: (usize, usize), shared: &[(usize, usize)]) -> Vec<Column> {
    let steady = steady(shared);
    let mut new: Vec<Column> = (0..counts.1)
        .map(|n| Column {
            old: None,
            new: Some(n),
            moved: false,
        })
        .collect();
    for (&(i, j), steady) in shared.iter().zip(steady) {
        new[j].old = Some(i);
        new[j].moved = !steady
    }
    // Columns that went, by the column of the new version that they come after.
    let mut gone: BTreeMap<Option<usize>, Vec<Column>> = BTreeMap::new();
    let mut after = None;
    let mut places = shared.iter().peekable();
    for i in 0..counts.0 {
        match places.next_if(|place| place.0 == i) {
            Some(place) => after = Some(place.1),
            None => gone.entry(after).or_default().push(Column {
                old: Some(i),
                new: None,
                moved: false,
            }),
        }
    }
    let mut out = gone.remove(&None).unwrap_or_default();
    for (j, column) in new.into_iter().enumerate() {
        out.push(column);
        out.extend(gone.remove(&Some(j)).unwrap_or_default())
    }
    out
}
/// Which columns can be said to have stayed: as many as possible that follow each other as
/// before. The others moved.
fn steady(shared: &[(usize, usize)]) -> Vec<bool> {
    // The last column of the best run of each length, and what each column follows.
    let mut ends: Vec<usize> = Vec::new();
    let mut before = Vec::with_capacity(shared.len());
    for (n, place) in shared.iter().enumerate() {
        let len = ends.partition_point(|&end| shared[end].1 < place.1);
        before.push(len.checked_sub(1).map(|len| ends[len]));
        ends.truncate(ends.len().max(len));
        match ends.get_mut(len) {
            Some(end) => *end = n,
            None => ends.push(n),
        }
    }
    let mut found = vec![false; shared.len()];
    let mut next = ends.last().copied();
    while let Some(n) = next {
        found[n] = true;
        next = before[n]
    }
    found
}

/// A cell. Its text is escaped and short.
#[derive(Clone, PartialEq, Debug)]
pub(crate) enum Cell {
    Value(String),
    Changed(String, String),
}
impl Cell {
    fn texts(&self) -> impl Iterator<Item = &str> {
        let (one, two) = match self {
            Cell::Value(text) => (text, None),
            Cell::Changed(was, now) => (was, Some(now)),
        };
        std::iter::once(one).chain(two).map(|text| text.as_str())
    }
}
/// A cell, and whether some of it is missing.
pub(crate) type Shown = (Cell, bool);
/// The rows to show. Everything about a row is asked after it was loaded.
pub(crate) trait Table {
    fn columns(&self) -> &[Column];
    /// The name of a column, or its number, in at most this many characters.
    fn name(&self, column: usize, most: usize) -> String;
    fn rows(&self) -> usize;
    /// The number of a change. None if the rows are no changes.
    fn number(&self, row: usize) -> Option<u64>;
    /// Where a row is.
    fn place(&self, row: usize) -> String;
    /// Where it is in the old and in the new version, as a number from 1.
    fn places(&self, row: usize) -> (Option<u64>, Option<u64>);
    fn load(&mut self, row: usize) -> Result<Mark>;
    /// Whether the row has the columns of the table. If not, it is shown as one text.
    fn aligned(&self) -> bool;
    /// The text of such a row, of about `most` characters.
    fn whole(&self, most: usize) -> Shown;
    /// Whether a changed row differs in a column that both versions have.
    fn differs(&self, column: usize) -> bool;
    /// A cell with values of at most this many characters. None if the version that the row
    /// is from lacks the column.
    fn cell(&mut self, column: usize, most: usize) -> Result<Option<Shown>>;
    /// Tell the exact values that the row has in the old version or, if true, in the new
    /// one.
    fn values(&mut self, new: bool, each: &mut dyn FnMut(Held<'_>)) -> Result<()>;
    /// How the lines of a changed row end, if not in the same way.
    fn endings(&self) -> Option<(&[u8], &[u8])> {
        None
    }
}
/// Characters of one value that are shown.
pub(crate) const VALUE: usize = 48;
/// The places of the columns in one version, in its order.
pub(crate) fn order(columns: &[Column], new: bool) -> Vec<usize> {
    let place = |c: &Column| if new { c.new } else { c.old };
    let mut all: Vec<usize> = columns.iter().filter_map(place).collect();
    all.sort_unstable();
    all
}
/// An old and a new row.
pub(crate) type Both = Rc<(Vec<u8>, Vec<u8>)>;
/// The bytes of the first rows shown, so that few rows are read more than once.
pub(crate) struct Kept {
    rows: Vec<Both>,
    room: usize,
}
impl Default for Kept {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            room: 8 << 20,
        }
    }
}
impl Kept {
    /// Read the rows of these changes side by side, as many as are kept. Those that are at
    /// most `near` apart in both versions are read together. `cost` is the memory for reading
    /// such a stretch, besides the rows themselves, and `bytes` tells how long they are.
    pub fn ahead(
        limits: (usize, usize),
        (entries, near): (&[Entry], u64),
        bytes: impl Fn(&Entry) -> u64,
        cost: impl Fn(&Span) -> usize,
        read: impl Fn(&[Entry]) -> Result<Vec<(Vec<u8>, Vec<u8>)>> + Sync,
    ) -> Result<Self> {
        let mut kept = Self::default();
        let mut room = kept.room as u64;
        let fits = entries.iter().take_while(|entry| {
            let left = room.checked_sub(bytes(entry));
            room = left.unwrap_or(0);
            left.is_some()
        });
        let entries = &entries[..fits.count()];
        let close = |a: &Entry, b: &Entry| {
            b.old.start.saturating_sub(a.old.end) <= near
                && b.new.start.saturating_sub(a.new.end) <= near
        };
        crate::parallel::ordered(
            limits,
            |part: &&[Entry]| {
                let (a, b) = (&part[0], &part[part.len() - 1]);
                let size: u64 = part.iter().map(&bytes).sum();
                cost(&(a.old.start..b.old.end, a.new.start..b.new.end)) + size as usize
            },
            read,
            |rows| {
                rows.into_iter().for_each(|row| kept.put(Rc::new(row)));
                Ok(())
            },
            |push| entries.chunk_by(close).try_for_each(push),
        )?;
        Ok(kept)
    }
    fn put(&mut self, row: Both) {
        let len = row.0.len() + row.1.len();
        if len <= self.room {
            self.room -= len;
            self.rows.push(row)
        }
    }
    pub fn get(
        &mut self,
        n: usize,
        read: impl FnOnce(&mut Vec<u8>, &mut Vec<u8>) -> Result<()>,
    ) -> Result<Both> {
        if let Some(row) = self.rows.get(n) {
            return Ok(row.clone());
        }
        let mut row = (Vec::new(), Vec::new());
        read(&mut row.0, &mut row.1)?;
        let row = Rc::new(row);
        if n == self.rows.len() {
            self.put(row.clone())
        }
        Ok(row)
    }
}

/// Two spaces are between columns, and this stands for columns that are left out.
const GAP: &str = "...";
const SPACE: usize = 2;
/// Cells are not cut below this width to make room for others.
const LEAST: usize = 12;
/// An arrow is not made longer than this.
const ARROW: usize = 9;

/// Cut a text to a width, with a mark where something is missing.
fn cut(text: &str, room: usize) -> String {
    if text.width() <= room {
        return text.into();
    }
    let Some(room) = room.checked_sub(1) else {
        return String::new();
    };
    let mut out = String::new();
    let mut width = 0;
    for c in text.chars() {
        width += c.width().unwrap_or(0);
        if width > room {
            break;
        }
        out.push(c)
    }
    // Some characters are wider together than each on its own.
    while out.width() > room {
        out.pop();
    }
    out.push('…');
    out
}
/// Cut an old and a new value to a width that they share, so that both show where they
/// first differ. Both are shown from the same place, or they might read the same.
fn share(was: &str, now: &str, room: usize) -> (String, String) {
    let (a, b) = (was.width(), now.width());
    let half = room / 2;
    let (a, b) = match (a <= half, b <= room - half) {
        (true, true) => (a, b),
        (true, false) => (a, room - a),
        (false, true) => (room - b, b),
        (false, false) => (half, room - half),
    };
    let same = was.chars().zip(now.chars()).take_while(|(x, y)| x == y);
    let at = same.count();
    let heads = (cut(was, a), cut(now, b));
    let seen = |text: &str, head: &str| text == head || head.chars().count() > at + 1;
    if seen(was, &heads.0) && seen(now, &heads.1) {
        return heads;
    }
    let ahead = if a.min(b) < 8 { 0 } else { a.min(b) / 4 };
    let mut from = at.saturating_sub(ahead);
    // Values that end soon have room for more of what is before.
    let wide = |text: &str, from| -> usize {
        let rest = text.chars().skip(from);
        rest.map(|c| c.width().unwrap_or(0)).sum()
    };
    while from > 0 && wide(was, from - 1) < a && wide(now, from - 1) < b {
        from -= 1
    }
    let tail = |text: &str, room: usize| {
        let rest: String = text.chars().skip(from).collect();
        format!("…{}", cut(&rest, room.saturating_sub(1)))
    };
    (tail(was, a), tail(now, b))
}
/// The arrow of a row: longer than any that its cells hold.
fn arrow(texts: &[&str]) -> String {
    let mut arrow = String::from("->");
    while arrow.len() < ARROW && texts.iter().any(|text| text.contains(&arrow)) {
        arrow.insert(0, '-')
    }
    arrow
}
fn numeric(text: &str) -> bool {
    let digits = text.trim().trim_matches('"');
    // Missing values of SAS and Stata are a point, or a point and a letter.
    digits.parse::<f64>().is_ok() || digits.starts_with('.') && digits.len() <= 2
}

/// A line that is put together from pieces. Spaces at its end are left out.
struct Line<'a> {
    look: &'a Look,
    text: String,
    spaces: usize,
}
impl<'a> Line<'a> {
    fn new(look: &'a Look) -> Self {
        Self {
            look,
            text: String::new(),
            spaces: SPACE,
        }
    }
    fn put(&mut self, style: Style, text: &str) {
        if !text.is_empty() {
            self.text.extend(std::iter::repeat_n(' ', self.spaces));
            self.spaces = 0;
            self.text.push_str(&self.look.paint(style, text))
        }
    }
    /// Pieces that fill a column, and the space after it.
    fn fill(&mut self, pieces: &[(Style, &str)], width: usize, right: bool) {
        let taken: usize = pieces.iter().map(|(_, text)| text.width()).sum();
        let rest = width.saturating_sub(taken);
        self.spaces += if right { rest } else { 0 };
        pieces
            .iter()
            .for_each(|(style, text)| self.put(*style, text));
        self.spaces += if right { SPACE } else { rest + SPACE }
    }
    fn end(self, out: &mut impl Write) -> Result<()> {
        Ok(writeln!(out, "{}", self.text)?)
    }
}

#[derive(Default)]
struct Measure {
    width: usize,
    /// Whether it holds numbers, and whether it holds anything else.
    numbers: bool,
    others: bool,
}
enum Slot {
    Gap,
    Column {
        at: usize,
        width: usize,
        right: bool,
    },
}
struct Plan {
    /// Widths of the columns for numbers, places and tags, and what is left for the others.
    /// Rows that are no changes have neither numbers nor tags.
    number: Option<usize>,
    place: usize,
    tag: usize,
    room: usize,
    slots: Vec<Slot>,
    /// The arrow of each row.
    arrows: Vec<u8>,
    /// Columns that are not shown, and how many of them have changes.
    hidden: (usize, usize),
}
/// The width that some of `all` columns take together, if none is wider than `most`.
fn total(
    shown: &BTreeSet<usize>,
    measures: &BTreeMap<usize, Measure>,
    all: usize,
    most: usize,
) -> usize {
    let (mut width, mut slots, mut next) = (0, 0, 0);
    for &c in shown.iter().chain([&all]) {
        if c > next {
            width += GAP.len();
            slots += 1
        }
        if c < all {
            width += measures[&c].width.min(most);
            slots += 1
        }
        next = c + 1
    }
    width + slots.max(1) * SPACE - SPACE
}
fn plan(table: &mut impl Table, label: &str, width: usize) -> Result<Plan> {
    let columns = table.columns().to_vec();
    let mut changed: Vec<bool> = columns.iter().map(|c| c.differs()).collect();
    for n in 0..table.rows() {
        if table.load(n)? == Mark::Changed && table.aligned() {
            for (c, changed) in changed.iter_mut().enumerate() {
                *changed = *changed || table.differs(c)
            }
        }
    }
    // The first column that both versions have tells which row it is.
    let both = |c: &Column| c.old.is_some() && c.new.is_some();
    let key = columns.iter().position(both).unwrap_or(0);
    let which = |with: bool| {
        let changed = &changed;
        (0..columns.len()).filter(move |&c| c != key && changed[c] == with)
    };
    // No more than these can fit.
    let first = (!columns.is_empty()).then_some(key);
    let wanted = first.into_iter().chain(which(true)).chain(which(false));
    let mut measures: BTreeMap<usize, Measure> = wanted
        .take(width / (1 + SPACE) + 1)
        .map(|c| {
            let measure = Measure {
                width: table.name(c, VALUE).width().max(columns[c].tag().0.len()),
                ..Measure::default()
            };
            (c, measure)
        })
        .collect();
    let mut place = label.width();
    let numbered = table.rows() == 0 || table.number(0).is_some();
    let mut number = numbered.then_some(1);
    let mut arrows = Vec::with_capacity(table.rows());
    for n in 0..table.rows() {
        place = place.max(table.place(n).width());
        number = number.max(table.number(n).map(|n| n.to_string().len()));
        let mark = table.load(n)?;
        let cells: Vec<(usize, Cell)> = match table.aligned() {
            true => measures
                .keys()
                .filter_map(|&c| {
                    let cell = table.cell(c, VALUE).transpose()?;
                    Some(cell.map(|(cell, _)| (c, cell)))
                })
                .collect::<Result<_>>()?,
            false => vec![(0, table.whole(width).0)],
        };
        let len = match mark {
            Mark::Changed => {
                let texts: Vec<&str> = cells.iter().flat_map(|(_, cell)| cell.texts()).collect();
                arrow(&texts).len()
            }
            _ => 0,
        };
        arrows.push(len as u8);
        if !table.aligned() {
            continue;
        }
        for (c, cell) in &cells {
            let measure = measures.get_mut(c).expect("a cell of a measured column");
            let taken = match cell {
                Cell::Value(text) => {
                    let number = numeric(text);
                    measure.numbers |= number;
                    measure.others |= !number && !text.is_empty();
                    text.width()
                }
                Cell::Changed(was, now) => {
                    measure.others = true;
                    was.width() + len + now.width()
                }
            };
            measure.width = measure.width.max(taken)
        }
    }
    let tag = arrows.iter().fold(3, |most, &len| most.max(len.into()));
    let ahead = number.map_or(0, |number| number + tag + 2 * SPACE);
    let room = width.saturating_sub(2 * SPACE + place + ahead).max(1);

    let fits = |shown: &BTreeSet<usize>, most| total(shown, &measures, columns.len(), most) <= room;
    let mut shown: BTreeSet<usize> = first.into_iter().collect();
    let measured = |with| which(with).filter(|c| measures.contains_key(c));
    shown.extend(measured(true));
    let mut most = usize::MAX;
    if !fits(&shown, most) {
        // Cells give way before columns do.
        let widest = measures.values().map(|m| m.width).max().unwrap_or(0);
        let widths = LEAST..=widest.max(LEAST);
        most = widths.rev().find(|&w| fits(&shown, w)).unwrap_or(LEAST);
    }
    let add = |shown: &mut BTreeSet<usize>, with| {
        for c in measured(with) {
            shown.insert(c);
            if !fits(shown, most) {
                shown.remove(&c);
            }
        }
    };
    if !fits(&shown, most) {
        shown = first.into_iter().collect();
        add(&mut shown, true)
    }
    add(&mut shown, false);
    let mut slots = Vec::new();
    let mut next = 0;
    for &c in shown.iter().chain([&columns.len()]) {
        if c > next {
            slots.push(Slot::Gap)
        }
        if let Some(measure) = measures.get(&c) {
            slots.push(Slot::Column {
                at: c,
                width: measure.width.min(most).min(room),
                right: measure.numbers && !measure.others,
            })
        }
        next = c + 1
    }
    let hidden = which(true).filter(|c| !shown.contains(c)).count();
    Ok(Plan {
        number,
        place,
        tag,
        room,
        slots,
        arrows,
        hidden: (columns.len() - shown.len(), hidden),
    })
}

/// What a table leaves out.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub(crate) struct Left {
    /// Columns that are not shown, and how many of them have changes.
    pub columns: (usize, usize),
    /// Values of which only a part is shown.
    pub values: u64,
}
/// Print the rows as a table no wider than asked for. `label` says what the places are.
pub(crate) fn print(
    table: &mut impl Table,
    label: &str,
    look: &Look,
    out: &mut (impl Write + ?Sized),
) -> Result<Left> {
    let mut out = out;
    // Room for a number, a place, a tag and one short cell, and no more than a person can
    // use.
    let plan = plan(table, label, look.width.clamp(40, 10_000))?;
    let columns = table.columns().to_vec();
    let mut left = Left {
        columns: plan.hidden,
        values: 0,
    };
    let start = |number: (Style, &str), place: (Style, &str), tag: (Style, &str)| {
        let mut line = Line::new(look);
        if let Some(width) = plan.number {
            line.fill(&[number], width, true)
        }
        line.fill(&[place], plan.place, true);
        if plan.number.is_some() {
            line.fill(&[tag], plan.tag, false)
        }
        line
    };
    let gap = |line: &mut Line<'_>| line.fill(&[(DIM, GAP)], GAP.len(), false);
    if columns.iter().any(Column::differs) {
        let mut line = start((PLAIN, ""), (PLAIN, ""), (BOLD, "!"));
        for slot in &plan.slots {
            match *slot {
                Slot::Gap => gap(&mut line),
                Slot::Column { at, width, right } => {
                    let (text, style) = columns[at].tag();
                    line.fill(&[(style, text)], width, right)
                }
            }
        }
        line.end(&mut out)?
    }
    let mut line = start((BOLD, "#"), (BOLD, label), (BOLD, "@@"));
    for slot in &plan.slots {
        match *slot {
            Slot::Gap => gap(&mut line),
            Slot::Column { at, width, right } => {
                let name = cut(&table.name(at, VALUE), width);
                line.fill(&[(BOLD, &name)], width, right)
            }
        }
    }
    line.end(&mut out)?;
    for (n, &len) in plan.arrows.iter().enumerate() {
        let mark = table.load(n)?;
        let arrow = format!("{}>", "-".repeat(usize::from(len).saturating_sub(1)));
        let (tag, style) = match mark {
            Mark::Added => ("+++", GREEN),
            Mark::Removed => ("---", RED),
            Mark::Changed => (&*arrow, YELLOW),
        };
        let number = table.number(n).map_or(String::new(), |n| n.to_string());
        let mut line = start((DIM, &number), (DIM, &table.place(n)), (style, tag));
        let mut fill = |line: &mut Line<'_>, (cell, short): &Shown, width: usize, right, style| {
            let missing = match cell {
                Cell::Value(text) => {
                    let part = cut(text, width);
                    line.fill(&[(style, &part)], width, right);
                    part != *text
                }
                Cell::Changed(was, now) => {
                    let (a, b) = share(was, now, width.saturating_sub(arrow.len()));
                    line.fill(&[(RED, &a), (PLAIN, &arrow), (GREEN, &b)], width, right);
                    (&a, &b) != (was, now)
                }
            };
            left.values += u64::from(missing || *short)
        };
        let row = match table.number(n) {
            Some(_) if mark != Mark::Changed => style,
            _ => PLAIN,
        };
        if !table.aligned() {
            fill(&mut line, &table.whole(plan.room), plan.room, false, row);
            line.end(&mut out)?;
            continue;
        }
        for slot in &plan.slots {
            match *slot {
                Slot::Gap => gap(&mut line),
                Slot::Column { at, width, right } => {
                    let style = match (mark, columns[at].old, columns[at].new) {
                        (Mark::Changed, None, _) => GREEN,
                        (Mark::Changed, _, None) => RED,
                        _ => row,
                    };
                    let empty = || (Cell::Value(String::new()), false);
                    let cell = table.cell(at, VALUE)?.unwrap_or_else(empty);
                    fill(&mut line, &cell, width, right, style)
                }
            }
        }
        line.end(&mut out)?
    }
    Ok(left)
}
/// Print every row in full, with a line for each column.
pub(crate) fn print_full(
    table: &mut impl Table,
    label: &str,
    look: &Look,
    out: &mut impl Write,
) -> Result<()> {
    let columns = table.columns().to_vec();
    for n in 0..table.rows() {
        let mark = table.load(n)?;
        let (what, style) = match mark {
            Mark::Added => (" added", GREEN),
            Mark::Removed => (" removed", RED),
            Mark::Changed => (" changed", YELLOW),
        };
        let place = format!("{label} {}", table.place(n));
        match table.number(n) {
            Some(n) => {
                let head = format!("change {n}: {place}");
                writeln!(
                    out,
                    "  {}{}",
                    look.paint(BOLD, &head),
                    look.paint(style, what)
                )?
            }
            None => writeln!(out, "  {}", look.paint(BOLD, &place))?,
        }
        let mut say = |name: &str, tag: &str, cell: &Cell| -> Result<()> {
            let name = look.paint(BOLD, name);
            match cell {
                Cell::Value(text) if text.is_empty() => writeln!(out, "    {name}{tag}:")?,
                Cell::Value(text) => writeln!(out, "    {name}{tag}: {text}")?,
                Cell::Changed(was, now) => {
                    let (was, now) = (look.paint(RED, was), look.paint(GREEN, now));
                    writeln!(out, "    {name}{tag}: {was} -> {now}")?
                }
            }
            Ok(())
        };
        if let Some((was, now)) = table.endings() {
            let shown = |end: &[u8]| match end {
                [] => "none".into(),
                end => rows::show(end, usize::MAX),
            };
            say("line break", "", &Cell::Changed(shown(was), shown(now)))?
        }
        if !table.aligned() {
            match table.whole(usize::MAX).0 {
                Cell::Changed(was, now) => {
                    say("old", "", &Cell::Value(was))?;
                    say("new", "", &Cell::Value(now))?
                }
                cell => say("text", "", &cell)?,
            }
            continue;
        }
        for (c, column) in columns.iter().enumerate() {
            let Some((cell, _)) = table.cell(c, usize::MAX)? else {
                continue;
            };
            let tag = match (column.old, column.new) {
                (None, _) if mark == Mark::Changed => " (new column)",
                (_, None) if mark == Mark::Changed => " (removed column)",
                _ => "",
            };
            say(&table.name(c, usize::MAX), tag, &cell)?
        }
    }
    Ok(())
}
/// Write every row as a line of JSON.
pub(crate) fn print_json(table: &mut impl Table, label: &str, out: &mut impl Write) -> Result<()> {
    let values = |table: &mut _, new| {
        let mut all = String::from("[");
        Table::values(table, new, &mut |value| {
            if all.len() > 1 {
                all.push(',')
            }
            value.write(&mut all)
        })?;
        all.push(']');
        Ok(all)
    };
    for n in 0..table.rows() {
        let row = exact(table, n, &values)?;
        let mut line = json::Object::new("row");
        let Some(number) = row.number else {
            if let Some((place, values)) = row.new {
                line.number(label, place);
                if row.irregular {
                    line.flag("irregular", true);
                }
                line.raw("values", &values);
            }
            writeln!(out, "{}", line.line())?;
            continue;
        };
        line.number("n", number).text("change", row.mark.name());
        for (what, side) in [("old", &row.old), ("new", &row.new)] {
            if let Some((place, _)) = side {
                line.number(&format!("{what}_{label}"), *place);
            }
        }
        if row.irregular {
            line.flag("irregular", true);
        } else if row.mark == Mark::Changed {
            let differs = row.differs.iter().map(usize::to_string);
            line.raw("differs", &json::list(differs));
        }
        if let Some((was, now)) = &row.line_break {
            line.raw(
                "line_break",
                &json::list([json::bytes(was), json::bytes(now)]),
            );
        }
        for (what, side) in [("old", row.old), ("new", row.new)] {
            if let Some((_, values)) = side {
                line.raw(what, &values);
            }
        }
        writeln!(out, "{}", line.line())?
    }
    Ok(())
}
/// All that is known about a row, with its exact values as V.
struct Exact<V> {
    number: Option<u64>,
    mark: Mark,
    old: Option<(u64, V)>,
    new: Option<(u64, V)>,
    irregular: bool,
    differs: Vec<usize>,
    line_break: Option<(Vec<u8>, Vec<u8>)>,
}
fn exact<T: Table, V: PartialEq>(
    table: &mut T,
    n: usize,
    values: &impl Fn(&mut T, bool) -> Result<V>,
) -> Result<Exact<V>> {
    let columns = table.columns().len();
    let mark = table.load(n)?;
    let (old, new) = table.places(n);
    let mut side = |place: Option<u64>, new| {
        place
            .map(|place| Ok::<_, crate::Error>((place, values(table, new)?)))
            .transpose()
    };
    let (old, new) = (side(old, false)?, side(new, true)?);
    let aligned = table.aligned();
    let irregular = !aligned && columns != 0;
    let line_break = table.endings().map(|(a, b)| (a.to_vec(), b.to_vec()));
    let differs = match mark {
        Mark::Changed if aligned => (0..columns).filter(|&c| table.differs(c)).collect(),
        // The whole line is the only column.
        Mark::Changed if !irregular => {
            let same = old.as_ref().map(|o| &o.1) == new.as_ref().map(|n| &n.1);
            match line_break.is_some() && same {
                true => vec![],
                false => vec![0],
            }
        }
        _ => vec![],
    };
    Ok(Exact {
        number: table.number(n),
        mark,
        old,
        new,
        irregular,
        differs,
        line_break,
    })
}
fn kept<T: Table>(table: &mut T, new: bool) -> Result<Vec<Value>> {
    let mut all = Vec::new();
    table.values(new, &mut |value| all.push(value.keep()))?;
    Ok(all)
}
/// Changes as data.
pub(crate) fn changes<T: Table>(table: &mut T) -> Result<Vec<RowDiff>> {
    let side =
        |side: Option<(u64, Vec<Value>)>| side.map(|(number, values)| Row { number, values });
    let mut all = Vec::with_capacity(table.rows());
    for n in 0..table.rows() {
        let row = exact(table, n, &kept)?;
        all.push(RowDiff {
            n: row.number.unwrap_or(0),
            change: row.mark,
            old: side(row.old),
            new: side(row.new),
            differs: row.differs,
            irregular: row.irregular,
            line_break: row.line_break,
        })
    }
    Ok(all)
}
/// Rows of one file as data, one after another.
pub(crate) fn each_row<T: Table>(table: &mut T, each: &mut Each<'_, ShowItem>) -> Result<()> {
    for n in 0..table.rows() {
        let row = exact(table, n, &kept)?;
        if let Some((number, values)) = row.new {
            let irregular = row.irregular;
            let row = Row { number, values };
            give(each, ShowItem::Row { row, irregular })?
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sheet {
        columns: Vec<Column>,
        names: Vec<String>,
        rows: Vec<(Mark, Vec<Option<Cell>>)>,
        at: usize,
    }
    impl Table for Sheet {
        fn columns(&self) -> &[Column] {
            &self.columns
        }
        fn name(&self, column: usize, _: usize) -> String {
            self.names[column].clone()
        }
        fn number(&self, row: usize) -> Option<u64> {
            Some(row as u64 + 1)
        }
        fn places(&self, _: usize) -> (Option<u64>, Option<u64>) {
            (None, None)
        }
        fn values(&mut self, _: bool, _: &mut dyn FnMut(Held<'_>)) -> Result<()> {
            Ok(())
        }
        fn rows(&self) -> usize {
            self.rows.len()
        }
        fn place(&self, row: usize) -> String {
            (row * 7 + 1).to_string()
        }
        fn load(&mut self, row: usize) -> Result<Mark> {
            self.at = row;
            Ok(self.rows[row].0)
        }
        /// A row of one cell stands for a line.
        fn aligned(&self) -> bool {
            self.rows[self.at].1.len() == self.columns.len()
        }
        fn whole(&self, _: usize) -> Shown {
            (self.rows[self.at].1[0].clone().unwrap(), false)
        }
        fn differs(&self, column: usize) -> bool {
            matches!(self.rows[self.at].1[column], Some(Cell::Changed(..)))
        }
        fn cell(&mut self, column: usize, _: usize) -> Result<Option<Shown>> {
            Ok(self.rows[self.at].1[column]
                .clone()
                .map(|cell| (cell, false)))
        }
    }
    /// Columns that are in both versions. A cell `a>b` is a changed one.
    fn sheet(names: &str, rows: &[(Mark, &str)]) -> Sheet {
        let names: Vec<String> = names.split(' ').map(String::from).collect();
        let same: Vec<_> = (0..names.len()).map(|n| (n, n)).collect();
        let cell = |text: &str| match text.split_once('>') {
            Some((was, now)) if !was.ends_with('-') => Cell::Changed(was.into(), now.into()),
            _ => Cell::Value(text.into()),
        };
        let row = |text: &str| text.split(' ').map(|text| Some(cell(text))).collect();
        Sheet {
            columns: columns((names.len(), names.len()), &same),
            names,
            rows: rows.iter().map(|(mark, text)| (*mark, row(text))).collect(),
            at: 0,
        }
    }
    /// The table without the numbers of the changes, which take three characters here.
    fn printed(sheet: &mut Sheet, width: usize) -> String {
        let width = width + 3;
        let print = |sheet: &mut Sheet, color| {
            let mut out = Vec::new();
            print(sheet, "row", &Look { width, color }, &mut out).unwrap();
            String::from_utf8(out).unwrap()
        };
        let (plain, painted) = (print(sheet, false), print(sheet, true));
        assert!(painted.contains("\x1b["));
        assert_eq!(stripped(&painted), plain);
        for line in plain.lines() {
            assert!(line.width() <= width && !line.ends_with(' '), "{line:?}")
        }
        plain.lines().map(|l| format!("  {}\n", &l[5..])).collect()
    }
    fn stripped(text: &str) -> String {
        let mut parts = text.split("\x1b[");
        let first = parts.next().unwrap().to_string();
        parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
    }

    #[test]
    fn columns_stand_where_they_were() {
        let show = |counts, shared: &[(usize, usize)]| -> String {
            let name = |c: &Column| match (c.old, c.new) {
                (None, Some(n)) => format!("+{n}"),
                (Some(n), None) => format!("-{n}"),
                (_, Some(n)) if c.moved => format!(":{n}"),
                (_, n) => n.unwrap().to_string(),
            };
            let all: Vec<_> = columns(counts, shared).iter().map(name).collect();
            all.join(" ")
        };
        assert_eq!(show((2, 2), &[(0, 0), (1, 1)]), "0 1");
        assert_eq!(show((3, 2), &[(1, 0), (2, 1)]), "-0 0 1");
        assert_eq!(show((4, 3), &[(0, 0), (3, 2)]), "0 -1 -2 +1 2");
        assert_eq!(show((3, 3), &[(0, 1), (1, 2), (2, 0)]), ":0 1 2");
        assert_eq!(show((0, 0), &[]), "");
        assert_eq!(show((1, 1), &[]), "-0 +0");
    }
    #[test]
    fn everything_fits_or_is_left_out_by_name() {
        let rows = [
            (Mark::Changed, "1 aaaaaaaaaa bbbbbbbbbb 5>6 cccccccccc 9"),
            (Mark::Added, "22 dd ee 7 ff 10"),
        ];
        let mut table = sheet("id first second price third last", &rows);
        assert_eq!(
            printed(&mut table, 80),
            "  row  @@   id  first       second      price  third       last\n\
             \x20   1  ->    1  aaaaaaaaaa  bbbbbbbbbb  5->6   cccccccccc     9\n\
             \x20   8  +++  22  dd          ee          7      ff            10\n"
        );
        // The key and the change stay, then come the others in order.
        assert_eq!(
            printed(&mut table, 49),
            "  row  @@   id  first       ...  price  ...  last\n\
             \x20   1  ->    1  aaaaaaaaaa  ...  5->6   ...     9\n\
             \x20   8  +++  22  dd          ...  7      ...    10\n"
        );
        // Cells are cut before columns go.
        let long = "k xxxxxxxxxxxxxxxxxxxx1>xxxxxxxxxxxxxxxxxxxx2 yyyyyyyyyyyyyyyyyyyyyy>z";
        let mut table = sheet("id a b", &[(Mark::Changed, long)]);
        assert_eq!(
            printed(&mut table, 60),
            "  row  @@   id  a                      b\n\
             \x20   1  ->   k   …xxxxxxx1->…xxxxxxx2   yyyyyyyyyyyyyyyyy…->z\n"
        );
        // Then they go, and are counted.
        let names: Vec<String> = (0..3000).map(|n| format!("c{n}")).collect();
        let cells = |edit: &dyn Fn(usize) -> bool| -> String {
            let cell = |n| if edit(n) { "0>1" } else { "0" };
            (0..3000).map(cell).collect::<Vec<_>>().join(" ")
        };
        let row = cells(&|n| n == 1500 || n == 2999);
        let mut table = sheet(&names.join(" "), &[(Mark::Changed, &row)]);
        assert_eq!(
            printed(&mut table, 50),
            "  row  @@   c0  c1  c2  c3  ...  c1500  ...  c2999\n\
             \x20   1  ->    0   0   0   0  ...  0->1   ...  0->1\n"
        );
        let row = cells(&|_| true);
        let mut table = sheet(&names.join(" "), &[(Mark::Changed, &row)]);
        assert_eq!(
            printed(&mut table, 40),
            "  row  @@   c0    c1    c2    c3    ...\n\
             \x20   1  ->   0->1  0->1  0->1  0->1  ...\n"
        );
        let look = Look {
            width: 43,
            color: false,
        };
        let left = print(&mut table, "row", &look, &mut Vec::new()).unwrap();
        assert_eq!((left.columns, left.values), ((2996, 2996), 0));
    }
    #[test]
    fn wide_characters_and_arrows_keep_the_columns_straight() {
        let rows = [
            (Mark::Changed, "東京 a->b 1>2"),
            (Mark::Changed, "x a-->b->c 1>2"),
            (Mark::Removed, "line->text"),
        ];
        let mut table = sheet("名 b c", &rows);
        assert_eq!(
            printed(&mut table, 60),
            "  row  @@    名    b         c\n\
             \x20   1  -->   東京  a->b      1-->2\n\
             \x20   8  --->  x     a-->b->c  1--->2\n\
             \x20  15  ---   line->text\n"
        );
    }
    #[test]
    fn cut_values_still_differ() {
        let mut x = 7u32;
        let mut next = |n: u32| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 16) % n
        };
        let letters = ['a', 'b', '東', '-', 'é', '京'];
        for _ in 0..4000 {
            let len = next(40);
            let was: String = (0..len).map(|_| letters[next(6) as usize]).collect();
            let at = next(len + 1) as usize;
            let mut now: String = was.chars().take(at).collect();
            now.push('X');
            now.extend((0..next(30)).map(|_| 'z'));
            for room in 10..40 {
                let (a, b) = share(&was, &now, room);
                assert!(a.width() + b.width() <= room, "{was} {now} {room}");
                assert_ne!(a, b, "{was} {now} {room}");
            }
        }
        assert_eq!(cut("東京", 3), "東…");
        assert_eq!((cut("ab", 1), cut("ab", 0)), ("…".into(), String::new()));
    }
    #[test]
    fn rows_are_read_again_where_they_are_not_kept() {
        for (room, reads) in [(100, 3), (6, 4), (0, 6)] {
            let mut kept = Kept {
                rows: Vec::new(),
                room,
            };
            let mut count = 0;
            for n in [0, 1, 2, 0, 1, 2] {
                let row = kept.get(n, |was, now| {
                    count += 1;
                    was.push(n as u8);
                    now.extend([n as u8; 2]);
                    Ok(())
                });
                let n = n as u8;
                assert_eq!(*row.unwrap(), (vec![n], vec![n, n]));
            }
            assert_eq!(count, reads);
        }
    }
}
