use super::{Cell, Column, Look, Plan, Table, VALUE};
use crate::{Result, diff::Change as Mark};
use anstyle::Style;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Two spaces are between columns, and this stands for columns that are left out.
pub(super) const GAP: &str = "...";
const SPACE: usize = 2;

/// Cells are not cut below this width to make room for others.
const LEAST: usize = 12;

/// An arrow is not made longer than this.
const ARROW: usize = 9;

/// Cut a text to a width, with a mark where something is missing.
pub(super) fn cut(text: &str, room: usize) -> String {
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
pub(super) fn share(was: &str, now: &str, room: usize) -> (String, String) {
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
pub(super) fn arrow(texts: &[&str]) -> String {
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
pub(super) struct Line<'a> {
    look: &'a Look,
    text: String,
    spaces: usize,
}

impl<'a> Line<'a> {
    pub(super) fn new(look: &'a Look) -> Self {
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
    pub(super) fn fill(&mut self, pieces: &[(Style, &str)], width: usize, right: bool) {
        let taken: usize = pieces.iter().map(|(_, text)| text.width()).sum();
        let rest = width.saturating_sub(taken);
        self.spaces += if right { rest } else { 0 };
        pieces
            .iter()
            .for_each(|(style, text)| self.put(*style, text));
        self.spaces += if right { SPACE } else { rest + SPACE }
    }
    pub(super) fn end(self, out: &mut impl Write) -> Result<()> {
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
pub(super) enum Slot {
    Gap,
    Column {
        at: usize,
        width: usize,
        right: bool,
    },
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
pub(super) fn plan(table: &mut impl Table, label: &str, width: usize) -> Result<Plan> {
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
