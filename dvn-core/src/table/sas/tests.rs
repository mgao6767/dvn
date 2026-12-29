use super::super::layout::tests::{cell, damage, open, put};

use super::*;
use crate::table::layout::Kind;

const SIZE: usize = 2048;

/// A small table: a number, a short number, a date and text.
#[derive(Clone, Copy, Debug)]
pub struct Sample {
    pub big: bool,
    pub wide: bool,
    pub rows: u64,
    /// Rows on the page that ends the header, or none and no such page.
    pub early: Option<u64>,
    pub amended: bool,
    pub mark: &'static [u8],
}

pub const SAMPLE: Sample = Sample {
    big: false,
    wide: true,
    rows: 100,
    early: Some(5),
    amended: true,
    mark: b"",
};

/// Name, format, start, width and type. The last bytes of a row belong to none.
const COLUMNS: [(&str, &str, u64, u64, u8); 4] = [
    ("value", "BEST", 0, 8, 1),
    ("day", "YYMMDDN", 8, 4, 1),
    ("name", "$", 15, 6, 2),
    ("small", "", 12, 3, 1),
];

pub const ROW: usize = 24;

impl Sample {
    pub fn int(&self) -> usize {
        if self.wide { 8 } else { 4 }
    }
    pub fn lead(&self) -> usize {
        if self.wide { 40 } else { 24 }
    }
    pub fn sign(&self, sign: i64, len: usize) -> Vec<u8> {
        let mut d = vec![0; len];
        put(&mut d, self.big, 0, sign as u64, self.int());
        d
    }
    pub fn row(&self, row: u64) -> [u8; ROW] {
        let mut d = [0; ROW];
        for (start, width, v) in [(0, 8, row as f64 / 4.0), (8, 4, row as f64), (12, 3, 7.0)] {
            let mut all = [0; 8];
            put(&mut all, self.big, 0, v.to_bits(), 8);
            let from = if self.big { 0 } else { 8 - width };
            d[start..start + width].copy_from_slice(&all[from..from + width]);
        }
        d[15..21].copy_from_slice(format!("r{row:<5}").as_bytes());
        d
    }
    fn page(&self, kind: u64, subs: &[Vec<u8>], rows: std::ops::Range<u64>) -> Vec<u8> {
        let (int, lead) = (self.int(), self.lead());
        let mut d = vec![0; SIZE];
        let count = subs.len() as u64;
        let blocks = count + rows.end - rows.start;
        put(&mut d, self.big, lead - 8, kind, 2);
        put(&mut d, self.big, lead - 6, blocks, 2);
        put(&mut d, self.big, lead - 4, count, 2);
        let (mut at, mut end) = (lead, SIZE);
        for sub in subs {
            end = (end - sub.len()) / 8 * 8;
            d[end..end + sub.len()].copy_from_slice(sub);
            put(&mut d, self.big, at, end as u64, int);
            put(&mut d, self.big, at + int, sub.len() as u64, int);
            at += 3 * int;
        }
        at = at.next_multiple_of(8);
        for row in rows {
            d[at..at + ROW].copy_from_slice(&self.row(row));
            at += ROW;
        }
        assert!(at <= end);
        d
    }
    pub fn subs(&self) -> Vec<Vec<u8>> {
        let (big, int) = (self.big, self.int());
        let mark = if self.wide {
            0xf7f7_f7f7 << 32
        } else {
            0xf7f7_f7f7
        };
        let mut size = self.sign(mark, 16 * int);
        put(&mut size, big, 5 * int, ROW as u64, int);
        put(&mut size, big, 6 * int, self.rows, int);
        let mark = if self.wide {
            0xf6f6_f6f6 << 32
        } else {
            0xf6f6_f6f6
        };
        let mut count = self.sign(mark, 3 * int);
        put(&mut count, big, int, 4, int);
        let mut words = self.sign(-3, 200);
        words[int + 12..][..self.mark.len()].copy_from_slice(self.mark);
        let mut names = self.sign(-1, 2 * int + 12 + 4 * 8);
        let mut places = self.sign(-4, 2 * int + 12 + 4 * (int + 8));
        let mut formats = vec![];
        let mut at = 28;
        for (i, (name, format, start, width, kind)) in COLUMNS.into_iter().enumerate() {
            let mut word = |out: &mut [u8], to: usize, word: &str| {
                words[int + at..][..word.len()].copy_from_slice(word.as_bytes());
                put(out, big, to + 2, at as u64, 2);
                put(out, big, to + 4, word.len() as u64, 2);
                at += word.len().next_multiple_of(4);
            };
            word(&mut names, int + 8 + 8 * i, name);
            let mut d = self.sign(-1026, 3 * int + 34);
            word(&mut d, 3 * int + 22, format);
            formats.push(d);
            let to = int + 8 + (int + 8) * i;
            put(&mut places, big, to, start, int);
            put(&mut places, big, to + int, width, 4);
            places[to + int + 6] = kind;
        }
        let mut subs = vec![size, count, words, names, places];
        subs.extend(formats);
        subs
    }
    pub fn write(&self) -> Vec<u8> {
        let shift = if self.wide { 4 } else { 0 };
        let mut out = vec![0; 1024];
        out[..16].copy_from_slice(&MAGIC);
        out[32] = if self.wide { 0x33 } else { 0x22 };
        out[35] = out[32];
        out[37] = u8::from(!self.big);
        put(&mut out, self.big, 196 + shift, 1024, 4);
        put(&mut out, self.big, 200 + shift, SIZE as u64, 4);
        let subs = self.subs();
        let mut row = 0;
        if let Some(early) = self.early {
            out.extend(self.page(0, &subs[..3], 0..0));
            out.extend(self.page(0x200, &subs[3..], 0..early));
            row = early;
        } else {
            out.extend(self.page(0, &subs, 0..0));
        }
        let per_page = ((SIZE - self.lead()) * 8 / (ROW * 8 + 1)) as u64;
        while row < self.rows {
            let end = self.rows.min(row + per_page);
            out.extend(self.page(0x100, &[], row..end));
            row = end;
        }
        if self.amended {
            out.extend(self.page(0x400, &[], 0..0));
        }
        let pages = ((out.len() - 1024) / SIZE) as u64;
        put(&mut out, self.big, 204 + shift, pages, self.int());
        out
    }
}

