use super::*;

#[test]
fn rows_are_compared_by_the_columns_they_share() {
    let names = |line: &str| -> Vec<Vec<u8>> {
        line.split(',')
            .map(|name| name.as_bytes().to_vec())
            .collect()
    };
    let find = |was: &str, now: &str| Shared::find(Some(b','), &names(was), &names(now));
    assert!(find("a,b", "a,b").is_none());
    assert!(find("a,b,b", "a,b").is_none() && find("a,b", "a,b,b").is_none());
    assert!(find("a,b", "c,d").is_none());
    assert!(find("a,b", "a,c").unwrap().still);
    assert!(!find("a,b", "b,a").unwrap().still && !find("a,b", "a,b,c").unwrap().still);

    let head = "id,name,amount,note";
    let rows: Vec<Vec<String>> = (0..900)
        .map(|i| {
            [i, i * 7 % 13, i * 31 % 1000, i % 3]
                .map(|n| n.to_string())
                .to_vec()
        })
        .collect();
    // The new header, and where its columns come from.
    type From = Option<usize>;
    let cases: [(&str, &[From]); 6] = [
        (
            "id,name,amount,note,x",
            &[Some(0), Some(1), Some(2), Some(3), None],
        ),
        (
            "x,id,name,amount,note",
            &[None, Some(0), Some(1), Some(2), Some(3)],
        ),
        ("id,amount,note", &[Some(0), Some(2), Some(3)]),
        ("name,amount,note", &[Some(1), Some(2), Some(3)]),
        ("note,name,id,amount", &[Some(3), Some(1), Some(0), Some(2)]),
        ("id,name,x,note", &[Some(0), Some(1), None, Some(3)]),
    ];
    for (now, from) in cases {
        let shared = find(head, now).unwrap();
        let line = |row: &Vec<String>| -> String {
            let field = |n: &From| n.map_or("new", |n| &row[n]);
            from.iter().map(field).collect::<Vec<_>>().join(",")
        };
        let old: Vec<String> = rows.iter().map(|row| row.join(",")).collect();
        let mut new: Vec<String> = rows.iter().map(line).collect();
        // A changed cell, a row that came, one that went, and one that lost a field.
        let mut row = rows[200].clone();
        row[1] = "\"other, quoted\"".into();
        new[200] = line(&row);
        let short = new[700].rsplit_once(',').unwrap().0.to_string();
        new[700] = short;
        new.remove(500);
        let come = ["9999", "came", "1", "2"].map(String::from).to_vec();
        new.insert(400, line(&come));
        let old = format!("{head}\n{}\n", old.join("\n"));
        let new = format!("{now}\n{}\n", new.join("\n"));
        let cuts: [Cut; 3] = [blocks, content_cut, wide_cut];
        for (cut, parts) in cuts.into_iter().flat_map(|cut| [(cut, false), (cut, true)]) {
            let mut a = Mem::new(old.as_bytes(), cut);
            let mut b = Mem::new(new.as_bytes(), cut);
            let size = old.len() as u64;
            let whole = Around {
                floor: Some(0),
                ceiling: Some(size),
                size,
            };
            let job = ((0..size, 0..new.len() as u64), whole);
            let mut jobs = vec![job.clone()];
            let (comma, by) = (Some(b','), Some(&shared));
            if parts {
                jobs.clear();
                let rest = split(&mut a, &mut b, job, comma, by, &SMALL, |job| {
                    jobs.push(job);
                    Ok(())
                });
                jobs.extend(rest.unwrap());
                // No column but the first tells rows apart alone. Together they do.
                assert!(jobs.len() > 5, "{now}: {}", jobs.len());
            }
            let start = |all: &str| all.lines().take(2).collect::<Vec<_>>().join("\n");
            let form = Form::read(start(&old).as_bytes(), start(&new).as_bytes(), &[]);
            let pick = Pick::new(&DiffOptions::default(), None);
            let mut tally = Tally::default();
            for job in jobs {
                let end = walk(
                    &mut a,
                    &mut b,
                    job,
                    comma,
                    by,
                    (&SMALL, &[], &Spare::default()),
                    &mut |row| tally.take(row, &form, &pick),
                );
                assert_eq!(end.unwrap(), Walk::Done);
            }
            let counts = (tally.added, tally.removed, tally.changed, tally.reshaped);
            // Without the column that tells rows apart, the pairs near an edit are a guess.
            if now.contains("id") {
                // A row without a field for every name goes by its first field, which
                // finds its partner only if that is the first column of both versions.
                // The changed cell shows only where its column stayed.
                let cell = u64::from(now.contains("name"));
                let expected = match now.starts_with("id") {
                    true => (1, 1, cell + 1, 1),
                    false => (2, 2, cell, 0),
                };
                assert_eq!(counts, expected, "{now} in parts: {parts}");
                let out = printed((old.as_bytes(), new.as_bytes()), tally, &form, 200, &pick);
                let shown = out.contains("9->\"other, quoted\"");
                assert_eq!(shown, cell == 1, "{now}: {out}");
            }
        }
    }
}

