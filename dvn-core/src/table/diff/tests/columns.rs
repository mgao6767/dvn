use super::*;

#[test]
fn columns_are_matched_by_name() {
    let old = table(700);
    let pick = |rows: &Rows, order: &[usize]| -> Rows {
        let row = |r: &Vec<String>| order.iter().map(|&n| r[n].clone()).collect();
        rows.iter().map(row).collect()
    };
    let named = |order: &[usize]| -> Vec<_> { order.iter().map(|&n| COLUMNS[n]).collect() };
    let nothing = "rows: 0 added, 0 removed, 0 changed; 700 rows, ";
    // Added, removed, and in another order.
    let order = [0, 1, 3];
    let (few, fewer) = (named(&order), pick(&old, &order));
    let names = "  row  @@   id  Name  price  note\n";
    let (line, below) = both((&few, &fewer), (&COLUMNS, &old), 100);
    assert_eq!(line, format!("{nothing}4 columns; columns: price added"));
    let rest = "  all other values in the rows are unchanged\n";
    assert_eq!(below, format!("       !{:14}+++\n{names}{rest}", ""));
    let (line, below) = both((&COLUMNS, &old), (&few, &fewer), 100);
    assert_eq!(line, format!("{nothing}3 columns; columns: price removed"));
    assert_eq!(below, format!("       !{:14}---\n{names}{rest}", ""));
    let order = [2, 0, 3, 1];
    let (other, mut moved) = (named(&order), pick(&old, &order));
    let (line, below) = both((&COLUMNS, &old), (&other, &moved), 100);
    assert_eq!(line, format!("{nothing}4 columns"));
    assert_eq!(
        below,
        format!(
            "       !{0:11}:{0:9}:\n  row  @@   price  id  note  Name\n{rest}",
            ""
        )
    );
    moved[9][0] = "-3".into();
    let (_, below) = both((&COLUMNS, &old), (&other, &moved), 100);
    assert_eq!(
        below,
        format!(
            "       !{0:14}:{0:11}:\n  row  @@   price    id  note  Name\n   10  ->   279->-3   9     4    11\n",
            ""
        )
    );
    // Another width, where the values read the same or do not.
    let mut wide = COLUMNS;
    wide[1].1 = 9;
    wide[3].1 = 1;
    let mut new = old.clone();
    new[2][1] = "longer it".into();
    let (_, below) = both((&COLUMNS, &old), (&wide, &new), 100);
    assert_eq!(
        below,
        "  row  @@   id  Name          price  note\n    3  ->    2  1->longer it     62     2\n  columns of another width: Name, note\n"
    );
    // Two columns of the same shape that traded names hold other values, though hardly
    // a byte of the file changed.
    let (a, b) = ([("a", 2), ("b", 2)], [("b", 2), ("a", 2)]);
    let rows: Rows = (0..9).map(|n| vec![n.to_string(), "4".into()]).collect();
    let mut old = file(&a, &rows, 40, false);
    let mut new = file(&b, &rows, 40, false);
    let (line, _) = told(&mut old, &mut new, &[(0..9, 0..9)], 100, 1 << 20).unwrap();
    assert!(
        line.starts_with("rows: 0 added, 0 removed, 8 changed;"),
        "{line}"
    );
    // Nothing in common.
    let mut new = file(&[("c", 2), ("d", 2)], &rows, 40, false);
    assert!(told(&mut old, &mut new, &[(0..9, 0..9)], 100, 1 << 20).is_none());
}

#[test]
fn bytes_that_moved_are_no_change() {
    let rows = table(500);
    for paged in [false, true] {
        // Only the header grew.
        let mut old = file(&COLUMNS, &rows, 40, paged);
        let mut new = file(&COLUMNS, &rows, 57, paged);
        let (line, below) = told(&mut old, &mut new, &[(0..40, 0..57)], 100, 1 << 20).unwrap();
        assert!(line.starts_with("rows: 0 added, 0 removed, 0 changed; 500 rows"));
        assert_eq!(below, "  no row differs, but other parts of the file do\n");
        assert_eq!((old.1.1, new.1.1), (0, 0), "no row is read for this");
    }
    // Equal bytes that belong to other columns are no equal rows.
    let rows: Rows = (0..60)
        .map(|_| ["1", "2"].map(String::from).to_vec())
        .collect();
    let columns = [("a", 1), ("b", 1)];
    let mut old = file(&columns, &rows, 40, false);
    let mut new = file(&columns, &rows, 40, false);
    new.0.start -= 1;
    let (line, _) = told(&mut old, &mut new, &[(0..1, 0..1)], 100, 1 << 20).unwrap();
    assert!(
        line.starts_with("rows: 0 added, 0 removed, 60 changed;"),
        "{line}"
    );
}

