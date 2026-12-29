use super::*;

#[test]
fn unpacks_every_command() {
    let abc: Vec<u8> = (0..17_000).map(|n| (n * 7 % 251) as u8).collect();
    let runs = |d: &[&[u8]], want: &[u8]| {
        let d = d.concat();
        assert_eq!(unpacked(Scheme::Runs, &d, want.len()).unwrap(), want);
        // Too much, too little, or an end in the middle of a command.
        assert_eq!(unpacked(Scheme::Runs, &d, want.len() + 1), None);
        assert_eq!(unpacked(Scheme::Runs, &d, want.len() - 1), None);
        assert_eq!(unpacked(Scheme::Runs, &d[..d.len() - 1], want.len()), None);
    };
    for (head, len) in [
        (&[0x00, 0][..], 64),
        (&[0x02, 5], 64 + 512 + 5),
        (&[0x0f, 0xff], 4159),
        (&[0x10, 0], 4160),
        (&[0x1f, 0xff], 8255),
        (&[0x20, 0], 8256),
        (&[0x2f, 0xff], 12_351),
        (&[0x30, 0], 12_352),
        (&[0x3f, 0xff], 16_447),
        (&[0x80], 1),
        (&[0x8f], 16),
        (&[0x90], 17),
        (&[0x9f], 32),
        (&[0xa0], 33),
        (&[0xaf], 48),
        (&[0xb0], 49),
        (&[0xbf], 64),
    ] {
        runs(&[head, &abc[..len]], &abc[..len])
    }
    for (d, byte, len) in [
        (&[0x40, 0, 9][..], 9, 18),
        (&[0x4f, 0xff, 9], 9, 4113),
        (&[0x50, 0], b'@', 17),
        (&[0x5f, 0xff], b'@', 4112),
        (&[0x60, 0], b' ', 17),
        (&[0x61, 2], b' ', 275),
        (&[0x6f, 0xff], b' ', 4112),
        (&[0x70, 0], 0, 17),
        (&[0x7f, 0xff], 0, 4112),
        (&[0xc0, 9], 9, 3),
        (&[0xcf, 9], 9, 18),
        (&[0xd0], b'@', 2),
        (&[0xdf], b'@', 17),
        (&[0xe0], b' ', 2),
        (&[0xef], b' ', 17),
        (&[0xf0], 0, 2),
        (&[0xff], 0, 17),
    ] {
        runs(&[d], &vec![byte; len])
    }
    runs(&[&[0x81, 1, 2, 0xf0, 0xc1, 7]], &[1, 2, 0, 0, 7, 7, 7, 7]);
    let ross = |d: &[u8], want: &[u8]| {
        assert_eq!(unpacked(Scheme::Ross, d, want.len()).unwrap(), want);
        assert_eq!(unpacked(Scheme::Ross, d, want.len() + 1), None);
        assert_eq!(unpacked(Scheme::Ross, d, want.len() - 1), None);
        assert_eq!(unpacked(Scheme::Ross, &d[..d.len() - 1], want.len()), None);
    };
    ross(&[0, 0, 1, 2, 3], &[1, 2, 3]);
    ross(&[0x80, 0, 0x00, 9], &[9; 3]);
    ross(&[0x80, 0, 0x0f, 9], &[9; 18]);
    ross(&[0x80, 0, 0x10, 0, 9], &[9; 19]);
    ross(&[0x80, 0, 0x1f, 0xff, 9], &[9; 4114]);
    // Three bytes, then the same again, and 15 of 18 bytes that are further back.
    ross(&[0x10, 0, 1, 2, 3, 0x30, 0], &[1, 2, 3, 1, 2, 3]);
    let long = [
        &[0, 0][..],
        &abc[..16],
        &[0x20, 0],
        &abc[16..18],
        &[0xff, 0],
    ]
    .concat();
    ross(&long, &[&abc[..18], &abc[..15]].concat());
    // The longest copy, and the furthest.
    let d = [&[0xc0, 0][..], &[0x1f, 0xff, 9], &[0x2f, 0xff, 0xff]].concat();
    ross(&d, &[9; 4114 + 271]);
    // Copies of what is not there, or not there yet.
    for back in [&[0x31, 0][..], &[0x40, 0], &[0x20, 0, 0], &[0xff, 0xff]] {
        let d = [&[0x10, 0, 1, 2, 3][..], back].concat();
        (0..30).for_each(|len| assert_eq!(unpacked(Scheme::Ross, &d, len), None));
    }
}

