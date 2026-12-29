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
            let mut pairs = Runs::new(4096);
            join(rows, &mut twice, |pair| pairs.push(pair)).unwrap();
            assert!(!twice.iter().any(Twice::found));
            let mut result = Vec::new();
            pairs
                .sorted(|row| {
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
fn a_summary_sorts_only_shared_rows_unless_the_start_depends_on_order() {
    use crate::{DiffOptions, list::Pick};
    for (from, limit, retained) in [(1, 0, 2), (2, 0, 4), (1, 1, 4)] {
        let opts = DiffOptions {
            limit: Some(limit),
            changes: Some((from, 8)),
            ..Default::default()
        };
        let pick = Pick::new(&opts, None);
        let mut tally = Tally::new(0, &pick);
        let mut pairs = Runs::new(64);
        for (old, new) in [(2, 0), (NONE, 1), (1, NONE), (0, 2)] {
            pairs
                .record(
                    Position {
                        old,
                        new,
                        changed: false,
                    },
                    &mut tally,
                )
                .unwrap();
        }
        let mut stored = Vec::new();
        pairs
            .sorted(|p| {
                stored.push((p.old, p.new));
                Ok(())
            })
            .unwrap();
        assert_eq!(stored.len(), retained);
        if retained == 2 {
            assert_eq!(stored, [(2, 0), (0, 2)]);
            assert_eq!((tally.added, tally.removed), (1, 1));
            let mut kept = Kept::default();
            kept.join(tally.found, &pick, 0, 0).unwrap();
            assert_eq!(kept.after(), 2);
        } else {
            assert_eq!(tally.rows(), 0);
        }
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
