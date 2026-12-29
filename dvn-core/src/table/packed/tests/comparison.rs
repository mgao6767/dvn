use super::*;

#[test]
fn shows_changed_rows() {
    for s in all_kinds() {
        let old: Vec<_> = (0..900).map(|n| s.row(n)).collect();
        let mut new = old.clone();
        new[0][15..21].copy_from_slice(b"      ");
        new[451][15..21].copy_from_slice(b"@@@@@@");
        new[700][15..21].copy_from_slice(b"other ");
        new.remove(800);
        let (a, b) = (file(&s, &old, MIXED), file(&s, &new, MIXED));
        let whole = [(0..a.len() as u64, 0..b.len() as u64)];
        for near in [&ranges(&a, &b)[..], &whole] {
            let (line, below, _) = told(&a, &b, near, 100, 1 << 30).unwrap();
            assert_eq!(
                line,
                "rows: 0 added, 1 removed, 3 changed; 900 -> 899 rows, 4 columns"
            );
            assert_eq!(
                below,
                "  row  @@    value  day         name          small\n\
                 \x20   1  ->        0  1960-01-01  r0->\"\"            7\n\
                 \x20 452  ->   112.75  1961-03-27  r451->@@@@@@      7\n\
                 \x20 701  ->      175  1961-12-01  r700->other       7\n\
                 \x20 801  ---     200  1962-03-11  r800              7\n  \
                 the file also differs outside its rows (labels, dates), which is not compared\n",
                "{s:?}",
            );
        }
    }
}

#[test]
fn leaves_out_equal_pages_and_still_knows_the_numbers() {
    for s in all_kinds() {
        let old: Vec<_> = (0..6000).map(|n| s.row(n)).collect();
        let mut new = old.clone();
        // Rows of the same length when packed, so nothing moves.
        new[2000][15..21].copy_from_slice(b"x2000 ");
        new[4500][15..21].copy_from_slice(b"x4500 ");
        let (a, b) = (file(&s, &old, MIXED), file(&s, &new, MIXED));
        let near = ranges(&a, &b);
        assert_eq!(near.len(), 2);
        let (line, below, read) = told(&a, &b, &near, 100, 1 << 30).unwrap();
        assert!(line.starts_with("rows: 0 added, 0 removed, 2 changed; 6,000 rows"));
        let shown = "@@   value   day         name          small\n";
        let rows = [
            "->        500  1965-06-23  r2000->x2000      7\n",
            "->       1125  1972-04-27  r4500->x4500      7\n",
        ];
        let want = |label: &str, places: [&str; 2]| {
            format!(
                "  {label:>7}  {}  {:>7}  {}  {:>7}  {}",
                shown.replace("value ", " value"),
                places[0],
                rows[0],
                places[1],
                rows[1]
            )
        };
        let squeeze = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert_eq!(squeeze(&below), squeeze(&want("row", ["2,001", "4,501"])));
        let pieces = |read: &[bool]| read.iter().filter(|read| **read).count();
        for read in &read {
            assert!(
                pieces(read) * 5 < read.len(),
                "{} of {}",
                pieces(read),
                read.len()
            );
        }
        // Where counting would take too long, the list says where the rows are.
        let (again, below, _) = told(&a, &b, &near, 100, 1000).unwrap();
        assert_eq!(again, line);
        let lines: Vec<Vec<&str>> = below
            .lines()
            .map(|l| l.split_whitespace().collect())
            .collect();
        assert_eq!(lines[0][0], "byte");
        for (line, row) in lines[1..].iter().zip([2000, 4500]) {
            let at: usize = line[0].replace(',', "").parse().unwrap();
            let packed = packed(&b);
            let same = |len: usize| packed.unpack(&b[at..at + len], &mut [0; ROW]).is_some();
            assert!((1..=ROW).any(same) && line.contains(&format!("r{row}->x{row}").as_str()));
        }
        // A row before all others needs no counting.
        new[0][15..21].copy_from_slice(b"x0    ");
        let b = file(&s, &new, MIXED);
        let (_, below, _) = told(&a, &b, &ranges(&a, &b), 1, 0).unwrap();
        assert!(below.starts_with("  row  @@") && below.contains("\n    1  ->"));
    }
}