#[test]
fn lines_with_open_quotes_are_not_compared_by_name() {
    let names = |line: &str| -> Vec<Vec<u8>> {
        line.split(',')
            .map(|name| name.as_bytes().to_vec())
            .collect()
    };
    let shared = Shared::find(Some(b','), &names("id,a,b"), &names("id,c,b")).unwrap();
    // The line in the middle has three fields, but it is part of one.
    let old = b"id,a,b\n1,2,\"x\n3,4,5\n6\"\n";
    let new = b"id,c,b\n1,2,\"x\n3,9,5\n6\"\n";
    let (mut a, mut b) = (Mem::new(old, blocks), Mem::new(new, blocks));
    let size = old.len() as u64;
    let whole = Around {
        floor: None,
        ceiling: None,
        size,
    };
    let job = ((0..size, 0..size), whole);
    let mut ignore = |_: Row<'_>| {};
    let by = Some(&shared);
    let end = walk(
        &mut a,
        &mut b,
        job,
        Some(b','),
        by,
        (&FRAME, &[], &Spare::default()),
        &mut ignore,
    );
    assert_eq!(end.unwrap(), Walk::Open);
    assert!(open(b"1,\"x") && !open(b"1,\"x\"\"y\"") && !open(b""));
}

#[test]
fn a_literal_quote_can_recover_a_missing_separator() {
    let row = b"1,6\",desk";
    let split = |width| fields(row, b',').with_width(width).collect::<Vec<_>>();
    let original = fields(row, b',').collect::<Vec<_>>();
    assert_eq!(original.len(), 2);
    assert_eq!(split(2), original);
    assert_eq!(split(3), [b"1".as_slice(), b"6\"", b"desk"]);
    assert_eq!(split(4), original);
    let text = b"id,width,item\r\n1,6\",desk\r\n";
    assert!(sniff(text).1.is_empty());
    assert_eq!(sniff_records(text).1.len(), 3);

    // A balanced pair around a separator already has a meaning.
    let row = br#"1,a"b,c"d,desk"#;
    assert_eq!(
        fields(row, b',').with_width(3).nth(1).unwrap(),
        br#"a"b,c"d"#
    );
    assert_eq!(fields(row, b',').with_width(4).count(), 3);
    assert_eq!(
        fields(b"1,\"unfinished,desk", b',').with_width(3).count(),
        2
    );
}

#[test]
fn the_byte_order_mark_can_span_pieces_before_a_quoted_field() {
    let row = b"\xef\xbb\xbf\"top\nbottom\",note\r\n";
    for a in 0..row.len() {
        for b in a..row.len() {
            let mut record = Record::default();
            assert_eq!(record.end(&row[..a], false), None);
            assert_eq!(record.end(&row[a..b], false), None);
            assert_eq!(record.end(&row[b..], false), Some(row.len() - b));
            assert_eq!(record.breaks, 1);
        }
    }
    // Neither an incomplete mark nor a mark after text starts a field.
    for prefix in [b"\xef".as_slice(), b"\xef\xbb", b"X\xef\xbb\xbf"] {
        let mut record = Record::default();
        assert_eq!(record.end(prefix, false), None);
        assert_eq!(record.end(b"\"top\nbottom\",note\n", false), Some(5));
    }
}

#[test]
fn escaped_quotes_and_line_breaks_keep_their_fields_after_a_measurement() {
    for comma in *b",;\t|" {
        let last = b"\"top \"\"left\"\"\r\nbottom\"";
        let parts = [b"1".as_slice(), b"6\"", last, b"end"];
        let mut row = parts.join(&comma);
        let got: Vec<_> = fields(&row, comma).with_width(parts.len()).collect();
        assert_eq!(got, parts);
        row.push(b'\n');
        for at in 0..row.len() {
            let mut record = Record::default();
            assert_eq!(record.end(&row[..at], false), None);
            assert_eq!(record.end(&row[at..], false), Some(row.len() - at));
            assert_eq!(record.breaks, 1);
        }
    }
}

