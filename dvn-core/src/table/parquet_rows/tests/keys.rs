use super::*;
use crate::table::{
    lookup::{Blocks, Field, Key},
    parquet_table::single,
};

fn locate(bytes: &[u8], fields: &[(usize, &[u8])]) -> Result<Option<u64>> {
    cached(bytes, fields, &mut Blocks::new(0))
}

fn cached(bytes: &[u8], fields: &[(usize, &[u8])], blocks: &mut Blocks) -> Result<Option<u64>> {
    let mut key = Key {
        fields: fields.iter().map(|&(n, s)| Field::new(n, s)).collect(),
        row: None,
    };
    with(bytes, |footer| {
        single(footer, &|_| Ok(Mem(bytes)), (1, 1 << 25), &mut |rows| {
            rows.locate(&mut key, blocks)
        })
    })
    .unwrap()?;
    Ok(key.row)
}

#[test]
fn equal_length_chunks_in_one_piece_have_distinct_answers() {
    let ids = column("id", Data::Short(vec![Some(1), Some(2), Some(3), Some(4)]));
    let bytes = file(&[ids], &[2, 2], true);
    assert!(bytes.len() < Mem::PIECE as usize);
    with(&bytes, |f| {
        let length = |g| {
            let at = &f.chunk(g, 0).at;
            at.end - at.start
        };
        assert_eq!(length(0), length(1));
    })
    .unwrap();
    for room in [0, 1, 1 << 16] {
        let mut blocks = Blocks::new(room);
        for _ in 0..2 {
            assert_eq!(cached(&bytes, &[(0, b"4")], &mut blocks).unwrap(), Some(3));
        }
    }
}

#[test]
fn a_key_joins_columns_by_row_across_pages_and_groups() {
    let n = WINDOW as usize + 711;
    let ids = (0..n).map(|i| (i % 2 == 0).then(|| b"0007".to_vec()));
    let years = (0..n).map(|i| (i != 4).then_some((i / 2) as i32));
    let flags = (0..n).map(|i| Some(i % 2 == 0));
    let columns = [
        column("id", Data::Bytes(ids.collect())).of(LogicalType::String),
        column("year", Data::Short(years.collect())).coded(Encoding::DELTA_BINARY_PACKED),
        column("active", Data::Bool(flags.collect())),
    ];
    let groups = [301, 16280, n - 16581];
    let fields = [(0, b"0007".as_slice()), (1, b"8192")];
    for second in [false, true] {
        let bytes = file(&columns, &groups, second);
        assert_eq!(locate(&bytes, &fields).unwrap(), Some(WINDOW));
        for (id, year) in [("7", "0"), ("0007", "00"), ("0007", "2"), ("null", "1")] {
            let key = [(0, id.as_bytes()), (1, year.as_bytes())];
            assert_eq!(locate(&bytes, &key).unwrap(), None);
        }
        let three = [(0, b"0007".as_slice()), (1, b"150"), (2, b"true")];
        assert_eq!(locate(&bytes, &three).unwrap(), Some(300));
    }
    for at in [0, n - 1] {
        let mut columns = columns.clone();
        let Data::Short(years) = &mut columns[1].data else {
            unreachable!()
        };
        years[at] = Some(8192);
        let bytes = file(&columns, &groups, true);
        assert_eq!(locate(&bytes, &fields).unwrap_err().name, "duplicate-key");
    }
}

#[test]
fn only_the_key_columns_need_to_be_read_to_find_a_row() {
    let mut part = column("part", Data::Long(vec![Some(7), None, Some(7)]));
    part.nested = true;
    let columns = [
        column("unused", Data::Long(vec![Some(0); 3])),
        part,
        column("id", Data::Long(vec![Some(1), Some(2), Some(2)])),
    ];
    let mut bytes = file(&columns, &[3], false);
    let damage = |bytes: &mut [u8], n| {
        let at = with(bytes, |f| f.chunk(0, n).at.clone()).unwrap();
        bytes[at.start as usize..at.end as usize].fill(0xff);
    };
    damage(&mut bytes, 0);
    let fields = [(1, br#"{"part":7}"#.as_slice()), (2, b"2")];
    assert_eq!(locate(&bytes, &fields).unwrap(), Some(2));
    let mut blocks = Blocks::new(1 << 16);
    assert_eq!(cached(&bytes, &fields, &mut blocks).unwrap(), Some(2));
    damage(&mut bytes, 2);
    // A failed lookup must not save a miss for the next revision.
    for _ in 0..2 {
        assert!(
            cached(&bytes, &fields, &mut blocks)
                .unwrap_err()
                .to_string()
                .contains("cannot read id")
        );
    }
}
