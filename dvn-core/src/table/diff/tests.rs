mod columns;
mod keys;

use super::*;
use crate::{DiffOptions, list::Kept};
use crate::{report, table::layout::Kind};

use crate::table::test_data::Mem;

type Rows = Vec<Vec<String>>;

#[test]
fn a_column_note_limits_names_without_hiding_the_count() {
    let mut notes = Vec::new();
    note_columns(&mut notes, "none", Vec::new());
    let names: Vec<_> = (1..=12).map(|n| format!("c{n}")).collect();
    note_columns(&mut notes, "all", names.clone());
    let first = names.join(", ");
    assert_eq!(notes, [format!("all: {first}")]);
    let many = (1..1013).map(|n| {
        assert!(n <= 12, "formatted a name outside the listing");
        format!("c{n}")
    });
    assert_eq!(column_list(many), format!("{first} and 1,000 more"));
}

#[test]
fn a_read_error_on_either_side_outweighs_a_format_refusal() {
    use crate::table::{feather, r_table, spss};
    let readers = [feather::describe::<Mem>, spss::describe, r_table::describe];
    for (format, describe) in ["a Feather", "an SPSS", "an R"].into_iter().zip(readers) {
        for threads in [1, 2] {
            let run = |fail| {
                let open = |new| {
                    if fail == Some(new) {
                        return Err(crate::bad("read failed"));
                    }
                    Ok(Mem(Vec::new(), 0))
                };
                let (result, line, below) = report::tests::told(5, 80, |report| {
                    describe((0, 0), &open, ((threads, 1 << 20), 1 << 20), report)
                });
                assert!(line.is_empty() && below.is_empty());
                result
            };
            let why = run(None).unwrap().unwrap_err();
            assert!(
                why.starts_with(&format!("the old version is {format} file")),
                "{why}"
            );
            for new in [false, true] {
                assert_eq!(run(Some(new)).unwrap_err().to_string(), "read failed");
            }
        }
    }
}

/// A file with these columns, given as name and width. A name in capitals is text,
/// any other one a number.
fn file(columns: &[(&str, u32)], rows: &Rows, header: usize, paged: bool) -> (Layout, Mem) {
    let mut start = 0;
    let columns: Vec<Column> = columns
        .iter()
        .map(|&(name, width)| {
            start += width;
            Column {
                name: name.into(),
                start: start - width,
                width,
                kind: match name.starts_with(char::is_uppercase) {
                    true => Kind::Text,
                    false => Kind::Int,
                },
            }
        })
        .collect();
    let (lead, per) = if paged { (9, 5) } else { (0, 0) };
    let page = if paged { lead + per * start + 3 } else { 0 };
    let mut bytes = vec![b'h'; header];
    for (n, row) in rows.iter().enumerate() {
        if paged && n % per as usize == 0 {
            bytes.resize(header + n / per as usize * page as usize, b'e');
            // The type of a page of rows in a SAS file, and what else is there.
            bytes.extend(b"p\0\x01leader")
        }
        for (column, value) in columns.iter().zip(row) {
            let width = column.width as usize;
            if column.kind == Kind::Int {
                let n: i64 = value.parse().unwrap();
                bytes.extend(&n.to_le_bytes()[..width])
            } else {
                bytes.extend(format!("{value:\0<width$}").bytes())
            }
        }
    }
    let layout = Layout {
        format: Format::Stata,
        size: bytes.len() as u64,
        big_endian: false,
        columns,
        row: start,
        rows: rows.len() as u64,
        start: header as u64,
        start_row: 0,
        page,
        lead,
        per_page: per,
        early: Vec::new(),
        deleted: 0,
        gone: [].into(),
        runs: [].into(),
    };
    (layout, Mem(bytes, 0))
}

/// The line of the file, and what is below it.
fn told(
    old: &mut (Layout, Mem),
    new: &mut (Layout, Mem),
    ranges: &[Span],
    limit: usize,
    memory: usize,
) -> Option<(String, String)> {
    let (done, line, out) = report::tests::told(limit as u64, 120, |report| {
        let (old, new) = ((&old.0, &mut old.1), (&new.0, &mut new.1));
        describe(old, new, ranges, memory, None, report).unwrap()
    });
    assert!(done.is_ok() || (line.is_empty() && out.is_empty()));
    done.ok().map(|()| (line, out))
}

