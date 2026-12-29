use super::*;

/// The changed rows of the first columns of two files.
fn differ(old: &[u8], new: &[u8]) -> Answer<(u64, Vec<Range<u64>>)> {
    with(old, |a| {
        with(new, |b| {
            let groups = 0..a.groups.len();
            compare((a, Mem(old), 0), (b, Mem(new), 0), groups, LIMIT)
                .unwrap()
                .map(|found| (found.changed, found.rows.rows))
        })
        .unwrap()
    })
    .unwrap()
}

#[test]
fn equal_values_of_other_types_are_equal() {
    let one = |c: Column| file(&[c], &[1], false);
    let equal = |a: &Column, b: &Column| differ(&one(a.clone()), &one(b.clone())).unwrap().0 == 0;
    let short = |v| column("", Data::Short(vec![Some(v)]));
    let long = |v| column("", Data::Long(vec![Some(v)]));
    let double = |v| column("", Data::Double(vec![Some(v)]));
    let single = |v| column("", Data::Single(vec![Some(v)]));
    let bytes = |v: &[u8]| column("", Data::Bytes(vec![Some(v.into())]));
    let fixed = |v: &[u8]| column("", Data::Fixed(vec![Some(v.into())], v.len() as i32));
    let unsigned = |v| long(v).of(LogicalType::integer(64, false));
    let stamp = |v, unit| long(v).of(LogicalType::timestamp(false, unit));
    let old = |v| column("", Data::Old(vec![Some(v)]));
    let quiet = f64::from_bits(0xfff8_0000_0000_0001);
    for (a, b, same) in [
        (short(5), long(5), true),
        (short(5), long(6), false),
        (long(5), double(5.0), true),
        (long((1 << 53) + 1), double((1u64 << 53) as f64), false),
        (long(-1), unsigned(-1), false),
        (long(7), unsigned(7), true),
        (double(0.0), double(-0.0), true),
        (double(0.0), long(0), true),
        (double(-0.0), long(0), true),
        (double(f64::NAN), double(quiet), true),
        (double(f64::NAN), single(f32::NAN), true),
        (single(0.5), double(0.5), true),
        (single(0.1), double(0.1), false),
        (short(150).number(2), short(1500).number(3), true),
        (short(150).number(2), double(1.5), true),
        (short(10).number(2), double(0.1), false),
        (short(-300).number(2), long(-3), true),
        (short(-2).number(2), fixed(&[0xff, 0xfe]).number(2), true),
        (
            bytes(&[0xfe]).number(2),
            fixed(&[0xff, 0xff, 0xfe]).number(2),
            true,
        ),
        (
            bytes(&[0xff, 0x7e]).number(2),
            bytes(&[0x7e]).number(2),
            false,
        ),
        (bytes(b"5"), short(5), false),
        (bytes(b"ab"), bytes(b"ab").of(LogicalType::String), true),
        (bytes(b"ab"), fixed(b"ab"), true),
        (short(1).of(LogicalType::Date), short(1), false),
        (
            stamp(1, TimeUnit::MILLIS),
            stamp(1000, TimeUnit::MICROS),
            true,
        ),
        (
            stamp(1, TimeUnit::MILLIS),
            stamp(1, TimeUnit::MICROS),
            false,
        ),
        (
            stamp(i64::MAX, TimeUnit::MILLIS),
            stamp(i64::MAX, TimeUnit::NANOS),
            false,
        ),
        (
            stamp(1, TimeUnit::MILLIS),
            long(1).of(LogicalType::timestamp(true, TimeUnit::MILLIS)),
            true,
        ),
        (
            stamp(86_400_001, TimeUnit::MILLIS),
            old([1_000_000, 0, 2_440_589]),
            true,
        ),
        (old([0, 0, 0]), old([0, 0, 1]), false),
    ] {
        assert_eq!(equal(&a, &b), same);
        assert_eq!(equal(&b, &a), same);
    }
    // An empty text is no null.
    let null = column("", Data::Bytes(vec![None]));
    assert!(!equal(&bytes(b""), &null));
    assert!(!equal(&short(0), &column("", Data::Short(vec![None]))));
}

#[test]
fn stored_in_another_way_or_changed() {
    for c in all() {
        let mut plain = c.clone();
        plain.encoding = Some(Encoding::PLAIN);
        let old = file(&[plain.clone()], &[1000, 1000], false);
        let new = file(std::slice::from_ref(&c), &[1000, 1000], true);
        assert_eq!(differ(&old, &new), Ok((0, vec![])));
        let mut c = c;
        match &mut c.data {
            Data::Bool(v) => (v[0], v[1], v[1500]) = (None, Some(true), None),
            Data::Short(v) => (v[0], v[1], v[1500]) = (None, Some(3), None),
            Data::Long(v) => (v[0], v[1], v[1500]) = (None, Some(3), None),
            Data::Old(v) => (v[0], v[1], v[1500]) = (None, Some([3; 3]), None),
            Data::Single(v) => (v[0], v[1], v[1500]) = (None, Some(3.0), None),
            Data::Double(v) => (v[0], v[1], v[1500]) = (None, Some(3.0), None),
            Data::Bytes(v) => (v[0], v[1], v[1500]) = (None, Some(b"3".into()), None),
            Data::Fixed(v, _) => (v[0], v[1], v[1500]) = (None, Some(b"threes"[..5].into()), None),
        }
        let new = file(&[c], &[1000, 1000], true);
        assert_eq!(differ(&old, &new), Ok((3, vec![0..2, 1500..1501])));
    }
}

