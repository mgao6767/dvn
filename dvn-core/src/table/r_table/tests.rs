use super::*;
use crate::table::test_data::Pieces;
use std::io::Write;

/// Written by R 4.5.1, not packed. It has every kind of column, and most of the forms in
/// which R keeps a vector, such as numbers that are yet to become texts.
const FRAME: &[u8] = include_bytes!("../files/frame.rds");
fn packed(bytes: &[u8]) -> Vec<u8> {
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    out.write_all(bytes).unwrap();
    out.finish().unwrap()
}
/// All values of a file as text, or why there are none.
fn values(file: &[u8]) -> Answer<Vec<Vec<String>>> {
    let mut all = Vec::new();
    let mut job = |rows: &mut dyn diff::Rows| {
        for row in 0..rows.count().min(9) {
            let columns = 0..rows.columns().len();
            all.push(
                columns
                    .map(|c| rows.show(row, c, &[]))
                    .collect::<Result<_>>()?,
            )
        }
        Ok(())
    };
    let open = |_| Ok(Pieces(file));
    single(file.len() as u64, &open, &mut job).unwrap()?;
    Ok(all)
}
fn compared(old: &[u8], new: &[u8], threads: usize) -> std::result::Result<String, String> {
    let open = |which: bool| Ok(Pieces(if which { new } else { old }));
    let sizes = (old.len() as u64, new.len() as u64);
    let room = ((threads, 1 << 25), 16 << 20);
    let (told, line, below) = crate::report::tests::told(20, 200, |report| {
        describe(sizes, &open, room, report).unwrap()
    });
    told.map(|()| format!("{line}\n{below}"))
}
/// The same bytes with one piece replaced.
fn with(from: &[u8], to: &[u8]) -> Vec<u8> {
    let at = FRAME.windows(from.len()).position(|w| w == from).unwrap();
    [&FRAME[..at], to, &FRAME[at + from.len()..]].concat()
}
#[test]
fn every_kind_of_column_is_read() {
    let long = "a text that is longer than one cell";
    let not = diff::SKIPPED;
    let expected = [
        [
            "1",
            "0.5",
            "true",
            "é",
            "café",
            "7",
            "2024-02-28",
            "2024-02-28 12:30:00.5Z",
            "8",
            "1",
            "9007199254740992",
            not,
        ],
        [
            "2",
            "NA",
            "NA",
            long,
            "x",
            "9",
            "2024-02-29",
            "2024-02-28 12:31:00.5Z",
            "9",
            "2",
            "9218868437227407266",
            not,
        ],
        [
            "3",
            "NaN",
            "false",
            "NA",
            "NA",
            "7",
            "2024-03-01",
            "NA",
            "10",
            "3",
            "0",
            not,
        ],
    ];
    assert_eq!(values(FRAME).unwrap(), expected);
    assert_eq!(values(&packed(FRAME)).unwrap(), expected);
    assert!(r::is_r(FRAME) && r::is_r(&packed(FRAME)));
    assert!(!r::is_r(&packed(b"id,name\n1,x\n")) && !r::is_r(b"X\nid\n1"));
}
#[test]
fn changes_are_told_apart() {
    let same = compared(FRAME, &packed(FRAME), 1).unwrap();
    assert!(
        same.contains("0 changed") && same.contains("their stored bytes are the same: list"),
        "{same}"
    );
    let label = compared(FRAME, &with(b"Return", b"Profit"), 1).unwrap();
    assert!(
        label.contains("columns with other attributes: x (label)"),
        "{label}"
    );
    assert!(label.contains("0 changed"), "{label}");
    // Only the end of a long text, and the same text as Latin-1 and as UTF-8.
    let text = compared(FRAME, &with(b"than one cell", b"than one bell"), 2).unwrap();
    assert!(
        text.contains("1 changed") && text.contains("one cell->a text"),
        "{text}"
    );
    let latin = [&[0, 0, 0x40, 9, 0, 0, 0, 4][..], b"caf\xe9"].concat();
    let utf8 = [&[0, 0, 0x80, 9, 0, 0, 0, 5][..], "café".as_bytes()].concat();
    let other = compared(FRAME, &with(&latin, &utf8), 1).unwrap();
    assert!(other.contains("0 changed"), "{other}");
    let list = compared(FRAME, &with(b"\0\0\0\x01b\0\0", b"\0\0\0\x01c\0\0"), 1).unwrap();
    assert!(
        list.contains("and their stored bytes differ: list"),
        "{list}"
    );
    let class = with(b"data.frame", b"data.fresh");
    assert!(
        compared(FRAME, &class, 1)
            .unwrap_err()
            .contains("no data frame")
    );
}
#[test]
fn a_damaged_file_never_does_more_than_say_so() {
    let mut read = 0;
    for at in 0..FRAME.len() {
        assert!(values(&FRAME[..at]).is_err(), "cut at {at}");
        for bits in [1, 0x80, 0xff] {
            let mut bytes = FRAME.to_vec();
            bytes[at] ^= bits;
            read += usize::from(values(&bytes).is_ok());
            // Whatever it says, it says the same however many work on it.
            let told = compared(FRAME, &bytes, 1);
            assert_eq!(told, compared(FRAME, &bytes, 3), "{at}")
        }
    }
    assert!(read > FRAME.len() / 2, "{read}");
    // gzip knows every damage by its checksum.
    let whole = packed(FRAME);
    for at in 10..whole.len() {
        let mut bytes = whole.clone();
        bytes[at] ^= 4;
        assert!(values(&bytes).is_err(), "{at}")
    }
    assert!(values(&[&whole[..], b"more"].concat()).is_err());
}

/// The first byte may be the last one in a piece. Reaching the end
/// of the supplied bytes before the promised size simulates an I/O error.
struct Single<'a>(&'a [u8]);

impl Text for Single<'_> {
    fn after(&mut self, at: u64, _: u64) -> Result<&[u8]> {
        match self.0.get(at as usize) {
            Some(byte) => Ok(std::slice::from_ref(byte)),
            None => Err(std::io::Error::other("failed piece").into()),
        }
    }
    fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        unreachable!()
    }
    fn piece(&self, at: u64) -> (crate::format::Id, u64, u64) {
        crate::table::test_data::piece(self.0, at, 1)
    }
}

#[test]
fn plain_and_gzip_headers_can_span_pieces() {
    let gzip = packed(FRAME);
    for bytes in [FRAME, gzip.as_slice()] {
        let size = bytes.len() as u64;
        let mut file = Single(bytes);
        let probe = crate::table::probe::probe(&mut file, size).unwrap();
        assert_eq!(probe.format, Some(crate::table::probe::Known::Rds));
        let frame = answer(Frame::read(size, &mut file)).unwrap().unwrap();
        assert_eq!((frame.rows, frame.columns.len()), (3, 12));
    }
}

#[test]
fn a_damaged_stream_and_a_failed_read_are_different() {
    let gzip = packed(FRAME);
    let size = gzip.len() as u64;
    let cut = &gzip[..gzip.len() - 1];
    let short = answer(Frame::read(size - 1, &mut Single(cut)));
    assert!(matches!(short, Ok(Err(_))));
    for bytes in [&gzip[..1], cut] {
        let failed = answer(Frame::read(size, &mut Single(bytes)));
        assert!(matches!(failed, Err(e) if e.message.contains("failed piece")));
    }
}
