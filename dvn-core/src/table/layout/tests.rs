use super::*;

/// The layout of a file in memory. Checks what is read and that all rows are inside.
pub fn open(file: &[u8]) -> Option<Layout> {
    let mut total = 0;
    let size = file.len() as u64;
    let layout = Layout::read(size, |out, at| {
        total += out.len() as u64;
        assert!(total <= HEADER, "reads too much");
        let end = at.checked_add(out.len() as u64).unwrap();
        assert!(end <= size, "reads outside the file");
        out.copy_from_slice(&file[at as usize..end as usize]);
        Ok(())
    })?;
    check(&layout);
    Some(layout)
}

pub fn check(l: &Layout) {
    let sum: u64 = l
        .runs
        .iter()
        .map(|r| u64::from(r.width) * u64::from(r.count))
        .sum();
    assert_eq!(sum, l.row.into());
    assert!(l.columns.iter().all(|c| c.start + c.width <= l.row));
    assert_eq!(l.early.iter().map(|b| b.rows).sum::<u64>(), l.start_row);
    assert!(l.start_row <= l.rows);
    let step = (l.rows / 50).max(1);
    let ends = [l.rows.saturating_sub(1), l.start_row, l.start_row + 1];
    for row in (0..l.rows).step_by(step as usize).chain(ends) {
        let Some(at) = l.offset_of(row) else {
            assert!(row >= l.rows);
            continue;
        };
        assert!(at + u64::from(l.row) <= l.size);
        assert_eq!(l.row_at(at), row);
        assert_eq!(l.row_at(at + u64::from(l.row) - 1), row);
        assert!(l.row_at(at + u64::from(l.row)) == row + 1);
    }
    assert_eq!(l.offset_of(l.rows), None);
    assert_eq!(l.row_at(u64::MAX), l.rows);
}

pub fn put(out: &mut [u8], big: bool, at: usize, value: u64, len: usize) {
    for i in 0..len {
        let shift = if big { len - 1 - i } else { i };
        out[at + i] = (value >> (8 * shift)) as u8;
    }
}

/// Damaged copies of a file, which may be refused but nothing worse.
pub fn damage(file: &[u8], header: usize) {
    for len in (0..file.len()).step_by(13) {
        open(&file[..len]);
    }
    let mut file = file.to_vec();
    for at in 0..header {
        // Long stretches of zeros are padding.
        if at > 400 && file[at.saturating_sub(4)..file.len().min(at + 8)] == [0; 12] {
            continue;
        }
        let old = file[at];
        for new in [0, 0xff, old ^ 1, old ^ 0x80] {
            file[at] = new;
            open(&file);
        }
        file[at] = old;
    }
}

pub fn cell<'a>(l: &Layout, file: &'a [u8], row: u64, column: usize) -> &'a [u8] {
    let c = &l.columns[column];
    let at = l.offset_of(row).unwrap() as usize + c.start as usize;
    &file[at..at + c.width as usize]
}

fn column(start: u32, width: u32, kind: Kind) -> Column {
    Column {
        name: "x".into(),
        start,
        width,
        kind,
    }
}

fn table(format: Format, big_endian: bool) -> Layout {
    Layout {
        format,
        size: 10_000,
        big_endian,
        columns: vec![],
        row: 10,
        rows: 25,
        start: 1000,
        start_row: 3,
        page: 100,
        lead: 20,
        per_page: 7,
        early: vec![Block {
            first_row: 0,
            offset: 500,
            rows: 3,
        }],
        deleted: 0,
        gone: [].into(),
        runs: [Run {
            width: 10,
            count: 1,
        }]
        .into(),
    }
}

