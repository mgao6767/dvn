use super::super::layout::tests::{cell, damage, open, put};

/// Name, type in old files, type in new files, width and format.
const COLUMNS: [(&str, u8, u16, usize, &str); 8] = [
    ("b", 251, 65_530, 1, "%8.0g"),
    ("i", 252, 65_529, 2, "%td"),
    ("l", 253, 65_528, 4, "%-tdD_m_Y"),
    ("f", 254, 65_527, 4, "%td"),
    ("d", 255, 65_526, 8, "%tc"),
    ("m", 255, 65_526, 8, "%tm"),
    ("s", 5, 5, 5, "%5s"),
    ("t", 9, 9, 9, "%9s"),
];
const ROW: usize = 41;
const ROWS: u64 = 50;

fn number(big: bool, value: u64, len: usize) -> Vec<u8> {
    let mut d = vec![0; len];
    put(&mut d, big, 0, value, len);
    d
}
#[test]
fn long_strings_by_column_and_observation() {
    for (release, width, obs) in [(117, 4, 4), (118, 2, 8), (119, 3, 8)] {
        for big in [false, true] {
            let (mut file, start) = new(release, big);
            // A strL reference takes the same eight bytes as a double.
            let tag = b"<variable_types>";
            let types = file.windows(tag.len()).position(|w| w == tag).unwrap() + tag.len();
            put(&mut file, big, types + 4 * 2, 32_768, 2);
            file.truncate(start + ROWS as usize * ROW + b"</data>".len());
            let read = |section: &[u8]| {
                let mut text = crate::table::test_data::Mem(file.clone(), 0);
                text.0.extend(section);
                let layout = open(&text.0).unwrap();
                super::Long::read(&layout, &mut text).unwrap()
            };
            let row = if obs == 4 { 123456 } else { (1 << 32) + 123456 };
            let mut record = b"GSO".to_vec();
            record.extend(number(big, 2, 4));
            record.extend(number(big, row, obs));
            record.push(130);
            record.extend(number(big, 4, 4));
            record.extend(b"abc\0");
            let mut bytes = b"<strls>".to_vec();
            bytes.extend(&record);
            let mut twice = bytes.clone();
            twice.extend(&record);
            twice.extend(b"</strls>");
            assert!(read(&twice).is_none());
            bytes.extend(b"</strls>");
            for cut in 0..bytes.len() {
                assert!(read(&bytes[..cut]).is_none());
            }
            let long = read(&bytes).unwrap();
            assert_eq!(long.end as usize, file.len() + bytes.len());
            assert_eq!(long.columns[4].kind, super::Kind::Text);
            let mut cell = number(big, 2, width);
            cell.extend(number(big, row, 8 - width));
            assert_eq!(long.get(&cell), Some(&b"abc"[..]));
            assert_eq!(long.get(&[0; 8]), Some(&b""[..]));
            assert!(long.get(&[1; 8]).is_none());
        }
    }
}
fn row(big: bool, row: u64) -> Vec<u8> {
    let mut d = vec![];
    for len in [1, 2, 4] {
        d.extend(number(big, row, len));
    }
    d.extend(number(big, (row as f32).to_bits().into(), 4));
    d.extend(number(big, (row as f64 * 1000.0).to_bits(), 8));
    d.extend(number(big, (row as f64 / 2.0).to_bits(), 8));
    d.extend(format!("r{row:<4}").replace(' ', "\0").bytes());
    d.extend(b"abc\0junk.");
    d
}
fn padded(text: &str, len: usize) -> Vec<u8> {
    let mut d = text.as_bytes().to_vec();
    d.resize(len, 0);
    d
}
fn old(version: u8, big: bool) -> (Vec<u8>, usize) {
    let order = match (version, big) {
        (102, _) => 0,
        (_, true) => 1,
        (_, false) => 2,
    };
    let mut out = vec![version, order, 1, 0];
    // Bytes of a name, a label, a format and the length of a note.
    let name = if version < 110 { 9 } else { 33 };
    let label = if version < 108 { 32 } else { 81 };
    let format = match version {
        ..105 => 7,
        105..114 => 12,
        _ => 49,
    };
    let note = if version < 110 { 2 } else { 4 };
    out.extend(number(big, COLUMNS.len() as u64, 2));
    out.extend(number(big, ROWS, if version < 103 { 2 } else { 4 }));
    out.extend(vec![b' '; label + if version < 105 { 0 } else { 18 }]);
    out.extend(COLUMNS.map(|c| match c.1 {
        kind if version >= 111 => kind,
        251 => b'b',
        252 => b'i',
        253 => b'l',
        254 => b'f',
        255 => b'd',
        text => text + 127,
    }));
    for c in COLUMNS {
        out.extend(padded(c.0, name));
    }
    out.extend([0; 2 * 9]);
    for c in COLUMNS {
        out.extend(padded(c.4, format));
    }
    out.extend(vec![0; (name + label) * 8]);
    if version < 105 {
        let start = out.len();
        (0..ROWS).for_each(|n| out.extend(row(big, n)));
        return (out, start);
    }
    out.push(1);
    out.extend(number(big, 7, note));
    out.extend([9; 7]);
    out.extend(vec![0; 1 + note]);
    let start = out.len();
    (0..ROWS).for_each(|n| out.extend(row(big, n)));
    (out, start)
}
fn new(version: u16, big: bool) -> (Vec<u8>, usize) {
    // Bytes of the number of columns, the number of rows, a name, a format and a sort key.
    let (k, n, name, format, sort) = match version {
        117 => (2, 4, 33, 49, 2),
        118 => (2, 8, 129, 57, 2),
        _ => (4, 8, 129, 57, 4),
    };
    let mut out =
        format!("<stata_dta><header><release>{version}</release><byteorder>").into_bytes();
    out.extend(if big { b"MSF" } else { b"LSF" });
    out.extend(b"</byteorder><K>");
    out.extend(number(big, COLUMNS.len() as u64, k));
    out.extend(b"</K><N>");
    out.extend(number(big, ROWS, n));
    out.extend(b"</N><label>");
    out.extend(number(big, 3, if version == 117 { 1 } else { 2 }));
    out.extend(b"abc</label><timestamp>\0</timestamp></header><map>");
    let map = out.len();
    out.extend([0; 14 * 8]);
    out.extend(b"</map><variable_types>");
    for c in COLUMNS {
        out.extend(number(big, c.2.into(), 2));
    }
    out.extend(b"</variable_types><varnames>");
    for c in COLUMNS {
        out.extend(padded(c.0, name));
    }
    out.extend(b"</varnames><sortlist>");
    out.extend(vec![0; 9 * sort]);
    out.extend(b"</sortlist><formats>");
    for c in COLUMNS {
        out.extend(padded(c.4, format));
    }
    out.extend(b"</formats><characteristics></characteristics>");
    let data = out.len();
    put(&mut out, big, map + 9 * 8, data as u64, 8);
    out.extend(b"<data>");
    let start = out.len();
    (0..ROWS).for_each(|n| out.extend(row(big, n)));
    out.extend(b"</data><strls></strls></stata_dta>");
    (out, start)
}
fn all() -> Vec<(Vec<u8>, usize, bool)> {
    let mut files = vec![];
    for big in [false, true] {
        for version in [
            102, 103, 104, 105, 108, 110, 111, 113, 114, 115, 117, 118, 119,
        ] {
            // Version 102 has one order of bytes.
            if (version, big) == (102, true) {
                continue;
            }
            let (file, start) = match version {
                ..=115 => old(version as u8, big),
                _ => new(version, big),
            };
            files.push((file, start, big));
        }
    }
    files
}
#[test]
fn reads_all_versions() {
    for (file, start, big) in all() {
        let l = open(&file).unwrap();
        assert_eq!((l.rows, l.row as usize), (ROWS, ROW));
        assert_eq!((l.start as usize, l.big_endian), (start, big));
        let runs: Vec<_> = l.runs.iter().map(|r| (r.width, r.count)).collect();
        assert_eq!(runs, [(1, 1), (2, 1), (4, 2), (8, 2), (5, 1), (9, 1)]);
        for (column, (name, _, _, width, _)) in l.columns.iter().zip(COLUMNS) {
            assert_eq!((column.name.as_str(), column.width as usize), (name, width));
        }
        for n in 0..ROWS {
            let at = l.offset_of(n).unwrap() as usize;
            assert_eq!(file[at..at + ROW], row(big, n));
        }
        let shown: Vec<_> = (0..8)
            .map(|c| l.show(&l.columns[c], cell(&l, &file, 31, c)))
            .collect();
        let day = "1960-02-01";
        let time = "1960-01-01 00:00:31";
        assert_eq!(shown, ["31", day, day, day, time, "15.5", "r31", "abc"]);
    }
}
#[test]
fn notes_end_only_with_a_zero_type_and_a_zero_length() {
    for version in [105, 108, 110, 111, 113, 114, 115] {
        let width = if version < 110 { 2 } else { 4 };
        for big in [false, true] {
            let (mut file, start) = old(version, big);
            let end = start - width - 1;
            // A second note may be empty and still precede the terminator.
            let mut note = vec![0; width + 1];
            note[0] = 1;
            file.splice(end..end, note);
            let layout = open(&file).unwrap();
            assert_eq!(layout.start as usize, start + width + 1);
            put(&mut file, big, start + 1, 1, width);
            assert!(open(&file).is_none(), "version {version}, big endian {big}");
        }
    }
}

