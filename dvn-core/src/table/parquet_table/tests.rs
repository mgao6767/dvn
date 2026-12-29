use super::super::parquet_rows::tests::{
    Column, Data, PACKED_FILES, column, file, say, some, with, word,
};
use super::*;
use parquet::basic::{Encoding, LogicalType};

const ONE: (usize, usize) = (1, 1 << 25);
fn texts(rows: usize) -> Column {
    column("name", Data::Bytes(some(rows, word))).of(LogicalType::String)
}
/// A number for each row, a text and a price.
fn sample(rows: usize) -> Vec<Column> {
    let price = |n: usize| n as f64 / 4.0;
    vec![
        column("id", Data::Long((0..rows as i64).map(Some).collect())),
        texts(rows),
        column(
            "price",
            Data::Double((0..rows).map(price).map(Some).collect()),
        ),
    ]
}
fn change(c: &mut Column, edit: impl Fn(&mut Vec<Option<f64>>)) {
    match &mut c.data {
        Data::Double(v) => edit(v),
        _ => unreachable!(),
    }
}
/// Take these rows out of every column.
fn without(columns: &[Column], gone: Range<usize>) -> Vec<Column> {
    fn cut<V: Clone>(v: &mut Vec<V>, gone: Range<usize>) {
        v.drain(gone);
    }
    let mut columns = columns.to_vec();
    for c in &mut columns {
        match &mut c.data {
            Data::Long(v) => cut(v, gone.clone()),
            Data::Bytes(v) => cut(v, gone.clone()),
            Data::Double(v) => cut(v, gone.clone()),
            _ => unreachable!(),
        }
    }
    columns
}
#[track_caller]
fn check(old: &[u8], new: &[u8], expected: &str) {
    let said = say(old, new, ONE);
    assert!(said == expected, "{said}\ninstead of\n{expected}")
}