#[test]
fn finds_rows_in_pages() {
    let mut l = table(Format::Sas, false);
    check(&l);
    for (offset, row) in [
        (0, 0),
        (509, 0),
        (529, 2),
        (530, 3),
        (999, 3),
        (1000, 3),
        (1029, 3),
        (1030, 4),
        (1089, 9),
        (1090, 10),
        (1110, 10),
        (5000, 25),
    ] {
        assert_eq!(l.row_at(offset), row, "{offset}");
    }
    let block = |first_row, offset, rows| {
        Some(Block {
            first_row,
            offset,
            rows,
        })
    };
    assert_eq!(l.block(1, 9), block(1, 510, 2));
    assert_eq!(l.block(4, 9), block(4, 1030, 6));
    assert_eq!(l.block(4, 2), block(4, 1030, 2));
    assert_eq!(l.block(24, 9), block(24, 1320, 1));
    assert_eq!(l.block(25, 9), None);
    assert_eq!(l.block(4, 0), None);
    // Rows that the file does not have.
    l.size = 1050;
    assert_eq!(l.block(4, 9), block(4, 1030, 2));
    assert_eq!(l.block(6, 9), None);
    // Nothing overflows.
    (l.rows, l.size, l.start) = (u64::MAX, u64::MAX, u64::MAX - 5);
    for row in [3, 4, u64::MAX / 2, u64::MAX - 1] {
        assert_eq!(l.block(row, u64::MAX), None);
    }
    l.page = 0;
    assert_eq!(l.offset_of(u64::MAX - 1), None);
    assert_eq!(l.row_at(u64::MAX), 3);
}

#[test]
fn groups_columns_and_gaps() {
    let columns = [
        column(16, 8, Kind::Double),
        column(8, 8, Kind::Double),
        column(32, 3, Kind::Text),
    ];
    let widths = |columns: &[Column], row| -> Answer<Vec<(u32, u32)>> {
        Ok(runs(columns, row)?
            .iter()
            .map(|r| (r.width, r.count))
            .collect())
    };
    assert_eq!(
        widths(&columns, 40),
        Ok(vec![(8, 1), (8, 2), (8, 1), (3, 1), (5, 1)])
    );
    assert!(widths(&columns, 34).is_err());
    assert!(widths(&[column(0, 4, Kind::Text), column(3, 4, Kind::Text)], 8).is_err());
    assert!(widths(&[column(4, 0, Kind::Text)], 4).is_err());
    let many = |n: u32| -> Vec<Column> {
        (0..n)
            .map(|i| column(i * 3 + i % 2, 1 + i % 2, Kind::Text))
            .collect()
    };
    assert!(widths(&many(1000), 3000).is_ok());
    assert!(widths(&many(4000), 12_000).is_err());
}

#[test]
fn shows_sas_values() {
    for big in [false, true] {
        let l = table(Format::Sas, big);
        let show = |kind: Kind, bits: u64, width: usize| {
            let mut all = [0; 8];
            put(&mut all, big, 0, bits, 8);
            let cell = if big {
                &all[..width]
            } else {
                &all[8 - width..]
            };
            l.show(&column(0, width as u32, kind), cell)
        };
        let number = |v: f64, width| show(Kind::Double, v.to_bits(), width);
        assert_eq!(number(12.0, 3), "12");
        assert_eq!(number(-8191.0, 3), "-8191");
        assert_eq!(number(0.1, 8), "0.1");
        assert_eq!(number(0.0, 4), "0");
        assert_eq!(number(1e300, 8), "1e300");
        assert_eq!(number(-2.5e-9, 8), "-2.5e-9");
        assert_eq!(number(123_456_789_012.0, 8), "123456789012");
        assert_eq!(show(Kind::Double, 0xffff_fe00 << 32, 3), ".");
        assert_eq!(show(Kind::Double, 0xffff_fd00 << 32, 8), ".A");
        assert_eq!(show(Kind::Date, 0xffff_e400 << 32, 4), ".Z");
        assert_eq!(show(Kind::Double, 0xffff_ff00 << 32, 8), "._");
        assert_eq!(show(Kind::Double, 0xffff_d100 << 32, 8), ".");
        assert_eq!(show(Kind::Double, 0xffff_be00 << 32, 8), ".A");
        let date = |v: f64| show(Kind::Date, v.to_bits(), 8);
        for (day, text) in [
            (0.0, "1960-01-01"),
            (-1.0, "1959-12-31"),
            (59.0, "1960-02-29"),
            (60.0, "1960-03-01"),
            (3653.0, "1970-01-01"),
            (14_669.0, "2000-02-29"),
            (-21_914.0, "1900-01-01"),
            (-715_509.0, "0001-01-01"),
            (2_936_549.0, "9999-12-31"),
            (2_936_550.0, "2936550"),
            (1.5, "1.5"),
            (1e200, "1e200"),
        ] {
            assert_eq!(date(day), text);
        }
        let at = |kind, v: f64| show(kind, v.to_bits(), 8);
        assert_eq!(at(Kind::DateTime, 86_399.0), "1960-01-01 23:59:59");
        assert_eq!(at(Kind::DateTime, -1.0), "1959-12-31 23:59:59");
        assert_eq!(at(Kind::DateTime, 1.25), "1960-01-01 00:00:01.250");
        assert_eq!(at(Kind::DateTime, 1e300), "1e300");
        assert_eq!(at(Kind::Time, 34_200.0), "09:30:00");
        assert_eq!(at(Kind::Time, 360_000.0), "100:00:00");
        assert_eq!(at(Kind::Time, -1.0), "-1");
    }
}