#[test]
fn unpacks_what_the_writers_pack() {
    for seed in 0..100u32 {
        let mut x = blake3::Hasher::new()
            .update(&seed.to_le_bytes())
            .finalize_xof();
        let mut d = Vec::new();
        while d.len() < 20_000 && (d.is_empty() || seed % 5 != 0) {
            let mut b = [0; 6];
            x.fill(&mut b);
            let len = (1 + usize::from(b[1])) << (b[2] % 8);
            match b[0] % 8 {
                0 => d.resize(d.len() + len, [0, b' ', b'@', b[3]][usize::from(b[3] % 4)]),
                1..3 if !d.is_empty() => {
                    let from = usize::from(b[4]) << 5 | usize::from(b[5]);
                    let from = from % d.len();
                    d.extend_from_within(from..(from + len % 300).min(d.len()))
                }
                _ => {
                    let start = d.len();
                    d.resize(start + (len % 18_000).max(1), 0);
                    x.fill(&mut d[start..])
                }
            }
        }
        for (scheme, pack) in [
            (Scheme::Runs, pack_runs as fn(&[u8]) -> Vec<u8>),
            (Scheme::Ross, pack_ross),
        ] {
            // The search for copies takes long.
            let d = match scheme {
                Scheme::Runs => &d[..],
                Scheme::Ross => &d[..d.len().min(if seed % 20 == 1 { 6000 } else { 800 })],
            };
            assert!(unpacked(scheme, &pack(d), d.len()).unwrap() == d, "{seed}");
        }
    }
}

#[test]
fn finds_all_rows_of_all_kinds_of_files() {
    let rows: Vec<_> = (0..500).map(|n| SAMPLE.row(n)).collect();
    for s in all_kinds() {
        let rows: Vec<_> = (0..rows.len() as u64).map(|n| s.row(n)).collect();
        for plainly in [(|_| false) as Plainly, |_| true, MIXED] {
            let file = file(&s, &rows, plainly);
            assert!(crate::table::layout::tests::open(&file).is_none());
            let packed = packed(&file);
            assert_eq!(
                packed.count(&mut mem(&file), 0..packed.pages).unwrap(),
                Some(500)
            );
            assert_eq!(packed.tail < packed.layout.size, s.amended);
            let mut text = mem(&file);
            let mut reader = Reader::new(&packed, &mut text);
            let counts = reader.number(std::iter::once(packed.first..packed.pages), |p, pages| {
                let mut text = mem(&file);
                let pages = pages.iter();
                pages.map(|part| p.count(&mut text, part.clone())).collect()
            });
            assert_eq!(counts.unwrap(), Some(vec![500]));
            let mut found = Vec::new();
            assert!(reader.read(0..500, &mut found).unwrap());
            assert!(found == rows.concat());
            for (from, to) in [(499, 500), (0, 1), (77, 300), (76, 78), (200, 200)] {
                assert!(reader.read(from..to, &mut found).unwrap());
                assert!(found == rows[from as usize..to as usize].concat());
            }
            assert!(!reader.read(499..501, &mut found).unwrap());
        }
    }
}

#[test]
fn counting_rows_reads_the_page_header_once() {
    for sample in all_kinds() {
        let rows: Vec<_> = (0..500).map(|n| sample.row(n)).collect();
        let file = file(&sample, &rows, MIXED);
        let packed = packed(&file);
        let mut text = crate::table::test_data::Mem(file, 0);
        let (mut bytes, mut places) = (Vec::new(), Vec::new());
        for whole in [true, false] {
            let mut count = 0;
            text.1 = 0;
            let mut kept = 0;
            for page in 0..packed.pages {
                packed
                    .load(&mut text, page, whole, &mut bytes, &mut places)
                    .unwrap()
                    .unwrap();
                let start = packed.place(page) as usize;
                assert_eq!(bytes, text.0[start..start + bytes.len()]);
                kept += bytes.len();
                count += places.len();
            }
            assert_eq!(count, rows.len());
            assert_eq!(text.1, kept);
        }
    }
}
