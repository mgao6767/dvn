use super::*;
use crate::table::{
    diff::Rows as _,
    lookup::{Blocks, Field, Key},
};

fn locate(
    layout: &Layout,
    text: &mut Mem,
    wanted: &[u8],
    cache: Option<&mut Blocks>,
) -> crate::Result<Option<u64>> {
    text.1 = 0;
    let mut key = Key {
        fields: vec![Field::new(0, wanted)],
        row: None,
    };
    let mut rows = Version::new(layout, text);
    match cache {
        None => key.scan(&mut rows)?,
        Some(blocks) => rows.locate(&mut key, blocks)?,
    }
    Ok(key.row)
}

#[test]
fn a_key_reuses_complete_rows_and_counts_each_occurrence() {
    let mut blocks = Blocks::new(1 << 20);
    let mut find = |layout: &Layout, text: &mut Mem| locate(layout, text, b"88", Some(&mut blocks));
    let data = (0..100).map(|n| vec![n.to_string()]).collect();
    let (mut layout, mut text) = file(&[("Name", 10)], &data, 0, false);
    assert_eq!(find(&layout, &mut text).unwrap(), Some(88));
    assert_eq!(text.1, 1000);
    text.0[0] = b'9';
    assert_eq!(find(&layout, &mut text).unwrap(), Some(88));
    assert_eq!(text.1, 100);
    text.0.copy_within(800..900, 0);
    assert_eq!(find(&layout, &mut text).unwrap_err().name, "duplicate-key");
    assert_eq!(text.1, 0);
    // The old alignment cannot help. At the new alignment the two
    // identical pieces still share nine complete rows, but their
    // final rows cross into different pieces.
    layout.start = 1;
    layout.rows -= 1;
    assert_eq!(find(&layout, &mut text).unwrap(), None);
    assert_eq!(text.1, 990 - 9 * 10);
}

#[test]
fn a_key_needs_the_same_column_layout_to_reuse_a_piece() {
    let mut blocks = Blocks::new(1 << 20);
    let data = vec![
        vec!["001".into(), "111".into()],
        vec!["222".into(), "001".into()],
    ];
    let (mut layout, mut text) = file(&[("A", 5), ("B", 5)], &data, 0, false);
    for (row, bytes) in [(0, 20), (1, 20), (0, 0), (1, 0)] {
        let found = locate(&layout, &mut text, b"001", Some(&mut blocks)).unwrap();
        assert_eq!(found, Some(row));
        assert_eq!(text.1, bytes);
        layout.columns.swap(0, 1);
    }
}

#[test]
fn the_same_bytes_can_give_a_different_key_in_another_byte_order() {
    let mut blocks = Blocks::new(1024);
    let data = vec![vec!["1".into()], vec!["256".into()]];
    let (mut layout, mut text) = file(&[("id", 2)], &data, 0, false);
    for (big, row, bytes) in [(false, 0, 4), (true, 1, 4), (false, 0, 0), (true, 1, 0)] {
        layout.big_endian = big;
        let found = locate(&layout, &mut text, b"1", Some(&mut blocks)).unwrap();
        assert_eq!(found, Some(row));
        assert_eq!(text.1, bytes);
    }
}

#[test]
fn a_full_cache_and_an_uncached_scan_agree_after_moves_and_repeats() {
    let mut data: Rows = (0..83)
        .map(|n| vec![n.to_string(), format!("x{n}")])
        .collect();
    let columns = [("A", 6), ("B", 4)];
    let mut caches = [Blocks::new(0), Blocks::new(1024), Blocks::new(1 << 20)];
    for step in 0..24 {
        data.rotate_left(11);
        let mut version = data.clone();
        if step % 3 == 0 {
            let at = if step % 2 == 0 { 0 } else { version.len() };
            version.insert(at, vec!["42".into(), "x42".into()]);
        }
        let (mut layout, mut text) = file(&columns, &version, step % 5, false);
        if step % 2 != 0 {
            layout.columns.swap(0, 1);
        }
        for wanted in [b"42".as_slice(), b"x42", b"042", b"absent"] {
            let mut lookup = |cache: Option<&mut Blocks>| {
                locate(&layout, &mut text, wanted, cache).map_err(|e| e.name)
            };
            let expected = lookup(None);
            for blocks in &mut caches {
                assert_eq!(
                    lookup(Some(blocks)),
                    expected,
                    "step {step}, key {wanted:?}"
                );
            }
        }
    }
}