#[test]
fn shows_stata_values() {
    for big in [false, true] {
        let l = table(Format::Stata, big);
        let show = |kind: Kind, bits: u64, width: usize| {
            let mut cell = vec![0; width];
            put(&mut cell, big, 0, bits, width);
            l.show(&column(0, width as u32, kind), &cell)
        };
        let float = |v: f32| u64::from(v.to_bits());
        assert_eq!(show(Kind::Int, 100, 1), "100");
        assert_eq!(show(Kind::Int, 101, 1), ".");
        assert_eq!(show(Kind::Int, 127, 1), ".z");
        assert_eq!(show(Kind::Int, 0x81, 1), "-127");
        assert_eq!(show(Kind::Int, 32_740, 2), "32740");
        assert_eq!(show(Kind::Int, 32_742, 2), ".a");
        assert_eq!(show(Kind::Int, 0x7fff_ffe4, 4), "2147483620");
        assert_eq!(show(Kind::Int, 0x7fff_ffe5, 4), ".");
        assert_eq!(show(Kind::Float, float(0.1), 4), "0.1");
        assert_eq!(show(Kind::Float, 0x7f00_0000, 4), ".");
        assert_eq!(show(Kind::Float, 0x7f00_0800, 4), ".a");
        assert_eq!(show(Kind::Float, 0x7f00_d000, 4), ".z");
        assert_eq!(show(Kind::Double, 0x7fe0 << 48, 8), ".");
        assert_eq!(show(Kind::Double, 0x7fe0_1a00 << 32, 8), ".z");
        assert_eq!(show(Kind::Double, 2.5f64.to_bits(), 8), "2.5");
        assert_eq!(
            show(Kind::Millis, 86_400_000f64.to_bits(), 8),
            "1960-01-02 00:00:00"
        );
        // Days may be stored in any type.
        assert_eq!(show(Kind::Date, 60, 1), "1960-03-01");
        assert_eq!(show(Kind::Date, 3653, 2), "1970-01-01");
        assert_eq!(show(Kind::Date, 14_669, 4), "2000-02-29");
        assert_eq!(show(Kind::Date, -1i32 as u32 as u64, 4), "1959-12-31");
        assert_eq!(show(Kind::Date, float(14_669.0), 4), "2000-02-29");
        assert_eq!(show(Kind::Date, float(-1.0), 4), "1959-12-31");
        assert_eq!(show(Kind::Date, 0x7fff_ffe5, 4), ".");
        assert_eq!(show(Kind::Date, 0x7f00_0000, 4), ".");
    }
}

