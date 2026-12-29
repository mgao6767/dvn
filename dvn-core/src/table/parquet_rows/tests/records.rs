use super::*;
use parquet::{data_type::Int32Type, schema::parser::parse_message_type};

fn nodes() -> [Node<'static>; 4] {
    let mut leaf = Node {
        name: b"n",
        says: [None, None, Some(1), None, None, None],
        logical: &[],
    };
    let mut list = leaf;
    list.says[3] = Some(3);
    let mut repeated = leaf;
    repeated.says[2] = Some(2);
    let record = leaf;
    leaf.says[0] = Some(1);
    [list, repeated, record, leaf]
}

#[test]
fn a_page_may_count_every_position_or_just_the_record_slots() {
    let [list, repeated, record, leaf] = nodes();
    let levels = [0, 1, 2, 3, 4, 2, 3];
    let shape = Shape::of(&[list, repeated, record, leaf]).unwrap().unwrap();
    // One value, two missing records, two null fields, an empty list
    // and a missing list. No other total agrees with the levels.
    for slots in 0..=8 {
        assert_eq!(shape.counts(&levels, slots, 7), matches!(slots, 5 | 7));
    }
    let scalar = Shape::of(&[list, repeated, leaf]).unwrap().unwrap();
    assert!(!scalar.counts(&[0, 1, 2, 3], 2, 4));
    assert!(Shape::of(&[record, repeated, record, leaf]).is_err());
}

#[test]
fn a_missing_record_differs_from_a_record_with_a_missing_field() {
    check(
        "message data {
            OPTIONAL group samples (LIST) {
                REPEATED group list {
                    OPTIONAL group element { OPTIONAL INT32 n; }
                }
            }
        }",
        &[0, 1, 2, 3, 4, 2, 3, 4],
        &[0, 0, 0, 0, 0, 1, 1, 1],
        &[
            None,
            Some("[]"),
            Some("[null]"),
            Some(r#"[{"n":null}]"#),
            Some(r#"[{"n":7},null,{"n":null},{"n":9}]"#),
        ],
    )
}

#[test]
fn a_list_continues_inside_its_record() {
    check(
        "message data {
            OPTIONAL group sample {
                OPTIONAL group n (LIST) {
                    REPEATED group list { OPTIONAL INT32 element; }
                }
            }
        }",
        &[0, 1, 2, 3, 4, 3, 4],
        &[0, 0, 0, 0, 0, 1, 1],
        &[
            None,
            Some(r#"{"n":null}"#),
            Some(r#"{"n":[]}"#),
            Some(r#"{"n":[null]}"#),
            Some(r#"{"n":[7,null,9]}"#),
        ],
    )
}

#[test]
fn a_repetition_must_continue_an_open_list() {
    let [list, group, _, leaf] = nodes();
    let shape = Shape::of(&[list, group, leaf]).unwrap().unwrap();
    let (mut text, mut depth) = (String::new(), 0);
    shape.open(&mut text, &mut depth, 1, false);
    assert_eq!(shape.close(&mut text, &mut depth, 1, 3), Err(DAMAGED));
    text.clear();
    shape.open(&mut text, &mut depth, 2, false);
    assert_eq!(shape.close(&mut text, &mut depth, 1, 1), Err(DAMAGED));
    assert_eq!(shape.close(&mut text, &mut depth, 2, 3), Err(DAMAGED));
}

fn check(message: &str, definitions: &[i16], repetitions: &[i16], expected: &[Option<&str>]) {
    let schema = parse_message_type(message).unwrap();
    for version in [WriterVersion::PARQUET_1_0, WriterVersion::PARQUET_2_0] {
        let props = WriterProperties::builder()
            .set_writer_version(version)
            .set_data_page_row_count_limit(2)
            .build();
        let mut bytes = Vec::new();
        let mut file =
            SerializedFileWriter::new(&mut bytes, Arc::new(schema.clone()), Arc::new(props))
                .unwrap();
        let mut group = file.next_row_group().unwrap();
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<Int32Type>()
            .write_batch(&[7, 9], Some(definitions), Some(repetitions))
            .unwrap();
        column.close().unwrap();
        group.close().unwrap();
        file.close().unwrap();
        with(&bytes, |footer| {
            let mut rows = Rows::new(footer, Mem(&bytes), cells(footer), (6000, LIMIT));
            for (i, value) in expected.iter().enumerate() {
                let got = rows.show(i as u64, 0, false).unwrap().unwrap();
                assert_eq!(got.as_deref(), *value);
            }
        })
        .unwrap();
    }
}