#[test]
fn reads_a_file_of_a_few_bytes() {
    // Shorter than the header of a SAS file, which is looked for first.
    let mut file = vec![104, 2, 1, 0, 1, 0, 2, 0, 0, 0];
    file.extend([0; 32]);
    file.push(b'b');
    file.extend(b"n\0\0\0\0\0\0\0\0\0\0\0\0");
    file.extend(b"%8.0g\0\0");
    file.extend([0; 9 + 32]);
    file.extend([5, 127]);
    let l = open(&file).unwrap();
    assert_eq!((l.rows, l.row, l.start as usize), (2, 1, file.len() - 2));
    assert_eq!(l.show(&l.columns[0], &file[file.len() - 2..][..1]), "5");
    assert_eq!(l.show(&l.columns[0], &file[file.len() - 1..]), ".");
}
#[test]
fn refuses_rows_that_do_not_fit() {
    for (file, start, _) in all() {
        assert!(open(&file[..start + ROW * ROWS as usize - 1]).is_none());
    }
    let (mut file, start) = new(118, false);
    file.insert(start, 0);
    assert!(open(&file).is_none());
}
#[test]
fn survives_damage() {
    for (file, start, big) in all() {
        // One order of bytes is enough for each version.
        if big == (file[0] % 2 == 0) {
            damage(&file, start);
        }
    }
}
