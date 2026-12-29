use super::*;
use crate::format::{Id, id};
use crate::table::{
    lookup::{Blocks, Field, Key},
    parquet_table::single,
};
use std::sync::atomic::{AtomicUsize, Ordering};

/// A piece can be shared by all columns or stop at each column boundary.
#[derive(Clone, Copy)]
enum Cut {
    Whole,
    Columns,
}

/// Reading the manifest is free. Count requests for the bytes themselves.
struct Pieces<'a> {
    bytes: &'a [u8],
    chunks: &'a [Range<u64>],
    reads: &'a AtomicUsize,
    cut: Cut,
}

impl Pieces<'_> {
    fn bounds(&self, at: u64) -> Range<u64> {
        if let Cut::Whole = self.cut {
            return 0..self.bytes.len() as u64;
        }
        let chunk = self.chunks.iter().find(|r| r.contains(&at)).unwrap();
        let start = at - (at - chunk.start) % 13;
        start..(start + 13).min(chunk.end)
    }
}

impl Text for Pieces<'_> {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        let stop = self.bounds(at).end.min(end);
        Ok(&self.bytes[at as usize..stop as usize])
    }
    fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        unreachable!()
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        let range = self.bounds(at);
        let bytes = &self.bytes[range.start as usize..range.end as usize];
        (id(b'B', bytes), at - range.start, range.end - at)
    }
}

fn search(
    blocks: &mut Blocks,
    bytes: &[u8],
    fields: &[&[u8]],
    reads: &AtomicUsize,
    cut: Cut,
) -> Result<Option<u64>> {
    let mut key = Key {
        fields: fields
            .iter()
            .enumerate()
            .map(|(i, s)| Field::new(i, s))
            .collect(),
        row: None,
    };
    with(bytes, |footer| {
        let mut chunks = Vec::new();
        for group in 0..footer.groups.len() {
            for column in 0..footer.columns.len() {
                chunks.push(footer.chunk(group, column).at.clone());
            }
        }
        let open = |_| {
            Ok(Pieces {
                bytes,
                chunks: &chunks,
                reads,
                cut,
            })
        };
        single(footer, &open, (1, 1 << 25), &mut |rows| {
            rows.locate(&mut key, blocks)
        })
    })
    .unwrap()?;
    Ok(key.row)
}

#[test]
fn a_moved_group_keeps_its_relative_row_and_every_copy_counts() {
    let mut blocks = Blocks::new(1 << 16);
    let reads = AtomicUsize::new(0);
    let mut find = |years: &[i32], value| {
        let cols = [
            column("id", Data::Short(vec![Some(7); years.len()])),
            column(
                "year",
                Data::Short(years.iter().copied().map(Some).collect()),
            ),
            column("value", Data::Short(vec![Some(value); years.len()])),
        ];
        let bytes = file(&cols, &[2, 2], true);
        search(&mut blocks, &bytes, &[b"7", b"2020"], &reads, Cut::Columns)
    };
    assert_eq!(find(&[2019, 2020, 2017, 2018], 1).unwrap(), Some(1));
    assert!(reads.swap(0, Ordering::Relaxed) > 0);
    assert_eq!(find(&[2017, 2018, 2019, 2020], 2).unwrap(), Some(3));
    let error = find(&[2019, 2020, 2019, 2020], 3).unwrap_err();
    assert_eq!(error.name, "duplicate-key");
    assert_eq!(find(&[2019, 2020, 2017, 2018], 4).unwrap(), Some(1));
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    assert_eq!(find(&[2019, 2021, 2017, 2018], 5).unwrap(), None);
    assert!(reads.load(Ordering::Relaxed) > 0);
}

#[test]
fn an_absent_first_field_stays_absent_when_only_the_year_changes() {
    let mut blocks = Blocks::new(1 << 16);
    let reads = AtomicUsize::new(0);
    let mut find = |ids, year| {
        let cols = [
            column("id", Data::Short(ids)),
            column("year", Data::Short(vec![Some(year); 2])),
        ];
        let bytes = file(&cols, &[2], true);
        search(&mut blocks, &bytes, &[b"7", b"2020"], &reads, Cut::Columns)
    };
    let absent = vec![None, Some(8)];
    assert_eq!(find(absent.clone(), 2019).unwrap(), None);
    assert!(reads.swap(0, Ordering::Relaxed) > 0);
    assert_eq!(find(absent, 2020).unwrap(), None);
    assert_eq!(reads.load(Ordering::Relaxed), 0);

    // An absence established by both columns cannot survive a new year.
    let present = vec![None, Some(7)];
    assert_eq!(find(present.clone(), 2019).unwrap(), None);
    assert_eq!(find(present, 2020).unwrap(), Some(1));
    let twice = vec![Some(7); 2];
    assert_eq!(find(twice, 2020).unwrap_err().name, "duplicate-key");
}

