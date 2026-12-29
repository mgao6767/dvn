use super::*;

#[test]
fn single_edits_are_reported_as_single_rows() {
    let rows = table(400);
    let old = rows.concat();
    for at in [0, 1, 199, 398, 399] {
        let mut edit = rows.clone();
        edit.insert(at, b"9999,inserted,1\n".to_vec());
        let found = both(&old, &edit.concat());
        assert_eq!(found.len(), 1, "insert at {at}");
        assert!(found[0].0.is_empty());

        let mut edit = rows.clone();
        edit.remove(at);
        let found = both(&old, &edit.concat());
        assert_eq!(found.len(), 1, "remove at {at}");
        assert!(found[0].1.is_empty());

        let mut edit = rows.clone();
        edit[at] = format!("{at},name,changed\n").into_bytes();
        let found = both(&old, &edit.concat());
        assert_eq!(found.len(), 1, "change at {at}");
        assert!(!found[0].0.is_empty() && !found[0].1.is_empty());
    }
}

#[test]
fn every_row_changed_is_paired_row_by_row() {
    let rows = table(3000);
    let wider: Vec<_> = rows
        .iter()
        .map(|r| [&r[..r.len() - 1], b",extra\n"].concat())
        .collect();
    let found = both(&rows.concat(), &wider.concat());
    assert_eq!(found.len(), 3000);
    assert!(found.iter().all(|(x, y)| !x.is_empty() && !y.is_empty()));
    // A row inserted among them does not unsettle the rows after it.
    let mut more = wider.clone();
    more.insert(1500, b"777777,new,1,extra\n".to_vec());
    let found = both(&rows.concat(), &more.concat());
    assert_eq!(found.len(), 3001);
    assert_eq!(found.iter().filter(|(x, _)| x.is_empty()).count(), 1);
}

#[test]
fn ends_of_files_and_of_lines() {
    for (old, new, rows) in [
        (&b""[..], &b"a\n"[..], 1),
        (b"a\n", b"", 1),
        (b"a\n", b"a", 1),
        (b"a", b"a\n", 1),
        (b"a\nb", b"a\nb\nc", 2),
        (b"a\r\nb\r\n", b"a\nb\n", 2),
        (b"a\n\n\nb\n", b"a\n\nb\n", 1),
        (b"x\n", b"y\n", 2),
        (b"1,x\n", b"1,y\n", 1),
        (b"same\n", b"same\n", 0),
        (b"", b"", 0),
    ] {
        assert_eq!(both(old, new).len(), rows, "{old:?} to {new:?}");
    }
}

#[test]
fn repeated_lines_and_long_lines() {
    // No line is unique, so only the order of the lines can align them.
    let old: Vec<u8> = (0..500)
        .flat_map(|i| if i % 3 == 0 { &b"0\n"[..] } else { b"1\n" })
        .copied()
        .collect();
    let mut new = old.clone();
    new.splice(300..300, *b"2\n");
    both(&old, &new);
    // A line longer than the largest window is not a row.
    let long = [vec![b'x'; 3000], b"\n".to_vec()].concat();
    assert!(compare(&long, b"y\n", content_cut, &SMALL, false).is_none());
    assert!(compare(b"a\0b\n", b"a\n", content_cut, &SMALL, false).is_none());
    // Lines longer than the first window make it grow.
    let wide: Vec<Vec<u8>> = (0..40)
        .map(|i| format!("{i},{}\n", "w".repeat(150)).into_bytes())
        .collect();
    let mut edit = wide.clone();
    edit[20] = format!("20,{}\n", "v".repeat(150)).into_bytes();
    assert_eq!(both(&wide.concat(), &edit.concat()).len(), 1);
}

