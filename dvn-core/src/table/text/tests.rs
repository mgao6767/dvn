use super::*;

fn shape(delimiter: u8, columns: u16, crlf: bool) -> Text {
    Text {
        delimiter,
        columns,
        crlf,
    }
}

/// Numbers that only look random.
struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) as usize % sides
    }
    fn shape(&mut self) -> Text {
        shape(b',', 2 + self.roll(4) as u16, self.roll(2) == 1)
    }
    fn text(&mut self, most: usize) -> Vec<u8> {
        // Few of the rarer bytes, or hardly any line would be regular.
        let alphabet = [&b"a,\n\r\""[..], b"aaa,,,,\n\n", b"aa,,,,\"\"\n"][self.roll(3)];
        let lines = self.roll(2) == 1;
        let mut text = Vec::new();
        for _ in 0..self.roll(most + 1) {
            match alphabet[self.roll(alphabet.len())] {
                b'\n' if lines => text.extend(b"\r\n"),
                b => text.push(b),
            }
        }
        text
    }
}

/// What `split` must return, written for clarity and not for speed.
fn slow(shape: &Text, raw: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let mut columns = vec![Vec::new(); shape.columns.into()];
    let (mut odd, mut runs) = (Vec::new(), vec![(0, 0)]);
    for line in raw.split_inclusive(|b| *b == b'\n') {
        let mut fields = vec![Vec::new()];
        let mut quoted = false;
        for b in line {
            quoted ^= *b == b'"';
            if *b == shape.delimiter && !quoted {
                fields.push(Vec::new())
            } else {
                fields.last_mut().unwrap().push(*b)
            }
        }
        let end: &[u8] = if shape.crlf { b"\r\n" } else { b"\n" };
        if fields.len() == columns.len() && line.ends_with(end) {
            let last = fields.last_mut().unwrap();
            last.truncate(last.len() - end.len());
            for (column, field) in columns.iter_mut().zip(fields) {
                column.extend(field);
                column.push(b'\n')
            }
            runs.last_mut().unwrap().1 += 1
        } else {
            if runs.last().unwrap().1 != 0 {
                runs.push((0, 0))
            }
            runs.last_mut().unwrap().0 += line.len() as u64;
            odd.extend(line)
        }
    }
    runs.retain(|run| *run != (0, 0));
    let mut side = Vec::new();
    varint(runs.len() as u64, &mut side);
    for (odd, rows) in runs {
        varint(odd, &mut side);
        varint(rows, &mut side)
    }
    columns.push(odd);
    (columns.concat(), side)
}

/// Split and join, and return the number of regular lines.
fn round(shape: &Text, raw: &[u8]) -> usize {
    let split = shape.split(raw);
    let (bytes, stored) = slow(shape, raw);
    assert_eq!(split.bytes[..], bytes, "{shape:?} {raw:?}");
    assert_eq!(split.side, stored, "{shape:?} {raw:?}");
    let mut r = Reader(&split.side);
    let side = shape.side(&mut r, raw.len()).unwrap();
    r.end().unwrap();
    assert_eq!(side.bytes(), split.bytes.len());
    assert_eq!(shape.join(&side, &split.bytes).unwrap()[..], *raw);
    side.rows
}

#[test]
fn stored_bytes_stay_as_they_are() {
    let commas = shape(b',', 2, false);
    let split = commas.split(b"a,b\nodd\n\"x,y\",2\n,\nz");
    assert_eq!(split.bytes[..], *b"a\n\"x,y\"\n\nb\n2\n\nodd\nz");
    assert_eq!(split.side, [3, 0, 1, 4, 2, 1, 0]);
    let mut stored = Vec::new();
    commas.write(&mut stored);
    assert_eq!(stored, [b',', 0, 2]);

    let windows = shape(b';', 300, true);
    let row = [&[b';'; 299][..], b"x\r\n"].concat();
    let split = windows.split(&[&row[..], b"c;d\n"].concat());
    assert_eq!(split.bytes[..], [&[b'\n'; 299][..], b"x\nc;d\n"].concat());
    assert_eq!(split.side, [2, 0, 1, 4, 0]);
    stored.clear();
    windows.write(&mut stored);
    assert_eq!(stored, [b';', 1, 0xac, 2]);
}

