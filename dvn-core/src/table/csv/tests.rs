use super::{Lines, Sheet, Side, Start};
use crate::table::{reader::Rows, test_data::Mem};

#[test]
fn a_lookup_reads_the_header_once_and_needs_no_row_index() {
    for width in 0..=201 {
        let caption = "x".repeat(width);
        let text = format!(
            "id,note\r\n1,\"{caption}\r\nnext\"\r\n\r\n{}3,last",
            "2,more\n".repeat(512)
        );
        let size = text.len();
        let mut lines = Lines::new(Mem(text.into_bytes(), 0), size as u64, false);
        let start = Start::read(&mut lines).unwrap().unwrap();
        let sheet = Sheet::new(&lines, &start, true);
        let mut seen = 0;
        let sheet = sheet
            .scan(&mut lines, false, |n, _, mut fields| {
                assert_eq!(n, seen);
                seen += 1;
                let id = fields.next().unwrap();
                assert_eq!(
                    id,
                    match n {
                        0 => b"1",
                        513 => b"3",
                        _ => b"2",
                    }
                );
                Ok(())
            })
            .unwrap()
            .unwrap();
        assert_eq!(seen, 514);
        assert_eq!(lines.text.1, size);
        assert!(sheet.places.is_empty());
    }
}

#[test]
fn an_index_still_finds_physical_lines_in_both_directions() {
    let text = format!(
        "id,note\r\n1,\"{}\"\"left\r\nright\"\r\n\r\n{}3,last",
        "x".repeat(87),
        "2,more\n".repeat(512)
    );
    for table_id in [false, true] {
        let open = || Mem(text.as_bytes().to_vec(), 0);
        let mut lines = Lines::new(open(), text.len() as u64, table_id);
        let start = Start::read(&mut lines).unwrap().unwrap();
        let sheet = Sheet::new(&lines, &start, true)
            .index(&mut lines, false)
            .unwrap()
            .unwrap();
        assert_eq!(sheet.places.len(), 3);
        assert!(sheet.open);
        let mut side = Side::new(&sheet, open());
        for (row, line) in [
            (513, 517),
            (0, 2),
            (1, 5),
            (256, 260),
            (512, 516),
            (255, 259),
        ] {
            assert_eq!(side.line(row).unwrap(), Some(line));
        }
    }
}

#[test]
fn a_late_bad_record_still_reports_its_physical_line() {
    let text = b"id,note\n1,\"a\nb\"\n\n2,ok\n3,too,many\n";
    let mut lines = Lines::new(Mem(text.to_vec(), 0), text.len() as u64, false);
    let start = Start::read(&mut lines).unwrap().unwrap();
    let sheet = Sheet::new(&lines, &start, true);
    let read = sheet.scan(&mut lines, false, |_, _, _| Ok(())).unwrap();
    assert_eq!(read.err().unwrap(), "line 6 has 3 fields and line 1 has 2");
}