#[test]
fn compares_compressed_with_other_files() {
    for s in all_kinds() {
        let old: Vec<_> = (0..100).map(|n| s.row(n)).collect();
        let mut new = old.clone();
        new[60][15..21].copy_from_slice(b"other ");
        let plain = Sample { mark: b"", ..s }.write();
        let same = file(&s, &old, MIXED);
        let b = file(&s, &new, MIXED);
        let whole = |a: &[u8], b: &[u8]| [(0..a.len() as u64, 0..b.len() as u64)];
        let (line, below, _) = told(&plain, &b, &whole(&plain, &b), 9, 0).unwrap();
        assert_eq!(
            line,
            "rows: 0 added, 0 removed, 1 changed; 100 rows, 4 columns"
        );
        let list = "  row  @@   value  day         name        small\n   \
                    61  ->      15  1960-03-01  r60->other      7\n  ";
        let rest =
            "the file also differs outside its rows (labels, dates), which is not compared\n";
        assert_eq!(below, format!("{list}{rest}"));
        let (_, below, _) = told(&b, &plain, &whole(&b, &plain), 9, 0).unwrap();
        assert!(below.contains("other->r60"));
        let (line, below, _) = told(&plain, &same, &whole(&plain, &same), 9, 0).unwrap();
        assert!(line.starts_with("rows: 0 added, 0 removed, 0 changed;"));
        assert_eq!(below, "  no row differs, but other parts of the file do\n");
        // The other scheme, and the other width and order of numbers.
        let other = Sample {
            mark: if s.mark == b"SASYZCRL" {
                b"SASYZCR2"
            } else {
                b"SASYZCRL"
            },
            big: !s.big,
            wide: !s.wide,
            ..s
        };
        for other in [
            Sample {
                mark: other.mark,
                ..s
            },
            Sample {
                wide: other.wide,
                ..s
            },
            other,
        ] {
            let rows: Vec<_> = (0..100).map(|n| other.row(n)).collect();
            let a = file(&other, &rows, MIXED);
            let (line, _, _) = told(&a, &same, &whole(&a, &same), 9, 0).unwrap();
            assert!(
                line.starts_with("rows: 0 added, 0 removed, 0 changed;"),
                "{line}"
            );
            let (line, _, _) = told(&a, &b, &whole(&a, &b), 9, 0).unwrap();
            assert!(
                line.starts_with("rows: 0 added, 0 removed, 1 changed;"),
                "{line}"
            );
        }
    }
}

#[test]
fn mentions_rows_marked_as_deleted() {
    let s = Sample {
        mark: b"SASYZCRL",
        ..SAMPLE
    };
    let rows: Vec<_> = (0..900).map(|n| s.row(n)).collect();
    let a = file(&s, &rows, MIXED);
    let mut b = a.clone();
    let page = 1024 + 5 * SIZE + s.lead() - 8;
    assert_eq!(b[page..page + 2], [0, 0]);
    b[page] = 0x80;
    let (line, below, _) = told(&a, &b, &ranges(&a, &b), 9, 1 << 30).unwrap();
    assert!(line.starts_with("rows: 0 added, 0 removed, 0 changed;"));
    assert_eq!(
        below,
        "  the new version marks rows as deleted, and diff does not tell those from the others\n  \
         all other values in the rows are unchanged\n"
    );
}

#[test]
fn refuses_what_it_does_not_understand() {
    let s = Sample {
        mark: b"SASYZCRL",
        ..SAMPLE
    };
    let rows: Vec<_> = (0..900).map(|n| s.row(n)).collect();
    let a = file(&s, &rows, MIXED);
    let first = 1024 + 5 * SIZE;
    let refused = |at: usize, value: u8| {
        let mut b = a.clone();
        assert_ne!(b[at], value);
        b[at] = value;
        told(&a, &b, &ranges(&a, &b), 9, 1 << 30).err()
    };
    assert_eq!(refused(first + 33, 1), Some(ASTRAY), "a page of plain rows");
    assert_eq!(refused(first + 33, 4), Some(ASTRAY), "rows on an amendment");
    assert_eq!(refused(first + 36, 3), Some(ASTRAY), "fewer rows");
    assert_eq!(
        refused(first + 40 + 16, 5),
        Some(ASTRAY),
        "an unknown pointer"
    );
    assert_eq!(
        refused(first + 40 + 16, 1),
        Some(ASTRAY),
        "a row that is not there"
    );
    assert_eq!(
        refused(first + 40 + 8, 25),
        Some(ASTRAY),
        "a row that is too long"
    );
    // Rows that share their bytes.
    let mut b = a.clone();
    for n in 0..30 {
        put(&mut b, false, first + 40 + 24 * n, 1500, 8);
        put(&mut b, false, first + 48 + 24 * n, 500, 8);
    }
    assert_eq!(
        told(&a, &b, &ranges(&a, &b), 9, 1 << 30).err(),
        Some(ASTRAY)
    );
}

#[test]
fn survives_damage() {
    for (s, step) in all_kinds()
        .filter(|s| s.amended)
        .zip([53, 59, 61, 67, 71, 73, 79, 83])
    {
        let old: Vec<_> = (0..260).map(|n| s.row(n)).collect();
        let mut new = old.clone();
        new[70][15..21].copy_from_slice(b"other ");
        let (a, b) = (file(&s, &old, MIXED), file(&s, &new, MIXED));
        let check = |d: &[u8]| {
            let _ = told(&a, d, &ranges(&a, d), 9, 1 << 30);
            let whole = [(0..d.len() as u64, 0..a.len() as u64)];
            let _ = told(d, &a, &whole, 9, 0);
        };
        for len in (0..b.len()).step_by(step * 5) {
            check(&b[..len])
        }
        let mut d = b.clone();
        for at in (step % 3..b.len()).step_by(step) {
            let old = d[at];
            for new in [0, 0xff, old ^ 1, old ^ 0x80] {
                d[at] = new;
                if new != old {
                    check(&d)
                }
            }
            d[at] = old
        }
    }
}