#[test]
fn retiring_a_layout_cannot_give_its_number_to_another_key() {
    let data = (0..10).map(|n| vec![n.to_string()]).collect();
    let (layout, mut text) = file(&[("Name", 10)], &data, 0, false);
    // The piece never changes. Cycle through more spellings than the
    // budget allows, interleaving a frequently used key with new ones.
    let mut blocks = Blocks::new(1024);
    for n in (1..10).cycle().take(45) {
        for row in [0, n] {
            let wanted = row.to_string();
            let found = locate(&layout, &mut text, wanted.as_bytes(), Some(&mut blocks));
            assert_eq!(found.unwrap(), Some(row));
        }
    }
    assert_eq!(
        locate(&layout, &mut text, b"0", Some(&mut blocks)).unwrap(),
        Some(0)
    );
    assert_eq!(text.1, 0);
}

#[test]
fn a_run_of_rewrites_leaves_room_for_older_repeated_blocks() {
    let mut blocks = Blocks::new(2048);
    // Three pieces fit. A long run of rewrites must not reserve the
    // cache for the first few versions for the rest of this walk.
    let data = (0..29).map(|n| vec![n.to_string()]).collect();
    let (layout, mut text) = file(&[("Name", 10)], &data, 5, false);
    let mut find = |text: &mut Mem| locate(&layout, text, b"19", Some(&mut blocks));
    for edit in b"ABCDEFGHIJKL" {
        for row in [1, 11, 21] {
            text.0[5 + row * 10] = *edit;
        }
        assert_eq!(find(&mut text).unwrap(), Some(19));
    }
    for _ in 0..4 {
        assert_eq!(find(&mut text).unwrap(), Some(19));
    }
    assert_eq!(text.1, 0);
    // The second match straddles a boundary we have seen before.
    text.0[95] = b'1';
    text.0[96] = b'9';
    assert_eq!(find(&mut text).unwrap_err().name, "duplicate-key");
}

#[test]
fn one_wide_row_does_not_stop_reuse_for_the_rest_of_the_table() {
    let mut blocks = Blocks::new(1 << 20);
    // With pieces of 100 bytes, the first row spans three pieces.
    // The following three each occupy parts of just two.
    let data = (0..4).map(|n| vec![n.to_string()]).collect();
    let (layout, mut text) = file(&[("Name", 120)], &data, 90, false);
    for expected in [480, 120] {
        let found = locate(&layout, &mut text, b"3", Some(&mut blocks)).unwrap();
        assert_eq!(found, Some(3));
        assert_eq!(text.1, expected);
    }
}

#[test]
fn crossing_rows_reuse_the_identity_of_the_piece_they_start_in() {
    // Five pieces and four crossing rows fit if we only keep the
    // description of the starting piece once.
    let mut blocks = Blocks::new(2048);
    let data = (0..49).map(|n| vec![n.to_string()]).collect();
    let (layout, mut text) = file(&[("Name", 10)], &data, 5, false);
    for bytes in [490, 0] {
        let found = locate(&layout, &mut text, b"39", Some(&mut blocks)).unwrap();
        assert_eq!(found, Some(39));
        assert_eq!(text.1, bytes);
    }
}

#[test]
fn a_key_crossing_a_piece_boundary_depends_on_both_pieces() {
    let mut blocks = Blocks::new(1 << 20);
    let mut data = vec![vec!["other".to_string()]; 50];
    data[9][0] = "12345A".to_string();
    data[10][0] = "tenth".to_string();
    data[39][0] = "12345B".to_string();
    let (layout, mut text) = file(&[("Name", 10)], &data, 5, false);
    let mut find = |text: &mut Mem| locate(&layout, text, b"12345B", Some(&mut blocks));
    assert_eq!(find(&mut text).unwrap(), Some(39));
    text.0[100] = b'B';
    assert_eq!(find(&mut text).unwrap_err().name, "duplicate-key");
    // Only the changed piece and the two rows crossing its ends.
    assert_eq!(text.1, 110);
    text.0[100] = b'A';
    assert_eq!(find(&mut text).unwrap(), Some(39));
    assert_eq!(text.1, 0);
    text.0[400] = b'A';
    assert_eq!(find(&mut text).unwrap(), None);
    text.0[100] = b'B';
    assert_eq!(find(&mut text).unwrap(), Some(9));
    assert_eq!(find(&mut text).unwrap(), Some(9));
    assert_eq!(text.1, 0);
}
