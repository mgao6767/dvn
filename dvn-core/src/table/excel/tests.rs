use super::*;
use calamine::ExcelDateTime;

use calamine::{CellErrorType, ExcelDateTimeType};

fn written(value: DataRef<'_>) -> String {
    let mut out = Vec::new();
    write(&value, &mut out);
    String::from_utf8(out).unwrap()
}

fn when(v: f64, kind: ExcelDateTimeType) -> DataRef<'static> {
    DataRef::DateTime(ExcelDateTime::new(v, kind, false))
}

#[test]
fn a_value_is_written_as_it_is_stored() {
    assert_eq!(written(DataRef::Empty), "");
    assert_eq!(written(DataRef::Int(-7)), "-7");
    for (v, text) in [
        (5.0, "5"),
        (-0.0, "0"),
        (0.1 + 0.2, "0.30000000000000004"),
        (1e21, "1e21"),
        (-2.5e-9, "-2.5e-9"),
    ] {
        assert_eq!(written(DataRef::Float(v)), text)
    }
    assert_eq!(written(DataRef::Bool(true)), "TRUE");
    assert_eq!(written(DataRef::Error(CellErrorType::Div0)), "#DIV/0!");
    assert_eq!(written(DataRef::String("a\nb\\c".into())), "a\\nb\\\\c");
    assert_eq!(written(DataRef::SharedString("")), "");
}

#[test]
fn days_and_times_read_as_such() {
    let day = ExcelDateTimeType::DateTime;
    assert_eq!(written(when(45943.0, day)), "2025-10-13");
    assert_eq!(written(when(45943.541, day)), "2025-10-13 12:59:02.400");
    assert_eq!(written(when(0.5, day)), "12:00:00");
    assert_eq!(written(when(-3.0, day)), "-3");
    assert_eq!(written(when(1.5, ExcelDateTimeType::TimeDelta)), "36:00:00");
    assert_eq!(
        written(when(-0.25, ExcelDateTimeType::TimeDelta)),
        "-06:00:00"
    );
}

/// Whatever a cell of another kind is written as, a text that reads the same is marked.
#[test]
fn a_text_is_never_taken_for_another_kind() {
    let day = ExcelDateTimeType::DateTime;
    let others = [
        DataRef::Int(12),
        DataRef::Float(-0.5),
        DataRef::Float(1e21),
        DataRef::Float(f64::NAN),
        DataRef::Float(f64::INFINITY),
        DataRef::Bool(false),
        DataRef::Error(CellErrorType::NA),
        DataRef::Error(CellErrorType::Name),
        when(45943.541, day),
        when(0.25, day),
        when(-9.0, ExcelDateTimeType::TimeDelta),
        DataRef::DateTimeIso("2024-01-05T10:00:00Z".into()),
        DataRef::DurationIso("PT1H30M".into()),
        DataRef::DateTimeIso("no date".into()),
        DataRef::DateTimeIso("'12".into()),
        DataRef::String("'quoted".into()),
    ];
    for value in others {
        let shown = written(value);
        let text = written(DataRef::SharedString(&shown));
        assert_eq!(text, format!("'{shown}"), "{shown}")
    }
    for plain in ["Sydney", "3M Company", "N/A", "PhD", "#1 seller", "true"] {
        assert_eq!(written(DataRef::SharedString(plain)), plain)
    }
}

#[test]
fn a_field_with_a_separator_is_quoted() {
    let mut out = Vec::new();
    for text in ["plain", "a,b", "say \"x\"", "1|2"] {
        field(text.as_bytes(), &mut out);
        out.push(b'\n')
    }
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "plain\n\"a,b\"\n\"say \"\"x\"\"\"\n\"1|2\"\n"
    )
}

#[test]
fn text_in_memory_is_read_piece_by_piece() {
    let bytes: Vec<u8> = (0..PIECE as usize * 2 + 10)
        .map(|n| (n % 251) as u8)
        .collect();
    let mut held = Held(&bytes);
    let size = bytes.len() as u64;
    assert_eq!(held.after(5, size).unwrap(), &bytes[5..PIECE as usize]);
    assert_eq!(held.after(PIECE * 2, size).unwrap().len(), 10);
    assert_eq!(held.after(size, size).unwrap(), &[] as &[u8]);
    assert_eq!(held.before(PIECE, 0).unwrap(), &bytes[..PIECE as usize]);
    assert_eq!(held.before(PIECE + 3, PIECE + 1).unwrap().len(), 2);
    let (name, into, left) = held.piece(PIECE + 3);
    assert_eq!((into, left), (3, PIECE - 3));
    assert_eq!(name, held.piece(PIECE * 2 - 1).0);
    assert_ne!(name, held.piece(0).0)
}
