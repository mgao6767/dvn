use super::{
    Cell, Column, Left, Look, Shown, Table, VALUE, exact,
    width::{GAP, Line, Slot, cut, plan, share},
};
use crate::{
    Result,
    diff::Change as Mark,
    json,
    paint::{BOLD, DIM, GREEN, PLAIN, RED, YELLOW},
    rows,
};
use anstyle::Style;
use std::io::Write;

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