#[test]
fn damaged_pages_never_panic() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize % n
    };
    let mut refused = 0;
    for second in [false, true] {
        for c in all() {
            let good = file(&[c], &[ROWS], second);
            let end = with(&good, |f| f.chunk(0, 0).at.end).unwrap() as usize;
            for _ in 0..40 {
                let mut new = good.clone();
                for _ in 0..=next(3) {
                    let at = 4 + next(end - 4);
                    new[at] = match next(3) {
                        0 => 0xff,
                        1 => new[at] ^ 1 << next(8),
                        _ => next(256) as u8,
                    }
                }
                refused += usize::from(differ(&good, &new).is_err())
            }
        }
    }
    assert!(refused > 100)
}

#[test]
fn small_nested_values_share_one_buffer() {
    let mut part = column("x", Data::Long(vec![Some(1); 300]));
    part.nested = true;
    let bytes = file(&[part], &[300], false);
    with(&bytes, |footer| {
        let mut rows = Rows::new(footer, Mem(&bytes), cells(footer), (6000, LIMIT));
        let first = rows.show(0, 0, false).unwrap().unwrap();
        assert_eq!(first.as_deref(), Some(r#"{"x":1}"#));
        assert!(rows.batch(0).is_some());
        assert_eq!(rows.show(299, 0, false).unwrap().unwrap(), first);
    })
    .unwrap()
}

#[test]
fn pages_cannot_ask_for_memory() {
    let mut c = column("", Data::Bytes(vec![Some(vec![])]));
    c.required = true;
    let c = with(&file(&[c], &[1], false), |footer| Cells::of(footer, 0));
    let c = c.unwrap().unwrap();
    let head = |values, encoding| Head {
        kind: 0,
        size: 100,
        stored: 100,
        values,
        encoding,
        second: None,
        rows: None,
        levels: (3, 3),
        packed: false,
    };
    // Blocks of 128 numbers in 4 parts, 2^31 - 1 numbers, all of them zero.
    let list = Bytes::from_static(&[0x80, 1, 4, 0xff, 0xff, 0xff, 0xff, 7, 0]);
    let most = i32::MAX as u64;
    assert_eq!(head(most, 6).check(&c, &list, false, LIMIT), Err(DAMAGED));
    let few = Bytes::from_static(&[0x80, 1, 4, 2, 0, 0, 0, 0, 0, 0]);
    assert_eq!(differences(&few), Some((2, 10)));
    assert_eq!(head(3, 6).check(&c, &few, false, LIMIT), Err(DAMAGED));
    assert_eq!(head(2, 6).check(&c, &few, false, LIMIT), Ok((STEP, None)));
    assert_eq!(head(2, 8).check(&c, &few, false, LIMIT), Err(DAMAGED));
    // A text of one byte, one that is longer by so many (doubled, and less one if
    // negative), and two bytes for both.
    for (longer, sound) in [(0, Ok((STEP, None))), (2, Err(DAMAGED)), (3, Err(DAMAGED))] {
        let texts = vec![0x80, 1, 4, 2, 2, longer, 0, 0, 0, 0, b'a', b'b'];
        let found = head(2, 6).check(&c, &texts.into(), false, LIMIT);
        assert_eq!(found, sound)
    }
    // Compressed zeros that go on for longer than the page.
    let zeros = vec![0; 1 << 20];
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    std::io::Write::write_all(&mut gzip, &zeros).unwrap();
    let mut zstd = vec![0; 1 << 20];
    let n = zstd_safe::compress(&mut zstd[..], &zeros, 1).unwrap();
    let brotli = vec![91, 255, 255, 15, 64, 2, 32, 30, 11, 36, 247, 254, 1];
    for (codec, bytes) in [
        (2, gzip.finish().unwrap()),
        (4, brotli),
        (6, zstd[..n].to_vec()),
    ] {
        let unpacked = |n| unpack(codec, &bytes, &mut vec![1; n], &mut None);
        assert_eq!(unpacked(1 << 20), Ok(()));
        assert_eq!(unpacked(1000), Err(DAMAGED));
        assert_eq!(unpacked((1 << 20) + 1), Err(DAMAGED));
        let mut trailing = bytes;
        trailing.push(0);
        assert_eq!(
            unpack(codec, &trailing, &mut vec![1; 1 << 20], &mut None),
            Err(DAMAGED)
        );
    }
    assert_eq!(unpack(3, &[], &mut [], &mut None), Err(PACKED));
}
