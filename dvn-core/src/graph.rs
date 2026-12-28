//! The left margin of a log. Only the drawing follows a line past a
//! filtered commit. The parent IDs in the log always stay as recorded.
use crate::{Paint, format::Id, history::Revision};
use anstyle::AnsiColor;
use std::collections::{BTreeMap, BTreeSet};

/// Keep the ends of lines past the display limit, but stop at the edge
/// of a revision range. A hidden merge follows the side that supplied
/// the selected values.
#[derive(Default)]
pub(crate) struct Links {
    positions: BTreeMap<Id, usize>,
    open: BTreeSet<Id>,
    skipped: Vec<(Id, Id)>,
    parents: Vec<Vec<Id>>,
}
impl Links {
    pub fn keep(&mut self, id: Id, shown: Option<&Revision>) {
        if !self.open.remove(&id) && shown.is_none() {
            return;
        }
        self.positions.insert(id, self.positions.len());
        if let Some(commit) = shown {
            self.open.extend(commit.parents());
            self.parents.push(commit.parents().collect());
        }
    }
    pub fn skip(&mut self, id: Id, parent: Option<Id>) {
        if self.open.remove(&id)
            && let Some(parent) = parent
        {
            self.open.insert(parent);
            self.skipped.push((id, parent));
        }
    }
    /// Whether every line from a displayed commit has an end.
    pub fn closed(&self) -> bool {
        self.open.is_empty()
    }
    pub fn finish(mut self) -> Vec<Vec<usize>> {
        // Parents come after children, so one pass backwards suffices,
        // even when thousands of commits separate two changes to a row.
        for (id, parent) in self.skipped.into_iter().rev() {
            if let Some(&at) = self.positions.get(&parent) {
                self.positions.insert(id, at);
            }
        }
        self.parents
            .into_iter()
            .map(|parents| {
                let mut ends = Vec::new();
                for id in parents {
                    if let Some(&at) = self.positions.get(&id)
                        && !ends.contains(&at)
                    {
                        ends.push(at);
                    }
                }
                ends
            })
            .collect()
    }
}

#[derive(Clone, Copy)]
struct Lane {
    next: usize,
    colour: usize,
}

#[derive(Default)]
pub(crate) struct Graph {
    lanes: Vec<Lane>,
    colour: usize,
    bend: Option<Bend>,
}

// A diagonal can continue through the next star in a one-line log.
enum Bend {
    Right(usize),
    Left(usize),
}