/// The one range outside which two files agree.
fn range(old: &Mem, new: &Mem) -> Span {
    let (a, b) = (&old.0, &new.0);
    let start = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let most = a.len().min(b.len()) - start;
    let same = a.iter().rev().zip(b.iter().rev());
    let end = same.take(most).take_while(|(x, y)| x == y).count();
    (
        start as u64..(a.len() - end) as u64,
        start as u64..(b.len() - end) as u64,
    )
}

const COLUMNS: [(&str, u32); 4] = [("id", 4), ("Name", 6), ("price", 4), ("note", 2)];

fn table(rows: usize) -> Rows {
    let row = |n: usize| [n, n * 7 % 13, n * 31 % 1000, n % 5];
    (0..rows)
        .map(|n| row(n).iter().map(|v| v.to_string()).collect())
        .collect()
}

fn both(a: (&[(&str, u32)], &Rows), b: (&[(&str, u32)], &Rows), limit: usize) -> (String, String) {
    let mut found = Vec::new();
    for paged in [false, true] {
        let (mut old, mut new) = (file(a.0, a.1, 40, paged), file(b.0, b.1, 40, paged));
        let near = range(&old.1, &new.1);
        let whole = (0..old.0.size, 0..new.0.size);
        for range in [near, whole] {
            found.push(told(&mut old, &mut new, &[range], limit, 1 << 20).unwrap())
        }
    }
    assert!(found.iter().all(|f| *f == found[0]), "{found:#?}");
    found.swap_remove(0)
}

/// Parts that are compared side by side find what one pass over all rows finds.
#[test]
fn long_parts_are_cut_where_rows_agree() {
    const COLUMNS: [(&str, u32); 4] = [("id", 4), ("Name", 6), ("day", 4), ("price", 4)];
    const TURNED: [(&str, u32); 4] = [("price", 8), ("day", 4), ("Name", 6), ("id", 4)];
    let row = |n: usize| [n, n % 13, n * n % 9973, n * 31 % 1000];
    let text = |row: [usize; 4]| row.iter().map(|v| v.to_string()).collect::<Vec<_>>();
    let old: Rows = (0..3000).map(|n| text(row(n))).collect();
    let dearer = |n: usize| {
        let [id, name, day, price] = row(n);
        [id, name, day, price + 5]
    };
    let mut same: Rows = (0..3000).map(|n| text(dearer(n))).collect();
    let straight = same.clone();
    same.remove(2100);
    same.insert(500, text([99999, 3, 88888, 7]));
    let mut fewer = same.clone();
    fewer.remove(900);
    let turned = |rows: &Rows| -> Rows {
        let turn = |row: &Vec<String>| row.iter().rev().cloned().collect();
        rows.iter().map(turn).collect()
    };
    let cases = [
        (&COLUMNS, straight, (0, 0, 3000)),
        (&COLUMNS, same.clone(), (1, 1, 2999)),
        (&COLUMNS, fewer.clone(), (1, 2, 2998)),
        (&TURNED, turned(&same), (1, 1, 2999)),
        (&TURNED, turned(&fewer), (1, 2, 2998)),
    ];
    for (columns, new, expected) in cases {
        let (mut a, mut b) = (
            file(&COLUMNS, &old, 40, true),
            file(columns, &new, 40, true),
        );
        let (mut old, mut new) = (Version::new(&a.0, &mut a.1), Version::new(&b.0, &mut b.1));
        let columns = &Columns::find(&old, &new, Vec::new());
        let whole = (0..a.0.rows, 0..b.0.rows);
        let mut tables = Tables {
            old: &mut old,
            new: &mut new,
            columns,
        };
        let mut parts = Vec::new();
        let mut push = |part: Span| {
            parts.push(part);
            Ok(())
        };
        let rest = tables.cut(whole.clone(), (150, 60), &mut push).unwrap();
        parts.extend(rest);
        assert!(parts.len() > 10, "{}", parts.len());
        let mut at = (0, 0);
        let opts = DiffOptions {
            limit: Some(5000),
            ..DiffOptions::default()
        };
        let pick = &Pick::new(&opts, None);
        let mut kept = Kept::default();
        let mut all = Tally::new(columns.shared.len(), pick);
        for part in parts {
            assert_eq!((part.0.start, part.1.start), at);
            at = (part.0.end, part.1.end);
            let mut tally = Tally::new(columns.shared.len(), pick);
            assert!(tables.walk(part, (512, &[]), &mut tally).unwrap());
            all.join(tally, &mut kept).unwrap()
        }
        assert_eq!(at, (whole.0.end, whole.1.end));
        assert_eq!((all.added, all.removed, all.changed), expected);
        let mut once = Tally::new(columns.shared.len(), pick);
        assert!(tables.walk(whole, (512, &[]), &mut once).unwrap());
        assert_eq!((once.added, once.removed, once.changed), expected);
        assert_eq!(all.columns, once.columns);
        let mut whole = Kept::default();
        let mut joined = Tally::new(columns.shared.len(), pick);
        joined.join(once, &mut whole).unwrap();
        assert_eq!(kept.matching, whole.matching);
        let entries = |kept: Kept| kept.list.read().unwrap().next(5000).unwrap();
        let (parts, whole) = (entries(kept), entries(whole));
        assert!(parts.iter().map(|e| e.n).eq(1..=parts.len() as u64));
        assert!(parts == whole)
    }
}