#[test]
fn deleted_rows_have_no_number() {
    let plain = table(Format::Sas, false);
    let mut l = plain.clone();
    let gone = [1, 3, 4, 9, 23, 24];
    (l.gone, l.rows) = (gone.into(), plain.rows - gone.len() as u64);
    let kept: Vec<u64> = (0..plain.rows).filter(|n| !gone.contains(n)).collect();
    for (row, &place) in kept.iter().enumerate() {
        let (found, there) = (
            l.block(row as u64, 1).unwrap(),
            plain.block(place, 1).unwrap(),
        );
        assert_eq!(
            (found.first_row, found.offset, found.rows),
            (row as u64, there.offset, 1)
        );
        // A stretch ends before the next deleted row, and where it ends without one.
        let free = gone
            .iter()
            .find(|n| **n > place)
            .map_or(u64::MAX, |n| n - place);
        let most = plain.block(place, 100).unwrap().rows.min(free);
        assert_eq!(l.block(row as u64, 100).unwrap().rows, most);
    }
    assert!(l.block(l.rows, 1).is_none());
    // A place in the file is the row there, or the next one that is not deleted.
    for place in 0..plain.rows {
        let at = plain.block(place, 1).unwrap().offset;
        let before = kept.iter().filter(|n| **n < place).count() as u64;
        assert_eq!(l.row_at(at), before, "{place}");
        assert_eq!(l.row_at(at + 5), before, "{place}");
    }
    assert_eq!(l.row_at(u64::MAX), l.rows);
}

#[test]
fn shows_any_bytes() {
    let l = table(Format::Sas, false);
    let text = |cell: &[u8]| l.show(&column(0, 1, Kind::Text), cell);
    assert_eq!(text(b" ab  \0"), " ab");
    // A program gets the same text, and zeros fill it up like blanks.
    let whole = |l: &Layout, cell: &[u8]| match l.full(&column(0, 1, Kind::Text), cell) {
        Full::Text(text) => text,
        _ => panic!("no text"),
    };
    for format in [Format::Sas, Format::Spss] {
        let l = table(format, false);
        assert_eq!(whole(&l, b" ab \0 \0"), b" ab");
        assert_eq!(whole(&l, b"\0\0\0"), b"");
        assert_eq!(whole(&l, b"a\0b "), b"a\0b");
        let cell = |cell: &[u8]| l.value(&column(0, 1, Kind::Text), cell);
        assert_eq!(cell(b"ab\0\0"), cell(b"ab  "));
        assert_ne!(cell(b"ab\0c"), cell(b"ab c"));
    }
    assert_eq!(text(b"   "), "");
    assert_eq!(text("né ".as_bytes()), "né");
    assert_eq!(text(b"n\xe9e"), "n\\xe9e");
    assert_eq!(text(b"n\xc3\xa9\xc3"), "né\\xc3");
    assert_eq!(text(b"\x1b[2J"), "\\u{1b}[2J");
    assert_eq!(text("a\u{202e}b".as_bytes()), "a\\u{202e}b");
    let kinds = [
        Kind::Text,
        Kind::Double,
        Kind::Float,
        Kind::Int,
        Kind::Date,
        Kind::DateTime,
        Kind::Millis,
        Kind::Time,
        Kind::Other,
    ];
    for format in [Format::Sas, Format::Stata] {
        for big in [false, true] {
            let l = table(format, big);
            for kind in &kinds {
                for width in 0..=10 {
                    for seed in 0..200u32 {
                        let hash = blake3::hash(&seed.to_le_bytes());
                        let mut cell = hash.as_bytes()[..width].to_vec();
                        if seed < 6 {
                            cell.fill([0, 0x7f, 0x80, 0xff, 0x20, 1][seed as usize]);
                        }
                        l.show(&column(0, width as u32, kind.clone()), &cell);
                    }
                }
            }
        }
    }
    // Before version 113 the largest number of a type is its one missing value, and
    // what later versions take for `.a` to `.z` are numbers.
    let old = table(Format::StataOld, false);
    let l = table(Format::Stata, false);
    let int = |l: &Layout, v: i32, width: usize| {
        l.show(
            &column(0, width as u32, Kind::Int),
            &v.to_le_bytes()[..width],
        )
    };
    for (width, most, later) in [
        (1, 127, 101),
        (2, 32_767, 32_741),
        (4, i32::MAX, 2_147_483_621),
    ] {
        assert_eq!(
            (int(&old, most, width), int(&l, most, width)),
            (".".into(), ".z".into())
        );
        assert_eq!(int(&old, later, width), later.to_string());
        assert_eq!(int(&l, later, width), ".");
        assert_eq!(int(&old, most - 1, width), (most - 1).to_string());
    }
    let real = |l: &Layout, bits: u64| l.show(&column(0, 8, Kind::Double), &bits.to_le_bytes());
    let float = |l: &Layout, bits: u32| l.show(&column(0, 4, Kind::Float), &bits.to_le_bytes());
    assert_eq!(real(&old, 0x7fe0_0000_0000_0000), ".");
    assert_eq!(float(&old, 0x7f00_0000), ".");
    assert_eq!(real(&l, 0x7fe0_0100_0000_0000), ".a");
    assert_ne!(real(&old, 0x7fe0_0100_0000_0000), ".a");
    assert_ne!(float(&old, 0x7f00_0800), ".a");
    assert_eq!(real(&old, 1.5f64.to_bits()), "1.5");
    let early = table(Format::StataEarly, false);
    let missing = 2f64.powi(333).to_bits();
    assert_eq!(real(&early, missing), ".");
    assert_eq!(real(&early, 0x7fe0_0000_0000_0000), ".");
    assert_eq!(real(&early, missing - 1), "1.7498005798264093e100");
    assert_ne!(real(&old, missing), ".");
    assert_eq!(int(&early, 127, 1), ".");
    assert_eq!(l.show(&column(0, 2, Kind::Text), b"a\0b"), "a");
    assert_eq!(l.show(&column(0, 2, Kind::Other), &[1, 0xab]), "01ab");
}