// A graph column takes two cells. Keep the colours separate until the
// line is complete so that the escapes never enter the width.
type Cell = (&'static str, usize);
const SPACE: Cell = (" ", 0);
const COLOURS: [AnsiColor; 6] = [
    AnsiColor::Red,
    AnsiColor::Green,
    AnsiColor::Yellow,
    AnsiColor::Blue,
    AnsiColor::Magenta,
    AnsiColor::Cyan,
];

struct Lines<'a> {
    cells: Vec<Cell>,
    paint: Paint,
    out: &'a mut String,
    text: std::str::Lines<'a>,
}
impl Lines<'_> {
    fn bars(&mut self, lanes: &[Lane]) {
        for (n, lane) in lanes.iter().enumerate() {
            self.cells[2 * n] = ("|", lane.colour);
        }
    }
    fn line(&mut self, text: bool) {
        let message = if text { self.text.next() } else { None };
        let width = match message {
            Some(_) => self.cells.len(),
            None => self
                .cells
                .iter()
                .rposition(|c| *c != SPACE)
                .map_or(0, |n| n + 1),
        };
        for &(s, colour) in &self.cells[..width] {
            if !self.paint.0 || matches!(s, " " | "*") {
                self.out.push_str(s);
            } else {
                self.out
                    .push_str(&self.paint.style(COLOURS[colour].on_default(), s));
            }
        }
        self.out.push_str(message.unwrap_or_default());
        self.out.push('\n');
        self.cells.fill(SPACE);
    }

    fn star(
        &mut self,
        lanes: &[Lane],
        at: usize,
        new: &[Lane],
        bend: Option<&Bend>,
        closing: bool,
    ) {
        let colour = lanes[at].colour;
        let extra = new.len().saturating_sub(1);
        let after = &lanes[at + 1..];
        // Make room for merges with more than two parents.
        let widen = extra.saturating_sub(1) * 2;
        if !after.is_empty() {
            for step in 0..widen {
                self.bars(&lanes[..=at]);
                for (n, lane) in after.iter().enumerate() {
                    let bar = if step == 0 { "|" } else { "\\" };
                    self.cells[2 * (at + n + 1) + step] = (bar, lane.colour);
                }
                self.line(false);
            }
        }
        self.bars(&lanes[..at]);
        self.cells[2 * at] = ("*", colour);
        for step in 1..=widen {
            let bar = if step == widen { "." } else { "-" };
            self.cells[2 * at + step] = (bar, new[step / 2].colour);
        }
        for (n, lane) in after.iter().enumerate() {
            let col = at + n + 1;
            let bar = match bend {
                _ if widen > 0 => "\\",
                Some(Bend::Right(start)) if extra > 0 && col > *start => "\\",
                Some(Bend::Left(start)) if col >= *start && closing => "/",
                _ => "|",
            };
            self.cells[2 * col + widen] = (bar, lane.colour);
        }
        self.line(true);
    }

    fn fork(&mut self, lanes: &[Lane], at: usize, new: &[Lane], left: bool, right: bool) {
        let after = &lanes[at + 1..];
        self.bars(&lanes[..at]);
        if left {
            self.cells[2 * at - 1] = ("/", lanes[at - 1].colour);
        }
        self.cells[2 * at] = ("|", new[0].colour);
        for (n, lane) in new.iter().enumerate().skip(1) {
            self.cells[2 * (at + n) - 1] = ("\\", lane.colour);
        }
        if right {
            self.cells[2 * (at + new.len()) - 1] = ("\\", after[0].colour);
        }
        for (n, lane) in after.iter().enumerate() {
            let end = 2 * (at + n + new.len());
            if new.len() == 1 {
                self.cells[end] = ("|", lane.colour);
            } else {
                self.cells[end - 1] = ("\\", lane.colour);
            }
        }
        self.line(true);
    }

    /// Close a column. A line that meets an earlier one crosses any
    /// intervening columns. The columns beyond it move left together.
    fn close(&mut self, lanes: &mut Vec<Lane>, at: usize, to: Option<usize>) {
        let colour = lanes[at].colour;
        self.bars(&lanes[..at]);
        if let Some(end) = to {
            self.cells[2 * at - 1] = ("/", colour);
            for n in end + 1..at - 1 {
                self.cells[2 * n + 1] = ("_", colour);
            }
        }
        for (n, lane) in lanes.iter().enumerate().skip(at + 1) {
            self.cells[2 * n - 1] = ("/", lane.colour);
        }
        lanes.remove(at);
        if to.is_some() || at < lanes.len() {
            self.line(true);
        } else {
            self.cells.fill(SPACE);
        }
        if let Some(end) = to
            && end + 1 < at
        {
            self.bars(lanes);
            self.cells[2 * end + 1] = ("/", colour);
            self.line(true);
        }
    }
}

impl Graph {
    fn lane(&mut self, next: usize) -> Lane {
        let colour = self.colour;
        self.colour = (colour + 1) % COLOURS.len();
        Lane { next, colour }
    }