#[test]
fn generated_edits_keep_the_contract() {
    let mut x = 7u32;
    let mut next = |below: usize| {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        (x >> 8) as usize % below
    };
    for round in 0..300 {
        let rows = table(1 + next(600));
        let mut edit = rows.clone();
        let edits = 1 + next(12);
        for _ in 0..edits {
            let at = next(edit.len().max(1)).min(edit.len().saturating_sub(1));
            match next(7) {
                0 => edit.insert(
                    at,
                    format!("{},added,{}\n", next(5000), next(9)).into_bytes(),
                ),
                1 if edit.len() > 1 => drop(edit.remove(at)),
                2 if !edit.is_empty() => {
                    edit[at] = format!("{at},other,{}\n", next(99)).into_bytes()
                }
                3 if !edit.is_empty() => edit.insert(at, edit[at].clone()),
                4 if edit.len() > 2 => {
                    let to = next(edit.len());
                    edit.swap(at, to)
                }
                // A block of rows moves, or a block of new ones comes in.
                5 if edit.len() > 40 => {
                    let from = next(edit.len() - 30);
                    let block: Vec<_> = edit.drain(from..from + 30).collect();
                    let to = next(edit.len());
                    edit.splice(to..to, block);
                }
                6 => {
                    let block: Vec<_> = (0..next(200))
                        .map(|i| format!("b{i},{}\n", next(9)).into_bytes())
                        .collect();
                    edit.splice(at..at, block);
                }
                _ => {}
            }
        }
        let (mut old, mut new) = (rows.concat(), edit.concat());
        if round % 9 == 0 {
            new.pop();
        }
        if round % 11 == 0 {
            old.pop();
        }
        both(&old, &new);
    }
    // Rows longer than the pieces, changed in two places with equal pieces between.
    for round in 0..150 {
        let rows: Vec<Vec<u8>> = (0..1 + next(60))
            .map(|i| {
                let mut row = i.to_string().into_bytes();
                for field in 0..3 + next(6) {
                    let width = 20 + next(60);
                    let value = mix(&[i as u8, field as u8, round as u8]);
                    row.extend(format!(",{value:0>width$}").bytes());
                }
                row.push(b'\n');
                row
            })
            .collect();
        let mut edit = rows.clone();
        for _ in 0..1 + next(6) {
            let at = next(edit.len());
            let last = edit[at].len() - 1;
            match next(6) {
                0..4 => {
                    for place in [next(last), next(last)] {
                        if edit[at][place] != b',' {
                            edit[at][place] = b'x'
                        }
                    }
                }
                4 => {
                    let mut row = edit[at].clone();
                    row[next(last)] = b'y';
                    edit.insert(next(edit.len()), row)
                }
                _ if edit.len() > 1 => drop(edit.remove(at)),
                _ => {}
            }
        }
        let (old, mut new) = (rows.concat(), edit.concat());
        if round % 7 == 0 {
            new.pop();
        }
        both(&old, &new);
    }
    // Both routes were taken: ranges on their own, and ranges widened beforehand.
    let routes = ROUTES.get();
    assert!(routes[0] > 1000 && routes[1] > 300, "{routes:?}");
}

