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
            let pairs = join(rows, &mut twice, 4096).unwrap();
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