#[test]
fn long_lists_are_cut_and_say_so() {
    let old = table(3000);
    let mut new = old.clone();
    for row in new.iter_mut().step_by(2) {
        row[2] = "-7".into()
    }
    let (line, below) = both((&COLUMNS, &old), (&COLUMNS, &new), 2);
    assert!(line.starts_with("rows: 0 added, 0 removed, 1,500 changed;"));
    assert_eq!(
        below,
        "  row  @@   id  Name  price   note\n\
         \x20   1  ->    0     0  0->-7      0\n\
         \x20   3  ->    2     1  62->-7     2\n  \
         changed in: price (1,500)\n  \
         changes 1 to 2 of 1,500. Next: --changes 3:4\n"
    );
    for row in &mut new {
        row[2] = "-7".into()
    }
    let (_, below) = both((&COLUMNS, &old), (&COLUMNS, &new), 100);
    assert_eq!(
        below,
        "  row  @@   id  Name  price    note\n\
         \x20   1  ->    0     0  0->-7       0\n\
         \x20   2  ->    1     7  31->-7      1\n\
         \x20   3  ->    2     1  62->-7      2\n\
         \x20   4  ->    3     8  93->-7      3\n\
         \x20   5  ->    4     2  124->-7     4\n  \
         column price changed in all 3,000 rows\n  \
         changes 1 to 5 of 3,000. Next: --changes 6:105\n"
    );
}

#[test]
fn nothing_moves_the_cursor_and_nonsense_is_refused() {
    let columns = [("id", 4), ("N\x1b[2J\n", 6)];
    let rows = |text: &str| -> Rows { vec![vec!["1".into(), text.into()]] };
    let (_, below) = both((&columns, &rows("a")), (&columns, &rows("\x1b[2J\n")), 9);
    assert_eq!(
        below,
        "  row  @@   id  N\\u{1b}[2J\\n\n    1  ->    1  a->\\u{1b}[2J\\n\n"
    );
    let (_, below) = both((&[("id", 4)], &rows("a")), (&columns, &rows("a")), 9);
    assert!(!below.contains('\x1b') && below.contains("  +++\n  row  @@   id  N\\u{1b}[2J\\n\n"));

    // Layouts that disagree with the file or with themselves.
    let good = table(20);
    let check = |spoil: &dyn Fn(&mut Layout), memory: usize| {
        let mut old = file(&COLUMNS, &good, 40, false);
        let mut new = file(&COLUMNS, &table(19), 40, false);
        spoil(&mut new.0);
        let ranges = [(0..old.0.size, 0..new.1.0.len() as u64)];
        told(&mut old, &mut new, &ranges, 9, memory).is_none()
    };
    assert!(!check(&|_| {}, 1 << 20));
    assert!(check(&|t| t.rows = 0, 1 << 20));
    assert!(check(&|t| t.rows = u64::MAX, 1 << 20));
    assert!(check(&|t| t.start += 1, 1 << 20));
    assert!(check(&|t| t.columns[3].start = 15, 1 << 20));
    assert!(check(&|t| t.columns[3].width = u32::MAX, 1 << 20));
    assert!(check(&|t| t.columns.clear(), 1 << 20));
    assert!(check(&|_| {}, 100), "not even one row fits");
}

#[test]
fn values_that_read_alike_are_not_taken_for_equal() {
    // Bytes that are no UTF-8, in a column of the same and of another width.
    for width in [4, 6] {
        let rows: Rows = vec![vec!["1".into(), "nXe".into()]];
        let mut old = file(&[("id", 4), ("N", 4)], &rows, 40, false);
        let mut new = file(&[("id", 4), ("N", width)], &rows, 40, false);
        (old.1.0[45], new.1.0[45]) = (0xe9, 0xe8);
        let ranges = [range(&old.1, &new.1)];
        let (line, below) = told(&mut old, &mut new, &ranges, 9, 1 << 20).unwrap();
        assert!(line.starts_with("rows: 0 added, 0 removed, 1 changed;"));
        assert!(below.contains("n\\xe9e->n\\xe8e\n"), "{below}");
    }
    // Text that only differs in the blanks at its end, and equal text before other bytes.
    let one = |text: &str| vec![vec!["1".to_string(), text.to_string()]];
    let columns = [("id", 4), ("N", 60)];
    let (_, below) = both((&columns, &one("a")), (&columns, &one("a ")), 9);
    assert_eq!(below, "  row  @@   id  N\n    1  ->    1  \"a\"->\"a \"\n");
    let (_, below) = both((&columns, &one("a\0x")), (&columns, &one("a\0y")), 9);
    assert_eq!(
        below,
        "  row  @@   id  N\n    1  ->    1  a->a\n  values that read the same before and after an arrow are equal, but stored in another way\n"
    );
    let long = "x".repeat(55);
    let texts = (one(&format!("{long}1")), one(&format!("{long}2")));
    let (_, below) = both((&columns, &texts.0), (&columns, &texts.1), 9);
    assert_eq!(
        below,
        "  row  @@   id  N\n    1  ->    1  …xxxxxxxxxxxxxxxx1->…xxxxxxxxxxxxxxxx2\n  1 value shortened: --full\n"
    );
}