#[test]
fn reads_all_kinds_of_files() {
    for bits in 0..16 {
        let sample = Sample {
            big: bits & 1 != 0,
            wide: bits & 2 != 0,
            early: (bits & 4 != 0).then_some(5),
            amended: bits & 8 != 0,
            ..SAMPLE
        };
        let file = sample.write();
        let l = open(&file).unwrap();
        assert_eq!((l.rows, l.row, l.lead as usize), (100, 24, sample.lead()));
        assert_eq!(l.start_row, sample.early.unwrap_or(0));
        assert_eq!(l.big_endian, sample.big);
        let names: Vec<_> = l.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["value", "day", "name", "small"]);
        assert_eq!(l.columns[1].kind, Kind::Date);
        let runs: Vec<_> = l.runs.iter().map(|r| (r.width, r.count)).collect();
        assert_eq!(runs, [(8, 1), (4, 1), (3, 1), (6, 1), (3, 1)]);
        for row in 0..100 {
            let at = l.offset_of(row).unwrap() as usize;
            assert_eq!(file[at..at + ROW], sample.row(row));
        }
        let show = |c| l.show(&l.columns[c], cell(&l, &file, 61, c));
        assert_eq!([show(0), show(1)], ["15.25", "1960-03-02"]);
        assert_eq!([show(2), show(3)], ["r61", "7"]);
    }
}