#[test]
fn values_are_compared_by_what_they_are() {
    let (sas, stata) = (table(Format::Sas, false), table(Format::Stata, false));
    let col = |width: usize, kind| column(0, width as u32, kind);
    let text = |l: &Layout, cell: &[u8]| l.value(&col(cell.len(), Kind::Text), cell);
    assert_eq!(text(&sas, b"n\xe9 "), text(&sas, b"n\xe9     "));
    assert_ne!(text(&sas, b"n\xe9 "), text(&sas, b"n\xe8 "));
    assert_eq!(text(&stata, b"n\xe9\0x"), text(&stata, b"n\xe9"));
    assert_ne!(text(&stata, b"n \0"), text(&stata, b"n\0\0"));
    // Numbers of another type and width, and a zero with a sign.
    let number = |l: &Layout, kind, cell: &[u8]| l.value(&col(cell.len(), kind), cell);
    let double = |v: f64| number(&stata, Kind::Double, &v.to_le_bytes());
    assert_eq!(double(5.0), number(&stata, Kind::Int, &[5]));
    assert_eq!(double(5.0), number(&stata, Kind::Date, &[5, 0]));
    assert_eq!(
        double(5.0),
        number(&sas, Kind::DateTime, &5f64.to_le_bytes())
    );
    assert_eq!(double(0.0), double(-0.0));
    assert_ne!(
        double(0.1),
        number(&stata, Kind::Float, &0.1f32.to_le_bytes())
    );
    assert_ne!(double(1.0), double(1.0 + f64::EPSILON));
    // Two times that read the same, and what is said instead.
    let (a, b) = (1000f64.to_le_bytes(), 1000.25f64.to_le_bytes());
    let time = col(8, Kind::Millis);
    assert_eq!(stata.show(&time, &a), stata.show(&time, &b));
    assert_ne!(stata.value(&time, &a), stata.value(&time, &b));
    assert_eq!(stata.exact(&time, &b), "1000.25");
    assert_eq!(stata.exact(&col(3, Kind::Text), b"n \0"), "\"n \"");
    assert_eq!(named(b"n\xe9 "), "n\\xe9");
    assert_ne!(named(b"n\xe9"), named(b"n\\xe9"));
    assert_ne!(named(b"n\xe9"), named(b"n\xe8"));
}

