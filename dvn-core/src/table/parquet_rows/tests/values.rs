use super::*;

#[test]
fn every_type_and_encoding_is_read() {
    let columns = all();
    for (second, groups) in [(false, &[ROWS][..]), (true, &[700, 0, 1, 1299])] {
        let bytes = file(&columns, groups, second);
        let expected: Vec<_> = columns.iter().map(expected).collect();
        let row =
            |n: usize| -> Vec<u8> { expected.iter().flat_map(|c| c[n].iter().copied()).collect() };
        with(&bytes, |footer| {
            // Whether pages are kept makes no difference, nor does the order of reading.
            for most in [0, 5000, usize::MAX] {
                let room = (most, LIMIT);
                let mut rows = Rows::new(footer, Mem(&bytes), cells(footer), room);
                assert_eq!(rows.width(), row(0).len());
                let mut into = Vec::new();
                for (from, to) in [(0, 2000), (0, 10), (5, 900), (1990, 2000), (301, 302)] {
                    rows.read(from as u64..to as u64, &mut into)
                        .unwrap()
                        .unwrap();
                    let expected: Vec<u8> = (from..to).flat_map(row).collect();
                    assert!(into == expected, "{from}..{to}");
                    assert!(rows.held <= most);
                }
                assert_eq!(rows.read(1999..2001, &mut into).unwrap(), Err(DAMAGED));
            }
        })
        .unwrap();
    }
}

#[test]
fn values_are_written_for_a_person() {
    let units = |utc, unit| LogicalType::timestamp(utc, unit);
    let long = |v: i64| Data::Long(vec![Some(v), None]);
    let bytes = |v: &[u8]| Data::Bytes(vec![Some(v.into()), None]);
    let fixed = |v: &[u8]| Data::Fixed(vec![Some(v.into()), None], v.len() as i32);
    let short = |v: i32| Data::Short(vec![Some(v), None]);
    let mut old = column("", fixed(&[1, 0, 0, 0, 2, 0, 0, 0, 3, 0, 0, 0]));
    old.converted = ConvertedType::INTERVAL;
    let double = |v| Data::Double(vec![Some(v), None]);
    let single = Data::Single(vec![Some(0.1), None]);
    let exact = format!("{:.0}", 1e300);
    let cases = [
        (
            column("", Data::Bool(vec![Some(true), None])),
            "true",
            "true",
        ),
        (column("", short(-5)), "-5", "-5"),
        (
            column("", short(-1)).of(LogicalType::integer(32, false)),
            "4294967295",
            "4294967295",
        ),
        (
            column("", long(-1)).of(LogicalType::integer(64, false)),
            "18446744073709551615",
            "18446744073709551615",
        ),
        (
            column("", double(0.1)),
            "0.1",
            "0.1000000000000000055511151231257827021181583404541015625",
        ),
        (column("", single), "0.1", "0.100000001490116119384765625"),
        (column("", double(-0.0)), "-0", "0"),
        (column("", double(1e300)), "1e300", &exact),
        (column("", double(f64::NAN)), "NaN", "NaN"),
        (column("", short(-5)).number(2), "-0.05", "-0.05"),
        (column("", short(1500)).number(3), "1.500", "1.500"),
        (
            column("", fixed(&[0xff, 0xff, 0xfe, 0x0c])).number(2),
            "-5.00",
            "-5.00",
        ),
        (
            column("", short(-1)).of(LogicalType::Date),
            "1969-12-31",
            "1969-12-31",
        ),
        (
            column("", short(i32::MAX)).of(LogicalType::Date),
            "2147483647 days",
            "2147483647 days",
        ),
        (
            column("", long(1_500_000)).of(LogicalType::time(true, TimeUnit::MICROS)),
            "00:00:01.5",
            "00:00:01.5",
        ),
        (
            column("", long(-1)).of(units(false, TimeUnit::NANOS)),
            "1969-12-31 23:59:59.999999999",
            "1969-12-31 23:59:59.999999999",
        ),
        (
            column("", long(951_782_400_000)).of(units(true, TimeUnit::MILLIS)),
            "2000-02-29 00:00:00Z",
            "2000-02-29 00:00:00Z",
        ),
        (
            column("", Data::Old(vec![Some([1000, 0, 2_440_589]), None])),
            "1970-01-02 00:00:00.000001",
            "1970-01-02 00:00:00.000001",
        ),
        (
            column("", bytes(b"n\xe9\n")).of(LogicalType::String),
            "n\\xe9\\n",
            "\"n\\xe9\\n\"",
        ),
        (
            column("", fixed(&[0x12; 16])).of(LogicalType::Uuid),
            "12121212-1212-1212-1212-121212121212",
            "12121212-1212-1212-1212-121212121212",
        ),
        (
            column("", fixed(&[0, 0x3e])).of(LogicalType::Float16),
            "1.5",
            "1.5",
        ),
        (old, "1 months 2 days 3 ms", "1 months 2 days 3 ms"),
    ];
    for (column, plain, exact) in cases {
        let bytes = file(&[column], &[2], false);
        with(&bytes, |footer| {
            let room = (usize::MAX, LIMIT);
            let mut rows = Rows::new(footer, Mem(&bytes), cells(footer), room);
            let mut show = |row, exact| rows.show(row, 0, exact).unwrap().unwrap();
            assert_eq!(show(0, false).as_deref(), Some(plain));
            assert_eq!(show(1, false), None);
            assert_eq!(show(0, true).as_deref(), Some(exact));
        })
        .unwrap();
    }
}
