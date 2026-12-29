use super::*;
use crate::rows::mix;

fn random(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state >> 20
}

/// Firms with a few rows each, a day, two amounts and two kinds.
fn panel(rows: usize) -> Vec<Vec<u64>> {
    let mut s = 7;
    (0..rows)
        .map(|n| {
            let mut next = |below: u64| random(&mut s) % below;
            vec![
                n as u64 / 40,
                next(5000),
                next(1 << 30),
                next(3000),
                next(4),
                next(2),
            ]
        })
        .collect()
}

fn fields(rows: &[Vec<u64>]) -> Fields {
    let mut out = Fields::default();
    for row in rows {
        out.push(row.iter().map(|v| mix(&v.to_le_bytes())))
    }
    out
}

/// Rows by their number in the old version, with some columns changed in all of them.
fn changed(
    rows: &[Vec<u64>],
    keep: impl Fn(usize) -> bool,
    columns: &[usize],
) -> (Vec<usize>, Vec<Vec<u64>>) {
    let kept: Vec<usize> = (0..rows.len()).filter(|&n| keep(n)).collect();
    let new = kept.iter().map(|&n| {
        let mut row = rows[n].clone();
        columns
            .iter()
            .for_each(|&c| row[c] = row[c] * 7 + 1_000_003);
        row
    });
    let new = new.collect();
    (kept, new)
}

#[test]
fn rows_are_paired_by_the_columns_that_stayed() {
    let old = panel(600);
    type Keep = fn(usize) -> bool;
    let keeps: [Keep; 4] = [
        |_| true,
        |n| n % 97 != 5,
        |n| n * n % 10 < 4,
        |n| !(100..300).contains(&n),
    ];
    for keep in keeps {
        // One column, two of them, and all but the firm and the day.
        for columns in [&[2][..], &[3, 5], &[2, 3, 4, 5]] {
            let (kept, new) = changed(&old, keep, columns);
            let found = partners(&fields(&old), &fields(&new), &mut Known::new(&[]));
            let right = found.iter().filter(|p| kept[p.new] == p.old).count();
            assert_eq!(right, found.len(), "{columns:?}");
            assert!(right * 100 >= kept.len() * 98, "{columns:?}: {right}");
        }
    }
    // Rows that have nothing to do with each other have no sure partner.
    let mut other = panel(1200).split_off(600);
    other.iter_mut().for_each(|row| row[0] += 1000);
    let found = partners(&fields(&old), &fields(&other), &mut Known::new(&[]));
    assert!(found.iter().all(|p| !p.sure), "{}", found.len());
}

#[test]
fn few_rows_are_paired_in_the_best_way() {
    let rows = |all: &[[u64; 4]]| fields(&all.iter().map(|r| r.to_vec()).collect::<Vec<_>>());
    let found = |a: &[[u64; 4]], b: &[[u64; 4]]| -> Vec<(usize, usize)> {
        partners(&rows(a), &rows(b), &mut Known::new(&[]))
            .iter()
            .map(|p| (p.old, p.new))
            .collect()
    };
    // The first row went and the second one changed.
    assert_eq!(
        found(&[[1, 5, 6, 7], [1, 8, 9, 3]], &[[1, 8, 9, 4]]),
        [(1, 0)]
    );
    // The same, and another row came.
    let new = [[1, 8, 9, 4], [1, 2, 2, 2]];
    assert_eq!(found(&[[1, 5, 6, 7], [1, 8, 9, 3]], &new), [(1, 0)]);
    assert_eq!(found(&[[1, 5, 6, 7]], &[[2, 5, 0, 0]]), []);
}

#[test]
fn cuts_are_found_however_far_rows_moved() {
    let old = panel(100_000);
    let keeps: [&dyn Fn(usize) -> bool; 3] = [
        &|n| n >= 45_000,
        &|n| !(20_000..70_000).contains(&n) && n % 1000 != 1,
        &|n| n * n % 10 < 4,
    ];
    for keep in keeps {
        for columns in [&[][..], &[2], &[2, 5]] {
            let (kept, new) = changed(&old, keep, columns);
            let ranges = (0..old.len() as u64, 0..new.len() as u64);
            let steps = Steps {
                jump: 2000,
                stride: 5000,
            };
            let mut each = Vec::new();
            // The same whether the rows are noted at once or in pieces.
            for piece in [100_000, 7_001] {
                let note = |ask: &Ask, rows: &[Vec<u64>]| {
                    let mut all = Notes::new(ask);
                    for (n, piece_of) in rows.chunks(piece).enumerate() {
                        let mut notes = Notes::new(ask);
                        for (k, row) in piece_of.iter().enumerate() {
                            let row: Vec<_> = row.iter().map(|v| mix(&v.to_le_bytes())).collect();
                            notes.take(ask, (n * piece + k) as u64, &row)
                        }
                        all.join(notes)
                    }
                    all
                };
                let pass = |ask: &Ask| Ok((note(ask, &old), note(ask, &new)));
                each.push(cuts((&ranges.0, &ranges.1), 6, steps, pass).unwrap());
            }
            assert_eq!(each[0], each[1]);
            let found = &each[0];
            let (found, _) = found;
            assert!(found.len() >= 6, "{columns:?}: {}", found.len());
            assert!(found.iter().all(|&(a, b)| kept[b as usize] as u64 == a));
            // No part holds rows on both sides of a block that went.
            for (x, y) in parts(ranges.clone(), found.clone()) {
                let gone = (x.end - x.start) as i64 - (y.end - y.start) as i64;
                assert!(gone < 10_000 || y.end - y.start < 200, "{x:?} {y:?}");
            }
        }
    }
}