#[test]
fn any_bytes_come_back() {
    let mut dice = Dice(0x1234_5678_9abc_def1);
    let mut rows = 0;
    for n in 0..24_000 {
        let most = if n % 4 == 0 { 300 } else { 24 };
        let text = dice.text(most);
        rows += round(&dice.shape(), &text)
    }
    assert!(rows > 10_000, "only {rows} regular lines");
    for delimiter in [0, b'a', 200, 255] {
        let bytes: Vec<u8> = (0..3000)
            .map(|_| [delimiter, b'\n', 0, 200, 128, 1][dice.roll(6)])
            .collect();
        assert!(round(&shape(delimiter, 2, false), &bytes) > 0)
    }
}

#[test]
fn lines_of_every_kind_come_back() {
    let cases: [(&[u8], usize, usize); 12] = [
        (b"", 0, 0),
        (b"cut\n1,2\n3,4\n5", 2, 0),
        (b"1,\"a,b\"\n2,c\n", 2, 0),
        (b"1,\"a\nb\"\n2,c\n", 2, 0),
        (b"1,2\n1,2,3\n1\n\n4,5\n", 2, 0),
        (b"1,\"2\n3,4\n\"5,6\n7,8\n", 3, 0),
        (b"1,2\r\n3,4\n5,6\r\n", 3, 2),
        (b"1,2\r\r\n\r\n,\r\n", 2, 2),
        (b"no\nfields\n\nhere\n", 0, 0),
        (b"1,2\n3,4", 1, 0),
        (b"1,2\r\n3,4\r", 1, 1),
        (b"\n", 0, 0),
    ];
    for (raw, lf, crlf) in cases {
        assert_eq!(round(&shape(b',', 2, false), raw), lf, "{raw:?}");
        assert_eq!(round(&shape(b',', 2, true), raw), crlf, "{raw:?}")
    }
    // A quote stays open across blocks, and long fields take the other way to copy.
    let long = [&[b'a'; 70][..], b",\"", &[b','; 200], b"\",b\n"].concat();
    assert_eq!(round(&shape(b',', 3, false), &long.repeat(3)), 3);
    // A line feed that is the last byte of a block closes a quote as well.
    let edge = [&b"\""[..], &[b','; 62], b"\n1,2\n"].concat();
    assert_eq!(round(&shape(b',', 2, false), &edge), 1);
}

#[test]
fn damage_is_refused_or_keeps_the_length() {
    let mut dice = Dice(0xfeed_beef_1234_5677);
    let mut joined = 0;
    for _ in 0..20_000 {
        let (shape, raw) = (dice.shape(), dice.text(60));
        let split = shape.split(&raw);
        let (mut bytes, mut stored) = (split.bytes.to_vec(), split.side);
        let mut len = raw.len();
        match dice.roll(5) {
            0 => len = dice.roll(80),
            1 => stored.truncate(dice.roll(stored.len())),
            2 | 3 => {
                let at = dice.roll(stored.len());
                stored[at] = [0, 1, 2, 3, 127, 128, 255][dice.roll(7)]
            }
            _ => {}
        }
        if !bytes.is_empty() {
            let at = dice.roll(bytes.len());
            bytes[at] = b"a\n,"[dice.roll(3)]
        }
        let Ok(side) = shape.side(&mut Reader(&stored), len) else {
            continue;
        };
        assert!(side.bytes() <= len);
        // The caller compares the lengths, but `join` must not rely on it.
        let fits = side.bytes() == bytes.len();
        if let Ok(out) = shape.join(&side, &bytes) {
            assert!(fits);
            assert_eq!(out.len(), len);
            joined += 1
        }
        bytes.resize(side.bytes(), b'\n');
        if let Ok(out) = shape.join(&side, &bytes) {
            assert_eq!(out.len(), len)
        }
        // A side that was read for another shape.
        let _ = dice.shape().join(&side, &bytes);
    }
    assert!(joined > 1000, "only {joined} joined")
}