#[test]
fn fields_are_split_as_byte_by_byte() {
    let slow = |line: &[u8], comma: u8| {
        let (mut all, mut quoted) = (vec![Vec::new()], false);
        for &b in line {
            quoted ^= b == b'"';
            match !quoted && b == comma {
                true => all.push(Vec::new()),
                false => all.last_mut().unwrap().push(b),
            }
        }
        all
    };
    let mut x = 5u64;
    for n in 0..20_000 {
        let line: Vec<u8> = (0..n % 41)
            .map(|_| {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
                b",,\"a\0\x01-\x80\xac+\xff\""[(x >> 40) as usize % 12]
            })
            .collect();
        for comma in [b',', 0] {
            let fast: Vec<_> = fields(&line, comma).map(<[u8]>::to_vec).collect();
            assert_eq!(fast, slow(&line, comma), "{line:?}");
            // Fitting a known width must leave every matching row intact.
            let (parts, count) = fields(&line, comma).counted(fast.len());
            assert_eq!(count, fast.len());
            assert!(parts.eq(fast.iter().map(Vec::as_slice)));
        }
    }
}

#[test]
fn hashes_that_were_sorted_before_pair_the_same() {
    let mut x = 3u64;
    let mut list = |n: usize| -> Vec<u64> {
        let next = |_| {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
            (((x >> 33) % 16) << 60) | ((x >> 40) % 3)
        };
        (0..n).map(next).collect()
    };
    for n in 0..2000 {
        let (head, tail) = (list(n % 4), list(n % 3));
        let side = |middle: Vec<u64>| [head.clone(), middle, tail.clone()].concat();
        let (a, b) = (side(list(n % 17)), side(list(n % 13)));
        let sort = |x: Range<usize>, y: Range<usize>| {
            let mut all: Vec<_> = x.map(|i| (a[i], false, i)).collect();
            all.extend(y.map(|j| (b[j], true, j)));
            all.sort_unstable();
            all
        };
        let plain = align(&a, &b, sort, |lines| 64 * lines + 4096);
        let seen = Hashed::all(&a, &b, 0..a.len(), 0..b.len());
        assert_eq!(pairs(&a, &b), plain);
        assert_eq!(pairs_of(&a, &b, seen), plain);
    }
}

/// What is said about rows whose lines are not counted.
fn printed(
    (old, new): (&[u8], &[u8]),
    tally: Tally,
    form: &Form,
    width: usize,
    pick: &Pick,
) -> String {
    let mut whole = Tally::default();
    let mut kept = Kept::default();
    whole.join(tally, pick, &mut kept).unwrap();
    let again = Again {
        limits: (1, 1 << 20),
        open: &|| Ok((Mem::new(old, blocks), Mem::new(new, blocks))),
        cost: &|_| 0,
        breaks: &|_, places| Ok(vec![0; places.len()]),
        most: 0,
    };
    let limit = pick.most;
    let told = report::tests::told(limit, width, |report| {
        print(report, &again, (whole, kept), form).unwrap()
    });
    told.2
}

#[test]
fn late_columns_keep_their_number_and_count_once() {
    let row = |a: &str, b: &str| format!("k{},{a},{b}\n", ",0".repeat(5000));
    let mut names = vec!["x"; 5003];
    names[5001] = "right";
    let text = |a, b| format!("{}\n{}", names.join(","), row(a, b)).into_bytes();
    let (was, now) = (text("1", "2"), text("3", "4"));
    let form = Form::read(&was, &now, &[]);
    let start = names.join(",").len() + 1;
    let one = DiffOptions {
        limit: Some(1),
        ..DiffOptions::default()
    };
    let pick = Pick::new(&one, None);
    let mut tally = Tally::default();
    for _ in 0..2 {
        let row = Row {
            old: start as u64..was.len() as u64,
            new: start as u64..now.len() as u64,
            was: &was[start..],
            now: &now[start..],
        };
        tally.take(row, &form, &pick)
    }
    let out = printed((&was, &now), tally, &form, 63, &pick);
    assert_eq!(
        out,
        "    byte  @@   x  x  x  x  x  x  x  x  x  ...  right  x\n\
         \x20 10,010  ->   k  0  0  0  0  0  0  0  0  ...  1->3   2->4\n\
         \x20 changed in: later columns (2)\n\
         \x20 change 1 of 2. Next: --changes 2\n\
         \x20 4,992 columns left out: --full\n"
    );
}