#[test]
fn columns_of_another_type_are_compared_by_value() {
    let mut rows = table(50);
    let mut old = file(&COLUMNS, &rows, 40, false);
    rows[8][2] = "77".into();
    // The same numbers as doubles.
    let mut wide = COLUMNS;
    wide[2].1 = 8;
    let mut new = file(&wide, &rows, 40, false);
    new.0.columns[2].kind = Kind::Double;
    for (n, row) in rows.iter().enumerate() {
        let value: f64 = row[2].parse().unwrap();
        new.1.0[40 + 20 * n + 10..][..8].copy_from_slice(&value.to_le_bytes());
    }
    let ranges = [range(&old.1, &new.1)];
    let (line, below) = told(&mut old, &mut new, &ranges, 9, 1 << 20).unwrap();
    assert!(
        line.starts_with("rows: 0 added, 0 removed, 1 changed;"),
        "{line}"
    );
    assert_eq!(
        below,
        "  row  @@   id  Name  price    note\n    9  ->    8     4  248->77     3\n  columns of another type: price\n"
    );
}

#[test]
fn long_strings_are_left_out_and_named() {
    let columns = [("id", 4), ("text", 8), ("price", 4)];
    let row = |id: usize, text: usize| [id, text, 5].map(|n| n.to_string()).to_vec();
    let rows: Rows = (0..30).map(|n| row(n, n)).collect();
    // A row comes in, and all references after it change.
    let mut more: Rows = (0..31).map(|n| row(n - usize::from(n > 9), n)).collect();
    more[9][0] = "99".into();
    let make = |rows: &Rows, end: &[u8]| {
        let mut made = file(&columns, rows, 40, false);
        made.0.columns[1].kind = Kind::Other;
        made.1.0.extend(end);
        made.0.size = made.1.0.len() as u64;
        made
    };
    let say = |new: &mut (Layout, Mem)| {
        let mut old = make(&rows, b"one");
        let ranges = [range(&old.1, &new.1)];
        told(&mut old, new, &ranges, 9, 1 << 20).unwrap()
    };
    let (line, below) = say(&mut make(&more, b"one"));
    assert!(
        line.starts_with("rows: 1 added, 0 removed, 0 changed;"),
        "{line}"
    );
    let skipped = "  the long strings in column text are not compared";
    assert_eq!(
        below,
        format!(
            "  row  @@   id  text            price\n   10  +++  99  (not compared)      5\n{skipped}\n"
        )
    );
    let outside =
        "  the file also differs outside its rows (labels, dates), which is not compared\n";
    let (_, below) = say(&mut make(&rows, b"two"));
    assert_eq!(
        below,
        format!(
            "{skipped}, and the part of the file that holds them differs\n  \
             all other values in the rows are unchanged\n{outside}"
        )
    );
    // Not silent about it where rows changed as well.
    let mut edit = rows.clone();
    edit[3][2] = "6".into();
    let (_, below) = say(&mut make(&edit, b"two"));
    assert!(below.contains("holds them differs\n") && below.contains(outside));
    assert!(
        below.contains("\n    4  ->    3  (not compared)  5->6\n"),
        "{below}"
    );
}

#[test]
fn rows_marked_as_deleted_are_mentioned() {
    let rows = table(40);
    let make = |marks: &[usize]| {
        let mut made = file(&COLUMNS, &rows, 40, true);
        made.0.format = Format::Sas;
        let page = made.0.page as usize;
        for mark in marks {
            made.1.0[40 + mark * page + 1] = 0x80
        }
        made
    };
    let note = "rows as deleted, and diff does not tell those from the others\n";
    for (old, new, who) in [
        (&[][..], &[3][..], "the new version marks"),
        (&[7], &[], "the old version marks"),
        (&[0], &[0, 1], "both versions mark"),
    ] {
        let (mut a, mut b) = (make(old), make(new));
        // Even if nothing but the mark is within the range.
        let mut near = range(&a.1, &b.1);
        if old == [0] {
            near = (0..near.0.end, 0..near.1.end)
        }
        let (line, below) = told(&mut a, &mut b, &[near], 9, 1 << 20).unwrap();
        assert!(line.starts_with("rows: 0 added, 0 removed, 0 changed;"));
        assert!(below.starts_with(&format!("  {who} {note}")), "{below}");
        assert!(!below.contains("no row differs"), "{below}");
    }
    // Another row of a marked page: only the bytes behind the rows of the page change.
    // The last page has nothing behind its rows here, so it is one before.
    for mark in [3, 6] {
        let (mut a, mut b) = (make(&[mark]), make(&[mark]));
        let tail = 40 + (mark + 1) * a.0.page as usize - 1;
        b.1.0[tail] ^= 1;
        let near = tail as u64..tail as u64 + 1;
        let ranges = [(near.clone(), near)];
        let (_, below) = told(&mut a, &mut b, &ranges, 9, 1 << 20).unwrap();
        assert!(
            below.starts_with(&format!("  both versions mark {note}")),
            "{below}"
        );
    }
    let (mut a, mut b) = (make(&[]), make(&[]));
    b.1.0[40 + 5] ^= 1;
    let near = range(&a.1, &b.1);
    let (_, below) = told(&mut a, &mut b, &[near], 9, 1 << 20).unwrap();
    assert!(!below.contains("deleted"), "{below}");
}