#[test]
fn changed_cells_are_named_by_row_and_column() {
    let old = table(1200);
    let mut new = old.clone();
    new[7][2] = "5".into();
    new[1100][1] = "other".into();
    new[1100][3] = "9".into();
    let (line, below) = both((&COLUMNS, &old), (&COLUMNS, &new), 100);
    assert_eq!(
        line,
        "rows: 0 added, 0 removed, 2 changed; 1,200 rows, 4 columns"
    );
    assert_eq!(
        below,
        "    row  @@     id  Name      price   note\n\
         \x20     8  ->      7  10        217->5  2\n\
         \x20 1,101  ->   1100  4->other  100     0->9\n"
    );
    // Only the rows within the ranges are read, and once more to be shown.
    let (mut a, mut b) = (
        file(&COLUMNS, &old, 40, false),
        file(&COLUMNS, &new, 40, false),
    );
    let at = |row: u64| 40 + 16 * row..40 + 16 * row + 16;
    let ranges = [(at(7), at(7)), (at(1100), at(1100))];
    let again = told(&mut a, &mut b, &ranges, 100, 1 << 20).unwrap();
    assert_eq!(again, (line, below));
    assert_eq!((a.1.1, b.1.1), (64, 64));
}

#[test]
fn rows_that_came_and_went_do_not_unsettle_the_others() {
    let old = table(1000);
    let mut new = old.clone();
    new.insert(300, ["7777", "new", "1", "2"].map(String::from).to_vec());
    let (line, below) = both((&COLUMNS, &old), (&COLUMNS, &new), 100);
    assert!(line.starts_with("rows: 1 added, 0 removed, 0 changed; 1,000 -> 1,001 rows"));
    assert_eq!(
        below,
        "  row  @@     id  Name  price  note\n  301  +++  7777  new       1     2\n"
    );
    let (line, below) = both((&COLUMNS, &new), (&COLUMNS, &old), 100);
    assert!(line.starts_with("rows: 0 added, 1 removed, 0 changed; 1,001 -> 1,000 rows"));
    assert_eq!(
        below,
        "  row  @@     id  Name  price  note\n  301  ---  7777  new       1     2\n"
    );
    // As many rows as before, but not the same ones, and a cell changed as well.
    new.remove(600);
    new[800][2] = "-1".into();
    let (line, below) = both((&COLUMNS, &old), (&COLUMNS, &new), 100);
    assert!(line.starts_with("rows: 1 added, 1 removed, 1 changed; "));
    let marks: Vec<&str> = below.lines().map(|l| l[..10].trim()).collect();
    assert_eq!(
        marks,
        ["row  @@", "301  +++", "600  ---", "801  ->"],
        "{below}"
    );
    // A block of rows longer than a window, and another column in every row.
    let mut new = table(1000);
    let more = (0..500).map(|n| vec![(5000 + n).to_string(), "b".into(), "0".into(), "0".into()]);
    new.splice(400..400, more);
    for row in &mut new {
        row.push("3".into())
    }
    let wider = [&COLUMNS[..], &[("w", 1)]].concat();
    for memory in [30_000, 1 << 20] {
        let mut a = file(&COLUMNS, &old, 40, true);
        let mut b = file(&wider, &new, 60, true);
        let ranges = [(0..a.0.size, 0..b.0.size)];
        let (line, _) = told(&mut a, &mut b, &ranges, 5, memory).unwrap();
        assert!(
            line.starts_with("rows: 500 added, 0 removed, 0 changed;"),
            "{line}"
        );
    }
}