    pub fn draw(
        &mut self,
        id: usize,
        parents: &[usize],
        text: &str,
        paint: Paint,
        out: &mut String,
    ) {
        let at = self
            .lanes
            .iter()
            .position(|lane| lane.next == id)
            .unwrap_or_else(|| {
                let lane = self.lane(id);
                self.lanes.push(lane);
                self.lanes.len() - 1
            });
        let colour = self.lanes[at].colour;
        // A merge can go straight to a parent already in the adjacent
        // column. Otherwise open a column for each additional parent.
        let merge = parents.len() > 1;
        let left = merge && at > 0 && self.lanes[at - 1].next == parents[0];
        let right = merge
            && parents.len() == 2 + usize::from(left)
            && self
                .lanes
                .get(at + 1)
                .is_some_and(|lane| Some(&lane.next) == parents.last());
        let middle = &parents[usize::from(left)..parents.len() - usize::from(right)];
        let mut new = Vec::new();
        for &next in middle {
            let lane = match self.lanes.iter().find(|lane| lane.next == next) {
                Some(lane) => *lane,
                None if new.is_empty() => Lane { next, colour },
                None => self.lane(next),
            };
            new.push(lane);
        }
        let extra = new.len().saturating_sub(1);
        let mut lines = Lines {
            cells: vec![SPACE; 2 * (self.lanes.len() + extra)],
            paint,
            out,
            text: text.lines(),
        };
        let closing = matches!(parents, [parent] if self.lanes.iter().any(|l| l.next == *parent));
        lines.star(&self.lanes, at, &new, self.bend.as_ref(), closing);
        if merge {
            lines.fork(&self.lanes, at, &new, left, right);
        }
        self.bend = (extra > 0).then_some(Bend::Right(at));
        if new.is_empty() {
            lines.close(&mut self.lanes, at, None);
        } else {
            self.lanes.splice(at..=at, new);
            // When two paths lead to the same commit they meet here,
            // even if another branch lies between them.
            let mut seen = BTreeMap::new();
            let mut n = 0;
            while n < self.lanes.len() {
                let tip = self.lanes[n].next;
                if let Some(&end) = seen.get(&tip) {
                    lines.close(&mut self.lanes, n, Some(end));
                    self.bend = (end + 1 == n).then_some(Bend::Left(end));
                } else {
                    seen.insert(tip, n);
                    n += 1;
                }
            }
        }
        while lines.text.clone().next().is_some() {
            self.bend = None;
            lines.bars(&self.lanes);
            lines.line(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A word gives the commit and then its parents in order.
    fn picture(words: &str) -> String {
        let mut graph = Graph::default();
        let mut out = String::new();
        for word in words.split_whitespace() {
            let mut letters = word.bytes().map(usize::from);
            let id = letters.next().unwrap();
            let parents = letters.collect::<Vec<_>>();
            graph.draw(id, &parents, &word[..1], Paint(false), &mut out);
        }
        assert!(graph.lanes.is_empty());
        out
    }
    #[test]
    fn the_line_of_a_shared_parent_crosses_intervening_lines() {
        assert_eq!(
            picture("FDE ECB DBC CA BA A"),
            "*   F\n|\\\n| *   E\n| |\\\n* | | D\n|\\| |\n| |/\n|/|\n| * C\n* | B\n|/\n* A\n"
        );
        assert_eq!(
            picture("FBE EBC CA BA A"),
            "*   F\n|\\\n| * E\n|/|\n| * C\n* | B\n|/\n* A\n"
        );
    }
    #[test]
    fn a_merge_can_have_more_than_two_parents() {
        assert_eq!(
            picture("FBCDE EA DA CA BA A"),
            "*---.   F\n|\\ \\ \\\n| | | * E\n| | * | D\n| | |/\n| * / C\n| |/\n* / B\n|/\n* A\n"
        );
    }
    #[test]
    fn lanes_lead_to_exactly_the_parents_still_to_come() {
        let mut graph = Graph::default();
        let mut open = std::collections::BTreeSet::new();
        let mut out = String::new();
        for n in 0..256 {
            let parents: Vec<_> = (n + 1..256)
                .filter(|p| (31 * p + 11 * n) % 53 < 3)
                .take(1 + n % 5)
                .collect();
            open.remove(&n);
            open.extend(&parents);
            out.clear();
            graph.draw(n, &parents, "one\ntwo\nthree\n", Paint(false), &mut out);
            assert_eq!(out.matches('*').count(), 1, "{out}");
            assert_eq!(graph.lanes.len(), open.len());
            assert_eq!(
                graph
                    .lanes
                    .iter()
                    .map(|l| l.next)
                    .collect::<std::collections::BTreeSet<_>>(),
                open
            );
        }
    }
}