#[test]
fn runs_that_cannot_be_are_refused() {
    let side = |shape: &Text, runs: &[u64], len| {
        let mut stored = Vec::new();
        runs.iter().for_each(|n| varint(*n, &mut stored));
        shape.side(&mut Reader(&stored), len).map(|side| side.rows)
    };
    let (lf, crlf) = (shape(b',', 3, false), shape(b',', 3, true));
    assert_eq!(side(&lf, &[0], 0).unwrap(), 0);
    assert_eq!(side(&lf, &[1, 0, 2], 6).unwrap(), 2);
    assert_eq!(side(&crlf, &[1, 0, 2], 8).unwrap(), 2);
    assert_eq!(side(&lf, &[2, 5, 1, 4, 0], 12).unwrap(), 1);
    let refused: [(&Text, &[u64], usize); 15] = [
        (&lf, &[0], 1),
        (&lf, &[1, 0, 2], 5),
        (&crlf, &[1, 0, 2], 7),
        (&lf, &[1, 0, 0], 0),
        (&lf, &[1, 4, 0], 5),
        (&lf, &[1, 6, 0], 5),
        (&lf, &[2, 1, 0, 1, 1], 9),
        (&lf, &[2, 0, 1, 0, 1], 9),
        (&lf, &[2, 0, 1, 0, 0], 9),
        (&lf, &[2, 0, 1], 9),
        (&lf, &[1, 0, u64::MAX], 9),
        (&lf, &[1, 0, u64::MAX / 3 + 1], 9),
        (&lf, &[2, 1, u64::MAX, 1, 1], 9),
        (&lf, &[2, u64::MAX, 1, 1, 1], 9),
        (&lf, &[u64::MAX, 0, 1], 9),
    ];
    for (shape, runs, len) in refused {
        assert!(side(shape, runs, len).is_err(), "{runs:?} for {len}")
    }
}

#[test]
fn shapes_are_checked() {
    for good in [
        shape(b',', 2, false),
        shape(b'\t', 4096, true),
        shape(0, 9, false),
    ] {
        let mut stored = Vec::new();
        good.write(&mut stored);
        let mut r = Reader(&stored);
        assert_eq!(Text::read(&mut r).unwrap(), good);
        r.end().unwrap();
        assert!(Text::read(&mut Reader(&stored[..stored.len() - 1])).is_err())
    }
    for wrong in [
        &[b'\n', 0, 2][..],
        &[b'\r', 0, 2],
        &[b'"', 0, 2],
        &[b',', 2, 2],
        &[b',', 0, 0],
        &[b',', 0, 1],
        &[b',', 0, 0x81, 32],
        &[b',', 0, 0x82, 0x80, 4],
        &[b',', 0, 0x82, 0],
    ] {
        assert!(Text::read(&mut Reader(wrong)).is_err(), "{wrong:?}")
    }
}

#[test]
fn shapes_are_guessed() {
    let table = |line: fn(usize) -> String| (0..400).map(line).collect::<String>();
    let commas = table(|n| format!("{n},\"b, {n}\",{},x;y\n", n * 7));
    assert_eq!(detect(commas.as_bytes()), Some(shape(b',', 4, false)));
    // It need not start or end with a line, and a stretch of something else is fine.
    let mixed = [&commas[3..], &"free text\n".repeat(200), &commas].concat();
    assert_eq!(detect(mixed.as_bytes()), Some(shape(b',', 4, false)));
    let tabs = table(|n| format!("{n}\ta,b\t\r\n"));
    assert_eq!(detect(tabs.as_bytes()), Some(shape(b'\t', 3, true)));
    let tie = table(|n| format!("{n};a,b\n"));
    assert_eq!(detect(tie.as_bytes()), Some(shape(b',', 2, false)));
    let bars = table(|n| format!("{n}|a|b\n"));
    assert_eq!(detect(bars.as_bytes()), Some(shape(b'|', 3, false)));
    assert_eq!(
        detect("a,b\n".repeat(9).as_bytes()),
        Some(shape(b',', 2, false))
    );
    assert_eq!(detect("a,b\n".repeat(8).as_bytes()), None);

    let wide = |n: usize| [&",".repeat(n - 1), "\n"].concat().repeat(20);
    assert_eq!(
        detect(wide(4096).as_bytes()),
        Some(shape(b',', 4096, false))
    );
    assert_eq!(detect(wide(4097).as_bytes()), None);

    let prose = "It was late, and the lamp was low.\nNobody spoke\n\
                 for a while; then, at last, the door,\nold as it was, opened,\n\
                 and in came the cat.\n\n"
        .repeat(30);
    assert_eq!(detect(prose.as_bytes()), None);
    assert_eq!(detect(include_bytes!("../mod.rs")), None);
    assert_eq!(detect(include_bytes!("../../buffer.rs")), None);
    let binary: Vec<u8> = (0..9000u32).map(|n| ((n * n) >> 5) as u8).collect();
    assert_eq!(detect(&binary), None);
    assert_eq!(detect(&vec![b'a'; 1 << 20]), None);
    assert_eq!(detect(b""), None);
}