#[test]
fn changed_rows_are_listed() {
    let first = sample(1000);
    let old = file(&first, &[600, 400], false);
    let mut next = first.clone();
    change(&mut next[2], |v| {
        (v[4], v[5], v[700]) = (None, Some(-0.5), Some(1e9))
    });
    let Data::Bytes(v) = &mut next[1].data else {
        unreachable!()
    };
    // A null, the text that reads like it, and an empty one.
    (v[1], v[3], v[5]) = (None, Some(b"null".into()), Some(vec![]));
    check(
        &old,
        &file(&next, &[600, 400], true),
        "rows: 0 added, 0 removed, 5 changed; 1,000 rows, 3 columns\n\
         \x20 row  @@    id  name              price\n\
         \x20   2  ->     1  aword1->null      0.25\n\
         \x20   4  ->     3  null->\"null\"      0.75\n\
         \x20   5  ->     4  aaaaword16        1->null\n\
         \x20   6  ->     5  word25word25->\"\"  1.25->-0.5\n\
         \x20 701  ->   700  word51            175->1000000000\n\
         \x20 stored in another way, with the same values: id (2 of 2 row groups)\n",
    );
    // Rows that go from the second row group, and others that come at the end.
    let fewer = without(&first, 650..652);
    check(
        &old,
        &file(&fewer, &[600, 398], false),
        "rows: 0 added, 2 removed, 0 changed; 1,000 -> 998 rows, 3 columns\n\
         \x20 row  @@    id  name           price\n\
         \x20 651  ---  650  word30word30   162.5\n\
         \x20 652  ---  651                162.75\n",
    );
    check(
        &file(&fewer, &[600, 398], false),
        &old,
        "rows: 2 added, 0 removed, 0 changed; 998 -> 1,000 rows, 3 columns\n\
         \x20 row  @@    id  name           price\n\
         \x20 651  +++  650  word30word30   162.5\n\
         \x20 652  +++  651                162.75\n",
    );
    let more = file(&sample(1002), &[600, 402], false);
    check(
        &old,
        &more,
        "rows: 2 added, 0 removed, 0 changed; 1,000 -> 1,002 rows, 3 columns\n\
         \x20   row  @@     id  name             price\n\
         \x20 1,001  +++  1000  word16             250\n\
         \x20 1,002  +++  1001  aword25aword25  250.25\n",
    );
}
#[test]
fn columns_come_go_and_move() {
    let first = sample(500);
    let old = file(&first, &[300, 200], false);
    let mut next = first.clone();
    change(&mut next[2], |v| v[8] = Some(3.0));
    let half = column(
        "half",
        Data::Double((0..500).map(|n| Some(n as f64 / 2.0)).collect()),
    );
    next.insert(1, half);
    check(
        &old,
        &file(&next, &[300, 200], false),
        "rows: 0 added, 0 removed, 1 changed; 500 rows, 4 columns; columns: half added\n\
         \x20      !         +++\n\
         \x20 row  @@   id  half  name                price\n\
         \x20   9  ->    8     4  aaaword64aaaword64  2->3\n",
    );
    next.swap(2, 3);
    next.remove(1);
    check(
        &old,
        &file(&next, &[300, 200], false),
        "rows: 0 added, 0 removed, 1 changed; 500 rows, 3 columns\n\
         \x20      !               :\n\
         \x20 row  @@   id  price  name\n\
         \x20   9  ->    8  2->3   aaaword64aaaword64\n",
    );
    next.pop();
    check(
        &old,
        &file(&next, &[300, 200], false),
        "rows: 0 added, 0 removed, 1 changed; 500 rows, 2 columns; columns: name removed\n\
         \x20      !        ---\n\
         \x20 row  @@   id  name                price\n\
         \x20   9  ->    8  aaaword64aaaword64  2->3\n",
    );
    // Another type, with the same values but for one.
    let mut next = first.clone();
    next[0].data = Data::Double((0..500).map(|n| Some(n as f64)).collect());
    change(&mut next[0], |v| v[9] = Some(9.5));
    check(
        &old,
        &file(&next, &[300, 200], false),
        "rows: 0 added, 0 removed, 1 changed; 500 rows, 3 columns\n\
         \x20 row  @@   id      name  price\n\
         \x20  10  ->   9->9.5         2.25\n\
         \x20 columns of another type: id\n",
    );
}
#[test]
fn the_same_values_are_no_change() {
    let first = sample(500);
    let old = file(&first, &[300, 200], false);
    let mut next = first.clone();
    next[2].encoding = Some(Encoding::BYTE_STREAM_SPLIT);
    check(
        &old,
        &file(&next, &[300, 200], false),
        "rows: 0 added, 0 removed, 0 changed; 500 rows, 3 columns\n\
         \x20 stored in another way, with the same values: price (2 of 2 row groups)\n",
    );
    check(
        &old,
        &file(&first, &[100, 400], false),
        "rows: 0 added, 0 removed, 0 changed; 500 rows, 3 columns\n\
         \x20 no row differs, but they are in other row groups than before\n",
    );
    let packed = |n: usize| PACKED_FILES[n].1;
    check(
        packed(0),
        packed(1),
        "rows: 0 added, 0 removed, 0 changed; 60 rows, 2 columns\n\
         \x20 stored in another way, with the same values: n (2 of 2 row groups), s (2 of 2)\n",
    );
    check(
        packed(4),
        packed(1),
        "rows: 0 added, 0 removed, 0 changed; 60 rows, 2 columns\n\
         \x20 stored in another way, with the same values: n (2 of 2 row groups), s (2 of 2)\n",
    );
}
#[test]
fn nested_columns_are_named() {
    let mut first = sample(500);
    let mut part = first[2].clone();
    (part.name, part.nested) = ("part", true);
    first.insert(1, part);
    let old = file(&first, &[300, 200], false);
    let mut next = first.clone();
    change(&mut next[3], |v| v[8] = Some(3.0));
    check(
        &old,
        &file(&next, &[300, 200], false),
        "rows: 0 added, 0 removed, 1 changed; 500 rows, 4 columns\n\
         \x20 row  @@   id  s.part      name                price\n\
         \x20   9  ->    8  {\"part\":2}  aaaword64aaaword64  2->3\n",
    );
    change(&mut next[1], |v| v[400] = Some(3.0));
    let said = say(&old, &file(&next, &[300, 200], false), ONE);
    assert!(said.contains("0 added, 0 removed, 2 changed"), "{said}");
    assert!(said.contains(r#"{"part":100}->{"part":3}"#), "{said}");
    check(
        &old,
        &file(&without(&first, 7..8), &[299, 200], false),
        "rows: 0 added, 1 removed, 0 changed; 500 -> 499 rows, 4 columns\n\
         \x20 row  @@   id  s.part         name      price\n\
         \x20   8  ---   7  {\"part\":1.75}  aaword49   1.75\n",
    );
    // A column that has the name of a member.
    let mut next = first.clone();
    (next[1].name, next[1].nested) = ("s.part", false);
    check(
        &old,
        &file(&next, &[300, 200], false),
        "rows: 500 (same); 4 columns\n\
         \x20 columns added: s.part\n\
         \x20 columns removed: s.part\n\
         \x20 changed rows are not listed: two columns have the same name\n",
    );
}
#[test]
fn a_new_column_that_cannot_be_read_is_named() {
    let first = sample(500);
    let old = file(&first, &[300, 200], false);
    let mut next = first.clone();
    change(&mut next[2], |v| v[8] = Some(3.0));
    let mut more = first[2].clone();
    more.name = "more";
    next.push(more);
    let mut new = file(&next, &[300, 200], false);
    let at = with(&new, |footer| footer.chunk(0, 3).at.clone()).unwrap();
    new[at.start as usize..at.end as usize].fill(0xff);
    check(
        &old,
        &new,
        "rows: 0 added, 0 removed, 1 changed; 500 rows, 4 columns; columns: more added\n\
         \x20      !                                   +++\n\
         \x20 row  @@   id  name                price  more\n\
         \x20   9  ->    8  aaaword64aaaword64  2->3   (not readable)\n\
         \x20 not readable: more (a page is damaged, or stored in a way that dvn does not know)\n",
    );
    // A column of both versions that cannot be read leaves no table.
    let mut new = file(&next, &[299, 201], false);
    let at = with(&new, |footer| footer.chunk(1, 2).at.clone()).unwrap();
    new[at.start as usize..at.end as usize].fill(0xff);
    let said = say(&old, &new, ONE);
    assert!(
        said.starts_with("rows: 500 (same); 3 -> 4 columns\n"),
        "{said}"
    );
    assert!(said.contains("changed rows are not listed: a page is damaged"));
}
/// Many rows, so that several workers decode them.
#[test]
fn threads_make_no_difference() {
    let rows = 90_000;
    let first = sample(rows);
    let mut next = first.clone();
    change(&mut next[2], |v| (v[100], v[70_000]) = (Some(0.5), None));
    let next = without(&next, 40_000..40_003);
    let old = file(&first, &[rows], false);
    let new = file(&next, &[50_000, rows - 50_003], true);
    let one = say(&old, &new, ONE);
    assert!(
        one.starts_with("rows: 0 added, 3 removed, 2 changed; 90,000 -> 89,997 rows"),
        "{one}"
    );
    for limits in [(1, 1 << 30), (2, 1 << 30), (7, 1 << 30), (7, 1 << 28)] {
        assert_eq!(say(&old, &new, limits), one)
    }
    assert_eq!(one.lines().count(), 7, "{one}");
}
#[test]
fn damaged_files_never_give_a_wrong_table() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize % n
    };
    let (mut told, mut refused) = (0, 0);
    for encoding in [
        None,
        Some(Encoding::DELTA_BYTE_ARRAY),
        Some(Encoding::DELTA_LENGTH_BYTE_ARRAY),
    ] {
        let mut columns = sample(2000);
        columns[1].encoding = encoding;
        let good = file(&columns, &[1200, 800], encoding.is_some());
        let other = file(&without(&columns, 5..6), &[1199, 800], false);
        for n in 0..300 {
            let mut new = good.clone();
            for _ in 0..=next(3) {
                let at = 4 + next(good.len() - 4);
                new[at] = match next(3) {
                    0 => 0xff,
                    1 => new[at] ^ 1 << next(8),
                    _ => next(256) as u8,
                }
            }
            let said = say(if n % 2 == 0 { &good } else { &other }, &new, ONE);
            assert!(!said.contains("not readable"), "{said}");
            let table = said.contains(" changed; ");
            // A table counts all rows, or there is none.
            assert!(!table || said.contains(" 2,000 rows, 3 columns"), "{said}");
            told += usize::from(table);
            refused += usize::from(!table)
        }
    }
    assert!(told > 100 && refused > 100, "{told} {refused}")
}