#[test]
fn refuses_other_files() {
    for file in [
        &b""[..],
        b"<",
        b"<stata_dta>",
        &[0; 5000],
        &[114, 1, 1, 0, 0, 9],
    ] {
        assert!(open(file).is_none());
    }
    assert!(Layout::read(1 << 40, |_, _| Err(crate::bad("no"))).is_none());
}

/// Counts the tables below the directory in DVN_TABLES that are accepted, and looks at
/// pages of a sample of them. Prints counts only.
#[test]
#[ignore = "needs a directory of tables"]
fn survey() {
    use std::{
        collections::BTreeMap,
        fs::File,
        io::{Read, Seek, SeekFrom},
    };
    let root = std::env::var_os("DVN_TABLES").expect("DVN_TABLES names a directory");
    let (mut open, mut files) = (vec![std::path::PathBuf::from(root)], vec![]);
    while let Some(dir) = open.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let end = path
                .extension()
                .map(|e| e.to_ascii_lowercase().to_string_lossy().into_owned());
            match end.as_deref() {
                _ if entry.file_type().is_ok_and(|t| t.is_dir()) => open.push(path),
                Some("sas7bdat" | "dta") => files.push(path),
                _ => {}
            }
        }
    }
    // In an order that is the same every time and unlike that of the names.
    files.sort_by_key(|p| *blake3::hash(p.to_string_lossy().as_bytes()).as_bytes());
    let mut counts = BTreeMap::<String, u64>::new();
    let (mut sampled, mut good, mut most, mut bytes) = (0, 0, 0, 0);
    for path in files {
        let mut file = File::open(path).unwrap();
        let size = file.metadata().unwrap().len();
        let (mut reads, mut total) = (0, 0);
        let mut read = |out: &mut [u8], at: u64| {
            reads += 1;
            total += out.len() as u64;
            file.seek(SeekFrom::Start(at))?;
            Ok(file.read_exact(out)?)
        };
        let mut head = Head::new(size, &mut read);
        let answer = match crate::table::sas::layout(&mut head) {
            Err("not a SAS file") => crate::table::stata::layout(&mut head),
            answer => answer,
        };
        most = most.max(reads);
        bytes = bytes.max(total);
        let l = match answer {
            Err(why) => {
                *counts.entry(format!("refused: {why}")).or_default() += 1;
                continue;
            }
            Ok(l) => l,
        };
        check(&l);
        *counts
            .entry(format!("accepted {:?}", l.format))
            .or_default() += 1;
        let rest = l.rows - l.start_row;
        if l.format != Format::Sas || rest == 0 || sampled == 100 {
            continue;
        }
        sampled += 1;
        let per_page = u64::from(l.per_page);
        let last = (rest - 1) / per_page;
        good += u64::from([0, last / 2, last].into_iter().all(|page| {
            let mut d = vec![0; l.page as usize];
            file.seek(SeekFrom::Start(l.start + page * u64::from(l.page)))
                .unwrap();
            file.read_exact(&mut d).unwrap();
            let short = |at| uint(l.big_endian, &d, l.lead as usize - at, 2).unwrap();
            let want = per_page.min(rest - page * per_page);
            short(8) & 0xf00 == 0x100 && short(6) == want && short(4) == 0
        }));
    }
    println!("{counts:#?}\npages as expected in {good} of {sampled}");
    println!("at most {most} reads and {bytes} bytes for a file");
}