#[test]
fn different_values_never_read_the_same() {
    let long = "é".repeat(100);
    let (a, b) = (format!("{long}one"), format!("{long}two"));
    for (a, b) in [
        (a.as_bytes(), b.as_bytes()),
        (b"n\xe9e", b"n\xe8e"),
        (b"n\xe9e", b"n\\xe9e"),
        (b"\xc3\xa9", b"\xc3\xa8"),
    ] {
        let (x, y) = differing(a, b, VALUE);
        assert_ne!(x, y);
        assert_eq!((y, x), differing(b, a, VALUE));
    }
    let (x, y) = differing(a.as_bytes(), b.as_bytes(), VALUE);
    assert_eq!((&*x, &*y), ("…ééééééééone", "…éééééééétwo"));
    assert_eq!(show(b"n\xe9e", 9), "n\\xe9e");
    assert_eq!(
        show("a\u{202e}b\u{2066}".as_bytes(), 9),
        "a\\u{202e}b\\u{2066}"
    );
    assert_eq!(show("a\u{200b}\tb".as_bytes(), 9), "a\\u{200b}\\tb");
    assert_eq!(
        changed(b"a", b"a ", VALUE),
        (Cell::Changed("\"a\"".into(), "\"a \"".into()), false)
    );
    assert_eq!(show("éé".as_bytes(), 1), "é…");
}

#[test]
fn first_lines_tell_the_columns() {
    let form = |old: &str, new: &str| {
        let form = Form::read(old.as_bytes(), new.as_bytes(), &[]);
        let names = (form.names.0.len(), form.names.1.len());
        (names, form.counts, form.whole)
    };
    let named = "id,name\n1,a\n";
    assert_eq!(form(named, named), ((2, 2), (2, 2), false));
    // The same first line, though only one version shows that it holds names.
    assert_eq!(form("id,name\nx,a\n", named), ((2, 2), (2, 2), false));
    assert_eq!(form("ab,name\nx,a\n", named), ((0, 0), (2, 2), false));
    assert_eq!(form("1,2\n", "1,2,3\n"), ((0, 0), (2, 3), true));
    assert_eq!(form("1;2\n", "1,2\n"), ((0, 0), (1, 2), true));
    assert_eq!(form("", named), ((0, 0), (2, 2), false));
    assert_eq!(form("one\n", "two\n"), ((0, 0), (0, 0), true));
    let json = "{\"a\":1,\"b\":2}\n";
    assert!(form(json, json).2);
}

#[test]
fn tables_are_recognised() {
    assert_eq!(
        sniff(b"id,amount,rate\n1,5,0.5\n"),
        (
            Some(b','),
            vec![b"id".to_vec(), b"amount".to_vec(), b"rate".to_vec()]
        )
    );
    // Without a row of another kind below it, a first line may as well be a row.
    assert_eq!(sniff(b"id,amount,rate\n"), (Some(b','), vec![]));
    assert_eq!(sniff(b"ann,lee,york\nbob,ray,rome\n"), (Some(b','), vec![]));
    assert_eq!(sniff(b"id,amount\n1,2,3\n"), (Some(b','), vec![]));
    assert_eq!(sniff(b"1,2.5,x\n"), (Some(b','), vec![]));
    assert_eq!(sniff(b""), (None, vec![]));
    assert_eq!(sniff(b"a\tb,c\td\r\n").0, Some(b'\t'));
    assert_eq!(sniff(b"\"a,b\";c\n").0, Some(b';'));
    assert_eq!(sniff(b"plain words\n"), (None, vec![]));
    let got: Vec<_> = fields(b"1,\"x,y\",,z", b',').collect();
    assert_eq!(got, [&b"1"[..], b"\"x,y\"", b"", b"z"]);
    assert_eq!(group(0), "0");
    assert_eq!(group(999), "999");
    assert_eq!(group(1000), "1,000");
    assert_eq!(group(1234567), "1,234,567");
}