#[test]
fn a_miss_by_firm_and_year_survives_a_new_venue() {
    let reads = AtomicUsize::new(0);
    let mut blocks = Blocks::new(1 << 16);
    let mut find = |years: [i32; 4], venues: [i32; 4]| {
        let cols = [
            column("firm", Data::Short(vec![Some(7); 4])),
            column("year", Data::Short(years.map(Some).into())),
            column("venue", Data::Short(venues.map(Some).into())),
        ];
        let bytes = file(&cols, &[2, 2], true);
        search(
            &mut blocks,
            &bytes,
            &[b"7", b"2020", b"1"],
            &reads,
            Cut::Columns,
        )
    };
    assert_eq!(
        find([2018, 2019, 2020, 2020], [1, 2, 1, 2]).unwrap(),
        Some(2)
    );
    assert!(reads.swap(0, Ordering::Relaxed) > 0);
    // The matching group moved. Only the rejected group's last field changed.
    assert_eq!(
        find([2020, 2020, 2018, 2019], [1, 2, 4, 3]).unwrap(),
        Some(0)
    );
    assert_eq!(reads.swap(0, Ordering::Relaxed), 0);
    // The last field matters as soon as the second field matches.
    assert_eq!(
        find([2020, 2020, 2018, 2020], [1, 2, 4, 3]).unwrap(),
        Some(0)
    );
    let error = find([2020, 2020, 2018, 2020], [1, 2, 4, 1]).unwrap_err();
    assert_eq!(error.name, "duplicate-key");
}

#[test]
fn a_later_window_cannot_shorten_the_key_of_an_earlier_match() {
    let n = WINDOW as usize + 1;
    let reads = AtomicUsize::new(0);
    let mut blocks = Blocks::new(1 << 16);
    let mut find = |venue| {
        let mut years = vec![Some(2019); n];
        years[0] = Some(2020);
        let cols = [
            column("firm", Data::Short(vec![Some(7); n])),
            column("year", Data::Short(years)),
            column("venue", Data::Short(vec![Some(venue); n])),
        ];
        let bytes = file(&cols, &[n], false);
        search(
            &mut blocks,
            &bytes,
            &[b"7", b"2020", b"1"],
            &reads,
            Cut::Columns,
        )
    };
    assert_eq!(find(1).unwrap(), Some(0));
    assert_eq!(find(2).unwrap(), None);
    assert_eq!(find(1).unwrap(), Some(0));
}

#[test]
fn a_failed_prefix_is_retried_and_an_expired_one_is_read_again() {
    let reads = AtomicUsize::new(0);
    let mut blocks = Blocks::new(256);
    let mut find = |year: i32, damage| {
        let cols = [
            column("firm", Data::Short(vec![Some(7); 2])),
            column("year", Data::Short(vec![Some(year); 2])),
            column("venue", Data::Short(vec![Some(1), Some(2)])),
        ];
        let mut bytes = file(&cols, &[2], false);
        if damage {
            let page = with(&bytes, |f| f.chunk(0, 1).at.clone()).unwrap();
            bytes[page.start as usize..page.end as usize].fill(0xff);
        }
        search(
            &mut blocks,
            &bytes,
            &[b"7", b"2020", b"1"],
            &reads,
            Cut::Columns,
        )
    };
    for _ in 0..2 {
        assert!(
            find(2019, true)
                .unwrap_err()
                .to_string()
                .contains("cannot read year")
        );
    }
    assert_eq!(find(2019, false).unwrap(), None);
    assert!(reads.swap(0, Ordering::Relaxed) > 0);
    assert_eq!(find(2019, false).unwrap(), None);
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    // One entry fits. Failed insertions trigger reclamation between revisions.
    for year in 2016..2019 {
        assert_eq!(find(year, false).unwrap(), None);
    }
    reads.store(0, Ordering::Relaxed);
    assert_eq!(find(2019, false).unwrap(), None);
    assert!(reads.load(Ordering::Relaxed) > 0);
    assert_eq!(find(2020, false).unwrap(), Some(0));
}

