//! A table of the rows that differ, for a person at a terminal.
//!
//! It follows the Tabular Diff Format of Frictionless Data: a column of tags says what
//! happened to each row, a row above the names says what happened to each column, and a
//! changed cell holds the old and the new value with an arrow between them.
//!
//! Nothing here holds all rows. They are gone through three times: to find the columns
//! that changed, to measure the columns that may fit, and to print.
use crate::{Result, rows};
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
    /// A line below the table.
    pub fn note(&self, out: &mut impl Write, text: &str) -> Result<()> {
        Ok(writeln!(out, "  {}", self.paint(DIM, text))?)
    }
}

/// What happened to a row.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Mark {
    Added,
    Removed,
    Changed,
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
/// The rows to show. Everything about a row is asked after it was loaded.
pub(crate) trait Table {
    fn columns(&self) -> &[Column];
    /// The name of a column, or its number.
    fn name(&self, column: usize) -> String;
    fn rows(&self) -> usize;
    /// Where a row is.
    fn place(&self, row: usize) -> String;
    fn load(&mut self, row: usize) -> Result<Mark>;
    /// Whether the row has the columns of the table. If not, it is shown as one text.
    fn aligned(&self) -> bool;
    /// The text of such a row, of about `most` characters.
    fn whole(&self, most: usize) -> Cell;
    /// Whether a changed row differs in a column that both versions have.
    fn differs(&self, column: usize) -> bool;
    /// None if the version that the row is from lacks the column.
    fn cell(&mut self, column: usize) -> Result<Option<Cell>>;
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
        let len = row.0.len() + row.1.len();
        let row = Rc::new(row);
        if n == self.rows.len() && len <= self.room {
            self.room -= len;
            self.rows.push(row.clone())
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
fn number(text: &str) -> bool {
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
    /// Widths of the columns for places and for tags, and what is left for the others.
    place: usize,
    tag: usize,
    room: usize,
    slots: Vec<Slot>,
    /// The arrow of each row.
    arrows: Vec<u8>,
    /// Columns with changes that are not shown.
    hidden: Vec<usize>,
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
                width: table.name(c).width().max(columns[c].tag().0.len()),
                ..Measure::default()
            };
            (c, measure)
        })
        .collect();
    let mut place = label.width();
    let mut arrows = Vec::with_capacity(table.rows());
    for n in 0..table.rows() {
        place = place.max(table.place(n).width());
        let mark = table.load(n)?;
        let cells: Vec<(usize, Cell)> = match table.aligned() {
            true => measures
                .keys()
                .filter_map(|&c| Some(table.cell(c).transpose()?.map(|cell| (c, cell))))
                .collect::<Result<_>>()?,
            false => vec![(0, table.whole(width))],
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
                    let number = number(text);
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
    let room = width.saturating_sub(3 * SPACE + place + tag).max(1);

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
    let hidden = which(true).filter(|c| !shown.contains(c)).collect();
    Ok(Plan {
        place,
        tag,
        room,
        slots,
        arrows,
        hidden,
    })
}

/// Print the rows as a table no wider than asked for. `label` says what the places are.
pub(crate) fn print(
    table: &mut impl Table,
    label: &str,
    look: &Look,
    out: &mut impl Write,
) -> Result<bool> {
    // Room for a place, a tag and one short cell, and no more than a person can use.
    let plan = plan(table, label, look.width.clamp(40, 10_000))?;
    let columns = table.columns().to_vec();
    let start = |place: (Style, &str), tag: (Style, &str)| {
        let mut line = Line::new(look);
        line.fill(&[place], plan.place, true);
        line.fill(&[tag], plan.tag, false);
        line
    };
    let gap = |line: &mut Line<'_>| line.fill(&[(DIM, GAP)], GAP.len(), false);
    if columns.iter().any(Column::differs) {
        let mut line = start((PLAIN, ""), (BOLD, "!"));
        for slot in &plan.slots {
            match *slot {
                Slot::Gap => gap(&mut line),
                Slot::Column { at, width, right } => {
                    let (text, style) = columns[at].tag();
                    line.fill(&[(style, text)], width, right)
                }
            }
        }
        line.end(out)?
    }
    let mut line = start((BOLD, label), (BOLD, "@@"));
    for slot in &plan.slots {
        match *slot {
            Slot::Gap => gap(&mut line),
            Slot::Column { at, width, right } => {
                line.fill(&[(BOLD, &cut(&table.name(at), width))], width, right)
            }
        }
    }
    line.end(out)?;
    for (n, &len) in plan.arrows.iter().enumerate() {
        let mark = table.load(n)?;
        let arrow = format!("{}>", "-".repeat(usize::from(len).saturating_sub(1)));
        let (tag, style) = match mark {
            Mark::Added => ("+++", GREEN),
            Mark::Removed => ("---", RED),
            Mark::Changed => (&*arrow, YELLOW),
        };
        let mut line = start((DIM, &table.place(n)), (style, tag));
        let fill = |line: &mut Line<'_>, cell: &Cell, width: usize, right, style| match cell {
            Cell::Value(text) => line.fill(&[(style, &cut(text, width))], width, right),
            Cell::Changed(was, now) => {
                let (was, now) = share(was, now, width.saturating_sub(arrow.len()));
                let pieces = [(RED, &*was), (PLAIN, &*arrow), (GREEN, &*now)];
                line.fill(&pieces, width, right)
            }
        };
        let row = if mark == Mark::Changed { PLAIN } else { style };
        if !table.aligned() {
            fill(&mut line, &table.whole(plan.room), plan.room, false, row);
            line.end(out)?;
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
                    let cell = table.cell(at)?.unwrap_or(Cell::Value(String::new()));
                    fill(&mut line, &cell, width, right, style)
                }
            }
        }
        line.end(out)?
    }
    if !plan.hidden.is_empty() {
        let (s, are) = if plan.hidden.len() == 1 {
            ("", "is")
        } else {
            ("s", "are")
        };
        let count = rows::group(plan.hidden.len() as u64);
        look.note(
            out,
            &format!(
                "{count} column{s} with changes {are} not shown; a wider terminal or --width shows more"
            ),
        )?;
        // The row of tags would have said this.
        for (what, tag) in [("added", "+++"), ("removed", "---"), ("moved", ":")] {
            let those = plan.hidden.iter().filter(|&&c| columns[c].tag().0 == tag);
            let names: Vec<String> = those.map(|&c| table.name(c)).collect();
            if let Some(names) = rows::listed(names.iter().map(|name| name.as_bytes())) {
                look.note(out, &format!("columns {what}: {names}"))?
            }
        }
    }
    Ok(plan.hidden.is_empty())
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
        fn name(&self, column: usize) -> String {
            self.names[column].clone()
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
        fn whole(&self, _: usize) -> Cell {
            self.rows[self.at].1[0].clone().unwrap()
        }
        fn differs(&self, column: usize) -> bool {
            matches!(self.rows[self.at].1[column], Some(Cell::Changed(..)))
        }
        fn cell(&mut self, column: usize) -> Result<Option<Cell>> {
            Ok(self.rows[self.at].1[column].clone())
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
    fn printed(sheet: &mut Sheet, width: usize) -> String {
        let print = |sheet: &mut Sheet, color| {
            let mut out = Vec::new();
            print(sheet, "row", &Look { width, color }, &mut out).unwrap();
            String::from_utf8(out).unwrap()
        };
        let (plain, painted) = (print(sheet, false), print(sheet, true));
        assert!(painted.contains("\x1b["));
        assert_eq!(stripped(&painted), plain);
        for line in plain.lines().filter(|line| !line.contains("--width")) {
            assert!(line.width() <= width && !line.ends_with(' '), "{line:?}")
        }
        plain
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
             \x20   1  ->   0->1  0->1  0->1  0->1  ...\n\
             \x20 2,996 columns with changes are not shown; a wider terminal or --width shows more\n"
        );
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
