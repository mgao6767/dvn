use super::*;

/// All ordered subsets of four keys, including the empty table.
fn orders(prefix: &mut Vec<u64>, out: &mut Vec<Vec<u64>>) {
    out.push(prefix.clone());
    for key in 0..4 {
        if !prefix.contains(&key) {
            prefix.push(key);
            orders(prefix, out);
            prefix.pop();
        }
    }
}

/// Compare the sorted merge with direct lookups. Even keys change
/// values and odd keys stay the same, wherever the rows end up.
#[test]
fn positions_and_changes_agree_with_direct_key_lookups() {
    let mut cases = Vec::new();
    orders(&mut Vec::new(), &mut cases);
    assert_eq!(cases.len(), 65);
    for old in &cases {
        for new in &cases {
            let mut rows = Runs::new(4096);
            for (second, keys) in [(false, old), (true, new)] {
                for (at, &key) in keys.iter().enumerate() {
                    rows.push(Row {
                        key: [key, 0],
                        new: second,
                        at: at as u32,
                        values: [key, u64::from(second && key % 2 == 0)],
                    })
                    .unwrap();
                }
            }
            let mut twice = [Twice::default(), Twice::default()];
            let pick = Pick::new(
                &crate::DiffOptions {
                    limit: Some(u64::MAX),
                    ..Default::default()
                },
                None,
            );
            let mut pairs = Positions::new(4096, old.len() as u64, &pick);
            join(rows, &mut twice, |pair| pairs.record(pair)).unwrap();
            assert!(!twice.iter().any(Twice::found));
            let mut result = Vec::new();
            pairs
                .sorted(new.len() as u32, |row| {
                    result.push(row);
                    Ok(())
                })
                .unwrap();
            let mut expected = Vec::new();
            for (at, key) in new.iter().enumerate() {
                let was = old.iter().position(|k| k == key);
                expected.push(Position {
                    old: was.map_or(NONE, |n| n as u32),
                    new: at as u32,
                    changed: was.is_some() && key % 2 == 0,
                });
            }
            for (at, key) in old.iter().enumerate() {
                if !new.contains(key) {
                    expected.push(Position {
                        old: at as u32,
                        new: NONE,
                        changed: false,
                    });
                }
            }
            assert_eq!(result, expected);
        }
    }
}

#[test]
fn a_summary_sorts_only_shared_rows_and_reconstructs_gaps() {
    let pick = Pick::new(
        &crate::DiffOptions {
            limit: Some(0),
            ..Default::default()
        },
        None,
    );
    let mut pairs = Positions::new(64, 3, &pick);
    for (old, new) in [(2, 0), (NONE, 1), (1, NONE), (0, 2)] {
        pairs
            .record(Position {
                old,
                new,
                changed: false,
            })
            .unwrap();
    }
    let mut result = Vec::new();
    let removed = pairs
        .sorted(4, |p| {
            result.push((p.old, p.new));
            Ok(())
        })
        .unwrap()
        .unwrap();
    assert_eq!(result, [(2, 0), (NONE, 1), (0, 2), (NONE, 3)]);
    let mut tally = Tally::new(0, &pick);
    let mut kept = Kept::default();
    removed.append(&mut tally, &mut kept).unwrap();
    assert_eq!(tally.removed, 1);
    assert_eq!(kept.after(), 1);
}

#[test]
fn a_short_listing_counts_all_removals_but_keeps_only_the_requested_rows() {
    use super::super::Mark;
    for (start, limit, only, expected, matching, after) in [
        (1, 2, None, vec![(1, 0), (2, 2)], 7, 5),
        (3, 2, Some(Mark::Removed), vec![(3, 5), (4, 7)], 7, 3),
        (3, 0, Some(Mark::Removed), vec![], 7, 5),
        (3, 1, Some(Mark::Changed), vec![], 0, 0),
        (8, 9, None, vec![], 7, 0),
    ] {
        let pick = Pick::new(
            &crate::DiffOptions {
                limit: Some(limit),
                only,
                changes: Some((start, 9)),
                ..Default::default()
            },
            None,
        );
        let mut pairs = Positions::new(256, 14, &pick);
        for old in [12, 7, 13, 5, 2, 9, 0] {
            pairs
                .record(Position {
                    old,
                    new: NONE,
                    changed: false,
                })
                .unwrap();
        }
        let removed = pairs
            .sorted(0, |_| panic!("unpaired row in sort"))
            .unwrap()
            .unwrap();
        let mut tally = Tally::new(0, &pick);
        let mut kept = Kept::default();
        removed.append(&mut tally, &mut kept).unwrap();
        assert_eq!(
            (tally.removed, kept.matching, kept.after()),
            (7, matching, after)
        );
        let rows = kept.list.read().unwrap().next(10).unwrap();
        assert_eq!(
            rows.iter()
                .map(|entry| (entry.n, entry.old.start))
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[test]
fn merge_runs_across_several_passes_and_stop_on_failure() {
    let mut rows = Runs::new(2 * size_of::<Position>());
    for x in (0..2501).rev() {
        rows.push(Position {
            new: x,
            old: x + 7,
            changed: x % 2 == 0,
        })
        .unwrap();
    }
    let mut count = 0;
    let result = rows.sorted(|pos| {
        assert_eq!(
            pos,
            Position {
                new: count,
                old: count + 7,
                changed: count % 2 == 0
            }
        );
        count += 1;
        if count == 2500 {
            return Err(crate::watch::cancelled());
        }
        Ok(())
    });
    assert_eq!(result.unwrap_err().name, "cancelled");
    assert_eq!(count, 2500);
}