#[test]
fn long_ranges_are_cut_where_the_versions_agree() {
    let rows = table(2000);
    let old = rows.concat();
    let whole = |size: usize| Around {
        floor: None,
        ceiling: None,
        size: size as u64,
    };
    let places = |new: &[u8]| {
        let (mut a, mut b) = (Mem::new(&old, content_cut), Mem::new(new, content_cut));
        let span = (0..old.len() as u64, 0..new.len() as u64);
        let job = (span, whole(old.len()));
        let jobs = cuts(&mut a, &mut b, job, Some(b','), &SMALL);
        let parts: Vec<Span> = jobs.into_iter().map(|job| job.0).collect();
        for (x, y) in &parts[1..] {
            assert_eq!(old[x.start as usize - 1], b'\n');
            assert_eq!(new[y.start as usize - 1], b'\n');
        }
        parts
    };
    // A few edits leave most cuts where equal lines are.
    let mut edit = rows.clone();
    edit.insert(700, b"9999,inserted,1\n".to_vec());
    edit.remove(1200);
    let new = edit.concat();
    let parts = places(&new);
    assert!(parts.len() > 20, "{}", parts.len());
    for (x, y) in &parts[1..] {
        let (at, to) = (x.start as usize, y.start as usize);
        assert_eq!(old[at..at + 20], new[to..to + 20]);
    }
    assert_eq!(
        compare(&old, &new, content_cut, &SMALL, true)
            .unwrap()
            .len(),
        2
    );
    // Every row changed: the first fields still tell where a row went.
    let wider: Vec<_> = rows
        .iter()
        .map(|r| [&r[..r.len() - 1], b",extra\n"].concat())
        .collect();
    let new = wider.concat();
    assert!(places(&new).len() > 20);
    assert_eq!(
        compare(&old, &new, content_cut, &SMALL, true)
            .unwrap()
            .len(),
        2000
    );
    // So do the columns that stayed the same where first fields repeat.
    let row = |n: usize, factor: usize| {
        let price = (n * 31 % 977) * factor;
        format!("{},{},{price}\n", n / 50, n * 37 % 1009).into_bytes()
    };
    let old: Vec<_> = (0..2000).map(|n| row(n, 1)).collect();
    let mut now: Vec<_> = (0..2000).map(|n| row(n, 3)).collect();
    now.remove(1200);
    now.insert(700, b"77,5000,1\n".to_vec());
    let (old, new) = (old.concat(), now.concat());
    let (mut a, mut b) = (Mem::new(&old, content_cut), Mem::new(&new, content_cut));
    let span = (0..old.len() as u64, 0..new.len() as u64);
    let job = (span, whole(old.len()));
    let jobs = cuts(&mut a, &mut b, job, Some(b','), &SMALL);
    let parts: Vec<Span> = jobs.into_iter().map(|job| job.0).collect();
    assert!(parts.len() > 20, "{}", parts.len());
    for (x, y) in &parts[1..] {
        let day = |text: &[u8], at: u64| {
            let line = text[at as usize..].split(|&b| b == b'\n').next().unwrap();
            line.split(|&b| b == b',').nth(1).unwrap().to_vec()
        };
        assert_eq!(day(&old, x.start), day(&new, y.start));
    }
    // Lines that are all alike give no place to cut.
    let same = b"0\n".repeat(3000);
    let (mut a, mut b) = (Mem::new(&same, blocks), Mem::new(&same[2..], blocks));
    let span = (0..same.len() as u64, 0..same.len() as u64 - 2);
    let job = (span, whole(same.len()));
    assert_eq!(cuts(&mut a, &mut b, job, None, &SMALL).len(), 1);
}

#[test]
fn ranges_are_widened_to_lines_and_joined() {
    let text = b"aaaa\nbbbb\ncccc\ndddd\neeee\n";
    let mut old = Mem::new(text, blocks);
    let settle = |old: &mut Mem, ranges: &[Span]| {
        settle(old, ranges, text.len() as u64, &SMALL)
            .unwrap()
            .unwrap()
    };
    // Within one line.
    assert_eq!(settle(&mut old, &[(6..8, 6..9)]), [(5..10, 5..11)]);
    // At the start and at the end of the file.
    assert_eq!(
        settle(&mut old, &[(0..1, 0..1), (24..25, 24..24)]),
        [(0..5, 0..5), (20..25, 20..24)]
    );
    // Two ranges in one line become one. Two in lines apart stay apart.
    assert_eq!(
        settle(&mut old, &[(6..7, 6..7), (8..9, 8..10)]),
        [(5..10, 5..11)]
    );
    assert_eq!(
        settle(&mut old, &[(6..7, 6..7), (16..17, 16..18)]),
        [(5..10, 5..10), (15..20, 15..21)]
    );
    // Ranges that touch are joined as well: nothing is lost by it.
    assert_eq!(
        settle(&mut old, &[(6..7, 6..7), (11..12, 11..13)]),
        [(5..15, 5..16)]
    );
    // Nothing of the old version in the range.
    assert_eq!(settle(&mut old, &[(10..10, 10..14)]), [(10..15, 10..19)]);
}