#[test]
fn reads_tables_without_pages_of_rows() {
    for rows in [0, 5] {
        let sample = Sample {
            rows,
            early: Some(rows),
            ..SAMPLE
        };
        let l = open(&sample.write()).unwrap();
        assert_eq!((l.rows, l.start_row), (rows, rows));
    }
}

#[test]
fn refuses_what_arithmetic_cannot_find() {
    for mark in [b"SASYZCRL", b"SASYZCR2"] {
        assert!(open(&Sample { mark, ..SAMPLE }.write()).is_none());
    }
    let file = SAMPLE.write();
    let changed = |at: usize, value: u64, len: usize| {
        let mut file = file.clone();
        put(&mut file, false, at, value, len);
        open(&file)
    };
    let first = 1024 + 2 * SIZE + 32;
    assert!(changed(first, 0x180, 2).is_some(), "deleted rows");
    assert!(changed(first, 0x400, 2).is_none(), "no page of rows");
    assert!(changed(first + 2, 3, 2).is_none(), "too few rows");
    assert!(changed(208, 2, 8).is_none(), "too few pages");
    assert!(changed(208, 99, 8).is_none(), "too many pages");
    // More rows than any file has.
    let sign = SAMPLE.sign(0xf7f7_f7f7 << 32, 8);
    let at = (1024..file.len()).find(|at| file[*at..at + 8] == sign[..]);
    for rows in [u64::MAX, u64::MAX - 100, 1 << 63] {
        assert!(changed(at.unwrap() + 48, rows, 8).is_none());
    }
    // An amendment between the pages of rows.
    let mut file = file.clone();
    let page = file[first - 32 + SIZE..][..SIZE].to_vec();
    file.extend(page);
    file[first + SIZE + 1] = 4;
    put(&mut file, false, 208, 5, 8);
    assert!(open(&file).is_none());
}

#[test]
fn finds_names_in_amendments() {
    let mut file = SAMPLE.write();
    let sign = SAMPLE.sign(-1, 8);
    let first = 1024 + SIZE;
    let at = (first + 200..file.len())
        .find(|at| file[*at..at + 8] == sign[..])
        .unwrap();
    put(&mut file, false, at + 16, 1, 2);
    assert!(open(&file).is_none());
    let start = file.len() - SIZE;
    let mut words = SAMPLE.sign(-3, 100);
    words[8 + 28..][..5].copy_from_slice(b"fresh");
    file.truncate(start);
    file.extend(SAMPLE.page(0x400, &[SAMPLE.sign(-1, 60), words], 0..0));
    let l = open(&file).unwrap();
    assert_eq!((l.columns[0].name.as_str(), l.columns.len()), ("fresh", 4));
    assert_eq!(l.columns[1].name, "day");
}

#[test]
fn does_without_formats() {
    let mut file = SAMPLE.write();
    let sign = SAMPLE.sign(-1026, 8);
    // Let every format name a block of text that is not there.
    for at in 0..file.len() - 48 {
        if file[at..at + 8] == sign[..] {
            put(&mut file, false, at + 46, 1, 2);
        }
    }
    assert_eq!(open(&file).unwrap().columns[1].kind, Kind::Double);
}

#[test]
fn survives_damage() {
    for (big, wide) in [(false, true), (true, false)] {
        let file = Sample {
            big,
            wide,
            ..SAMPLE
        }
        .write();
        damage(&file, 1024 + 2 * SIZE + 64);
    }
}

#[test]
fn knows_formats() {
    for (name, kind) in [
        ("DATE", Kind::Date),
        ("yymmdd10.", Kind::Date),
        ("YYMMDDN", Kind::Date),
        ("YYQRS", Kind::Date),
        ("E8601DA", Kind::Date),
        ("DATETIME", Kind::DateTime),
        ("TIME", Kind::Time),
        ("BEST", Kind::Double),
        ("COMMA", Kind::Double),
        ("", Kind::Double),
    ] {
        assert_eq!(numeric(name.as_bytes()), kind, "{name}");
    }
}