#[test]
fn a_neighbouring_edit_leaves_both_key_columns_in_one_piece() {
    let mut blocks = Blocks::new(1 << 16);
    let reads = AtomicUsize::new(0);
    let mut find = |years: &[i32], value, groups: &[usize]| {
        let cols = [
            column("firm", Data::Short(vec![Some(7); years.len()])),
            column(
                "year",
                Data::Short(years.iter().copied().map(Some).collect()),
            ),
            column("amount", Data::Short(vec![Some(value); years.len()])),
        ];
        let bytes = file(&cols, groups, true);
        search(&mut blocks, &bytes, &[b"7", b"2020"], &reads, Cut::Whole)
    };
    assert_eq!(find(&[2018, 2019], 1, &[2]).unwrap(), None);
    assert!(reads.swap(0, Ordering::Relaxed) > 1);
    assert_eq!(find(&[2018, 2019], 2, &[2]).unwrap(), None);
    assert_eq!(reads.swap(0, Ordering::Relaxed), 1);
    assert_eq!(find(&[2018, 2020], 3, &[2]).unwrap(), Some(1));
    assert!(reads.swap(0, Ordering::Relaxed) > 1);
    assert_eq!(find(&[2018, 2020], 4, &[2]).unwrap(), Some(1));
    assert_eq!(reads.swap(0, Ordering::Relaxed), 1);
    assert_eq!(
        find(&[2018, 2019, 2018, 2020], 5, &[2, 2]).unwrap(),
        Some(3)
    );
    let twice = find(&[2018, 2020, 2018, 2020], 6, &[2, 2]).unwrap_err();
    assert_eq!(twice.name, "duplicate-key");
}

#[test]
fn one_piece_can_change_around_an_unchanged_first_column() {
    let mut blocks = Blocks::new(1 << 16);
    let reads = AtomicUsize::new(0);
    let mut find = |id, year| {
        let cols = [
            column("id", Data::Short(vec![None, Some(id)])),
            column("year", Data::Short(vec![None, Some(year)])),
        ];
        let bytes = file(&cols, &[2], true);
        search(&mut blocks, &bytes, &[b"7", b"2020"], &reads, Cut::Whole)
    };
    assert_eq!(find(8, 2019).unwrap(), None);
    assert!(reads.swap(0, Ordering::Relaxed) > 1);
    // Check the bytes once, then recognise the new piece by name.
    assert_eq!(find(8, 2020).unwrap(), None);
    assert_eq!(reads.swap(0, Ordering::Relaxed), 1);
    assert_eq!(find(8, 2020).unwrap(), None);
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    assert_eq!(find(7, 2019).unwrap(), None);
    assert_eq!(find(7, 2020).unwrap(), Some(1));
}

#[test]
fn a_match_in_an_earlier_window_still_depends_on_the_year() {
    let n = WINDOW as usize + 1;
    let reads = AtomicUsize::new(0);
    for cut in [Cut::Whole, Cut::Columns] {
        let mut blocks = Blocks::new(1 << 16);
        let mut find = |year| {
            let mut ids = vec![None; n];
            ids[0] = Some(7);
            let cols = [
                column("id", Data::Short(ids)),
                column("year", Data::Short(vec![Some(year); n])),
            ];
            let bytes = file(&cols, &[n], false);
            search(&mut blocks, &bytes, &[b"7", b"2020"], &reads, cut)
        };
        assert_eq!(find(2019).unwrap(), None);
        assert_eq!(find(2020).unwrap(), Some(0));
        assert_eq!(find(2021).unwrap(), None);
    }
}

#[test]
fn the_same_encoded_match_counts_in_every_group() {
    let reads = AtomicUsize::new(0);
    let mut blocks = Blocks::new(1 << 16);
    let mut find = |ids, groups: &[usize]| {
        let cols = [column("id", Data::Short(ids))];
        let bytes = file(&cols, groups, true);
        search(&mut blocks, &bytes, &[b"7"], &reads, Cut::Whole)
    };
    assert_eq!(find(vec![None, Some(7)], &[2]).unwrap(), Some(1));
    let moved = vec![None, Some(8), None, Some(7)];
    assert_eq!(find(moved, &[2, 2]).unwrap(), Some(3));
    let twice = vec![None, Some(7), None, Some(7)];
    assert_eq!(find(twice, &[2, 2]).unwrap_err().name, "duplicate-key");
}

#[test]
fn the_same_encoded_integers_can_mean_different_things() {
    let reads = AtomicUsize::new(0);
    let numbers = column("id", Data::Short(vec![Some(1), Some(2)]));
    let bytes = file(std::slice::from_ref(&numbers), &[2], false);
    let dates = file(&[numbers.of(LogicalType::Date)], &[2], false);
    let chunk = |bytes: &[u8]| with(bytes, |f| f.chunk(0, 0).at.clone()).unwrap();
    assert_eq!(chunk(&bytes), chunk(&dates));
    let end = chunk(&bytes).end as usize;
    assert_eq!(bytes[..end], dates[..end]);
    for cut in [Cut::Columns, Cut::Whole] {
        let mut blocks = Blocks::new(1 << 16);
        let mut find =
            |bytes: &[u8], id: &[u8]| search(&mut blocks, bytes, &[id], &reads, cut).unwrap();
        assert_eq!(find(&bytes, b"1"), Some(0));
        assert_eq!(find(&bytes, b"01"), None);
        assert_eq!(find(&dates, b"1"), None);
        assert_eq!(find(&dates, b"1970-01-02"), Some(0));
    }
}
