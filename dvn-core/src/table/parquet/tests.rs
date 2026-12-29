use super::footer::schema;
use super::footer::{BINARY, I32, LIST};
use super::*;
use crate::table::parquet_rows;

use crate::format::{Id, id};

use std::sync::atomic::AtomicUsize;

/// A version in memory, in pieces of a fixed length.
struct Mem<'a> {
    bytes: &'a [u8],
    read: &'a AtomicUsize,
}

const PIECE: u64 = 16;

impl Text for Mem<'_> {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        let stop = (at - at % PIECE + PIECE).min(end);
        let len = (stop - at) as usize;
        self.read
            .fetch_add(len, std::sync::atomic::Ordering::Relaxed);
        Ok(&self.bytes[at as usize..stop as usize])
    }
    fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        unreachable!()
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        let from = at - at % PIECE;
        let stop = (from + PIECE).min(self.bytes.len() as u64);
        let name = id(b'B', &self.bytes[from as usize..stop as usize]);
        (name, at - from, stop - at)
    }
}

/// Writes the compact protocol.
#[derive(Default)]
struct Out(Vec<u8>, i64);

impl Out {
    fn head(&mut self, id: i64, kind: u8) -> &mut Self {
        let step = id - std::mem::replace(&mut self.1, id);
        self.0.push((step as u8) << 4 | kind);
        self
    }
    fn number(&mut self, n: u64) -> &mut Self {
        super::super::varint(n, &mut self.0);
        self
    }
    fn int(&mut self, id: i64, n: i64) -> &mut Self {
        self.head(id, 6).number((n << 1 ^ n >> 63) as u64)
    }
    fn raw(&mut self, bytes: &[u8]) -> &mut Self {
        self.0.extend_from_slice(bytes);
        self
    }
    fn text(&mut self, id: i64, s: &[u8]) -> &mut Self {
        self.head(id, BINARY).number(s.len() as u64).raw(s)
    }
    fn list(&mut self, id: i64, of: u8, n: usize) -> &mut Self {
        self.head(id, LIST).raw(&[0xf0 | of]).number(n as u64)
    }
    fn end(&mut self) -> Vec<u8> {
        self.0.push(0);
        std::mem::take(&mut self.0)
    }
}

#[derive(Clone)]
struct Column {
    name: String,
    kind: i64,
    /// The stored bytes in each row group.
    parts: Vec<Vec<u8>>,
}

#[derive(Clone)]
struct File {
    columns: Vec<Column>,
    groups: Vec<u64>,
    codec: i64,
    encoding: u8,
    writer: String,
    /// Written as a field that no reader knows.
    note: Vec<u8>,
    /// Added to every place and length in the footer.
    shift: (i64, i64),
}

fn part(seed: usize, group: usize) -> Vec<u8> {
    (0..100)
        .map(|n| (n * 7 + seed * 31 + group * 3) as u8)
        .collect()
}

fn column(name: &str, groups: usize) -> Column {
    let seed = name.bytes().map(usize::from).sum();
    Column {
        name: name.into(),
        kind: 2,
        parts: (0..groups).map(|g| part(seed, g)).collect(),
    }
}

fn file(names: &[&str], groups: &[u64]) -> File {
    File {
        columns: names.iter().map(|n| column(n, groups.len())).collect(),
        groups: groups.to_vec(),
        codec: 1,
        encoding: 0,
        writer: "test".into(),
        note: Vec::new(),
        shift: (0, 0),
    }
}

impl File {
    fn bytes(&self) -> Vec<u8> {
        let mut file = MAGIC.to_vec();
        let mut foot = Out::default();
        foot.int(1, 2).list(2, STRUCT, self.columns.len() + 1);
        let root = Out::default()
            .text(4, b"schema")
            .int(5, self.columns.len() as i64)
            .end();
        foot.raw(&root);
        for c in &self.columns {
            let node = Out::default()
                .int(1, c.kind)
                .int(3, 1)
                .text(4, c.name.as_bytes())
                .end();
            foot.raw(&node);
        }
        foot.int(3, self.groups.iter().sum::<u64>() as i64);
        foot.list(4, STRUCT, self.groups.len());
        for (n, &rows) in self.groups.iter().enumerate() {
            let mut group = Out::default();
            group.list(1, STRUCT, self.columns.len());
            for c in &self.columns {
                let mut meta = Out::default();
                meta.int(1, c.kind)
                    .list(2, I32, 1)
                    .raw(&[self.encoding << 1]);
                meta.list(3, BINARY, 1).number(c.name.len() as u64);
                meta.raw(c.name.as_bytes()).int(4, self.codec);
                meta.int(7, c.parts[n].len() as i64 + self.shift.1);
                let meta = meta.int(9, file.len() as i64 + self.shift.0).end();
                let chunk = Out::default().int(2, 0).head(3, STRUCT).raw(&meta).end();
                group.raw(&chunk);
                file.extend_from_slice(&c.parts[n]);
            }
            foot.raw(&group.int(2, 0).int(3, rows as i64).end());
        }
        foot.text(6, self.writer.as_bytes()).text(10, &self.note);
        close(file, &foot.end())
    }
}

fn close(mut file: Vec<u8>, foot: &[u8]) -> Vec<u8> {
    file.extend_from_slice(foot);
    file.extend_from_slice(&(foot.len() as u32).to_le_bytes());
    file.extend_from_slice(MAGIC);
    file
}

/// What is said about two files, and how many bytes were read for it.
fn say(old: &[u8], new: &[u8]) -> (Option<String>, usize) {
    let read = AtomicUsize::new(0);
    let open = |which: bool| {
        let bytes = if which { new } else { old };
        Ok(Mem { bytes, read: &read })
    };
    let sizes = (old.len() as u64, new.len() as u64);
    let room = ((2, 1 << 28), 16 << 20);
    let (done, head, below) = crate::report::tests::told(10, 100, |report| {
        describe(sizes, &open, room, report).unwrap()
    });
    assert!(done || (head.is_empty() && below.is_empty()));
    let said = done.then(|| format!("{head}\n{below}"));
    (said, read.into_inner())
}

#[track_caller]
/// The stored values of these files are no pages, so only their bytes are compared.
fn check(old: &File, new: &File, expected: &str) {
    let said = say(&old.bytes(), &new.bytes()).0;
    let expected = expected.replace(
        "the same)",
        &format!("the same: {})", parquet_rows::DAMAGED),
    );
    assert_eq!(said, Some(expected))
}

#[test]
fn columns_that_changed_are_named() {
    let old = file(&["id", "price", "volume"], &[1000, 500]);
    let mut new = old.clone();
    new.columns[1].parts[0][99] ^= 1;
    new.columns[1].parts[1].push(0);
    new.columns[2].parts[1][0] ^= 1;
    check(
        &old,
        &new,
        "rows: 1,500 (same); 3 columns\n  stored bytes differ in: price (2 of 2 row groups), volume (1 of 2) (the values may be the same)\n",
    );
    // The type counts even where the bytes are equal, and it is told apart from them.
    let mut new = old.clone();
    new.columns[0].kind = 5;
    check(
        &old,
        &new,
        &format!(
            "rows: 1,500 (same); 3 columns\n  columns of another type: id\n  values not compared in: id ({})\n",
            parquet_rows::DAMAGED
        ),
    );
    let names: Vec<String> = (0..15).map(|n| format!("c{n}")).collect();
    let names: Vec<&str> = names.iter().map(|n| &n[..]).collect();
    let old = file(&names, &[1]);
    let mut new = old.clone();
    new.columns.iter_mut().for_each(|c| c.parts[0][5] ^= 1);
    let said = say(&old.bytes(), &new.bytes()).0.unwrap();
    assert!(said.contains(": c0 (1 of 1 row group), c1 (1 of 1), "));
    assert!(said.contains(", c11 (1 of 1) and 3 more (the values may be the same: "));
}

#[test]
fn columns_come_go_and_move() {
    let old = file(&["a", "b", "c"], &[10, 5]);
    check(
        &old,
        &file(&["a", "b", "c", "d"], &[10, 5]),
        "rows: 0 added, 0 removed, 0 changed; 15 rows, 4 columns; columns: d added\n       !             +++\n  row  @@   a  b  c  d\n  all other values in the rows are unchanged\n",
    );
    check(
        &old,
        &file(&["c", "\u{1b}[2J", "a"], &[10, 5]),
        "rows: 0 added, 0 removed, 0 changed; 15 rows, 3 columns; columns: \\u{1b}[2J added; b removed\n       !       +++        :  ---\n  row  @@   c  \\u{1b}[2J  a  b\n  all other values in the rows are unchanged\n  to compare them as one column: --rename b 2\n",
    );
    // Two columns of one name are told apart by their order.
    check(
        &file(&["a", "a"], &[1]),
        &file(&["a", "a", "a"], &[1]),
        "rows: 0 added, 0 removed, 0 changed; 1 row, 3 columns; columns: a added\n       !          +++\n  row  @@   a  a  a\n  all other values in the rows are unchanged\n",
    );
}

#[test]
fn rows_that_were_added() {
    let old = file(&["a", "b", "c"], &[1000, 1000, 500]);
    let mut new = file(&["a", "b", "c"], &[1000, 1000, 700]);
    let why = format!("  changed rows are not listed: {}\n", parquet_rows::DAMAGED);
    let head = "rows: 2,500 -> 2,700; 3 columns\n";
    check(
        &old,
        &new,
        &format!(
            "{head}  the first 2 row groups are unchanged\n  only the first 2 row groups were compared\n{why}"
        ),
    );
    // One column was computed anew as well.
    new.columns[1].parts[1][0] ^= 1;
    check(
        &old,
        &new,
        &format!(
            "{head}  stored bytes differ in: b (1 of 2 compared row groups) (the values may be the same)\n  the first row group is unchanged\n  only the first 2 row groups were compared\n{why}"
        ),
    );
    // Rows came in within the second row group, or within the first.
    let moved = "  the row groups differ, so columns were not compared\n";
    new.columns.iter_mut().for_each(|c| c.parts[1][0] ^= 2);
    check(
        &old,
        &new,
        &format!("{head}  the first row group is unchanged\n{moved}{why}"),
    );
    new.columns.iter_mut().for_each(|c| c.parts[0][0] ^= 2);
    check(&old, &new, &format!("{head}{moved}{why}"));
    new.groups = vec![900, 1100, 700];
    check(&old, &new, &format!("{head}{moved}{why}"));
    check(
        &old,
        &file(&["a", "b", "c", "d"], &[1000, 1000, 700]),
        &format!(
            "rows: 2,500 -> 2,700; 3 -> 4 columns\n  columns added: d\n  in the other columns, the first 2 row groups are unchanged\n  only the first 2 row groups were compared\n{why}"
        ),
    );
    check(
        &file(&["a"], &[5]),
        &file(&["a"], &[6]),
        &format!(
            "rows: 5 -> 6; 1 column\n  the number of rows changed, so columns were not compared\n{why}"
        ),
    );
    check(
        &file(&["a"], &[]),
        &file(&["a"], &[6]),
        "rows: 0 -> 6; 1 column\n  changed rows are not listed: the old version has no rows\n",
    );
}

#[test]
fn other_bytes_are_not_called_other_values() {
    let old = file(&["a", "b"], &[10]);
    let mut new = old.clone();
    new.note = b"another note".to_vec();
    let same = "rows: 0 added, 0 removed, 0 changed; 10 rows, 2 columns\n  only metadata differs, no column changed\n";
    check(&old, &new, same);
    new.writer = "another writer".into();
    check(&old, &new, same);
    new.columns[1].parts[0][7] ^= 1;
    let stored = "rows: 10 (same); 2 columns\n  stored bytes differ in: b (1 of 1 row group) (the values may be the same)\n";
    check(&old, &new, stored);
    new.writer = old.writer.clone();
    new.encoding = 8;
    check(&old, &new, stored);
    new.encoding = 0;
    new.codec = 6;
    check(
        &old,
        &new,
        "rows: 10 (same); 2 columns\n  stored bytes differ in: a (1 of 1 row group), b (1 of 1) (the values may be the same)\n",
    );
}

#[test]
fn stored_pieces_with_the_same_name_are_not_read() {
    let mut old = file(&["a", "b"], &[10]);
    old.columns[0].parts[0] = vec![1; 1 << 16];
    let mut new = old.clone();
    new.columns[1].parts[0][0] ^= 1;
    let (old, new) = (old.bytes(), new.bytes());
    let foot = |b: &[u8]| b.len() - (1 << 16) - 100;
    let (said, read) = say(&old, &new);
    assert!(said.unwrap().contains("stored bytes differ in: b"));
    assert!(read <= foot(&old) + foot(&new) + 1000);
}

#[test]
fn nested_columns_have_paths() {
    // s: { x, y: { z } }, t
    let node = |name: &[u8], kind: Option<i64>, members: i64| {
        let mut out = Out::default();
        if let Some(kind) = kind {
            out.int(1, kind);
        }
        out.text(4, name).int(5, members).end()
    };
    let list = [
        node(b"root", None, 2),
        node(b"s", None, 2),
        node(b"x", Some(1), 0),
        node(b"y", None, 1),
        node(b"z", Some(1), 0),
        node(b"t", Some(1), 0),
    ];
    let read = |list: &[Vec<u8>]| {
        let mut bytes = vec![0xf0 | STRUCT, list.len() as u8];
        bytes.extend(list.concat());
        let columns = schema(
            &mut Fields {
                bytes: &bytes,
                at: 0,
            },
            LIST,
        )?;
        Some(columns.iter().map(name).collect::<Vec<_>>())
    };
    assert_eq!(read(&list).unwrap(), ["s.x", "s.y.z", "t"]);
    // A member is missing, or there is one too many.
    assert_eq!(read(&list[..5]), None);
    assert_eq!(read(&[&list[..], &list[5..]].concat()), None);
    assert_eq!(read(&[]), None);
}

#[test]
fn contradictions_are_refused() {
    let good = file(&["a", "b"], &[10, 5]);
    let refused = |new: &[u8]| {
        assert_eq!(say(&good.bytes(), new).0, None);
        assert_eq!(say(new, &good.bytes()).0, None);
    };
    // Before the file, into the footer, over each other, negative, and past any number.
    for shift in [(-1, 0), (1, 0), (0, 1), (0, -101), (i64::MAX - 1000, 0)] {
        let mut new = good.clone();
        new.shift = shift;
        refused(&new.bytes())
    }
    let mut new = good.clone();
    new.writer = "parquet-mr version 1.2.8".into();
    refused(&new.bytes());
    // Encrypted, or with a sum of rows that is wrong.
    let foot = |id: i64, rows: i64| {
        let mut out = Out::default();
        out.list(2, STRUCT, 1);
        out.raw(&Out::default().text(4, b"r").int(5, 0).end());
        out.int(3, rows).list(4, STRUCT, 0);
        close(MAGIC.to_vec(), &out.head(id, STRUCT).raw(&[0]).end())
    };
    assert!(say(&foot(7, 0), &foot(7, 0)).0.is_some());
    refused(&foot(8, 0));
    refused(&foot(7, 1));
    // Not Parquet, too short, and footers longer than the file or than the limit.
    refused(b"");
    refused(b"PAR1PAR1");
    refused(b"PAR1\0\0\0\0PAR2");
    refused(b"PAR1\0\0\0\0PAR1");
    refused(b"PAR1\x01\0\0\0PAR1");
    refused(b"PAR1\xff\xff\xff\xffPAR1");
    refused(&close(MAGIC.to_vec(), &vec![0; FOOTER as usize + 1]));
}

#[test]
fn hostile_nesting_and_lengths_are_refused() {
    let read = |foot: &[u8]| Footer::read(foot, 1 << 40).is_none();
    // Groups in groups.
    let mut out = Out::default();
    out.list(2, STRUCT, 100_001);
    let node = Out::default().text(4, b"g").int(5, 1).end();
    (0..100_000).for_each(|_| {
        out.raw(&node);
    });
    out.raw(&Out::default().int(1, 1).text(4, b"x").end());
    assert!(read(&out.int(3, 0).list(4, STRUCT, 0).end()));
    // Lists in lists, structures in structures, in a field that is skipped.
    for (kind, inner) in [(LIST, 0x10 | LIST), (STRUCT, 0x10 | STRUCT)] {
        let mut out = Out::default();
        assert!(read(&out.head(7, kind).raw(&vec![inner; 100_000]).end()));
    }
    // Lengths that nothing backs.
    for of in 0..16 {
        for id in [2, 4, 5, 7] {
            let mut out = Out::default();
            out.head(id, LIST).raw(&[0xf0 | of]).number(u64::MAX);
            assert!(read(&out.end()));
            let mut out = Out::default();
            out.head(id, 11)
                .number(u64::MAX / 2 + 1)
                .raw(&[of << 4 | of]);
            assert!(read(&out.end()));
        }
    }
    // A long name that many columns share.
    let mut out = Out::default();
    out.list(2, STRUCT, 100_002);
    out.raw(&Out::default().text(4, b"r").int(5, 1).end());
    out.raw(
        &Out::default()
            .text(4, &[b'n'; 10_000])
            .int(5, 100_000)
            .end(),
    );
    let node = Out::default().int(1, 1).text(4, b"x").end();
    (0..100_000).for_each(|_| {
        out.raw(&node);
    });
    assert!(read(&out.int(3, 0).list(4, STRUCT, 0).end()));
}

#[test]
fn all_kinds_of_values_are_skipped() {
    let mut out = Out::default();
    out.head(1, 1).head(2, 3).raw(&[9]).int(3, -5);
    out.head(4, 7).raw(&[0; 8]).text(5, b"text");
    out.head(6, 13).raw(&[0; 16]).list(7, 1, 2).raw(&[1, 2]);
    // A map from text to numbers, an empty map, and a set of structures.
    out.head(8, 11)
        .number(2)
        .raw(&[0x85, 1, b'k', 2, 1, b'l', 4]);
    out.head(9, 11).number(0);
    out.head(10, 10).raw(&[0x2c, 0x11, 0, 0x15, 2, 0]);
    // A field whose number is written out.
    let bytes = out.raw(&[5, 0x80, 2, 6]).end();
    let mut r = Fields {
        bytes: &bytes,
        at: 0,
    };
    assert_eq!(r.skip(STRUCT), Some(&bytes[..]));
    assert_eq!(r.left(), 0);
}

#[test]
fn damaged_files_never_panic() {
    let old = file(&["id", "price"], &[1000, 500]).bytes();
    let start = 4 + 400;
    for n in 0..old.len() {
        say(&old, &old[..n]);
        // The same with an end that fits.
        if (start..old.len() - 8).contains(&n) {
            let cut = close(old[..start].to_vec(), &old[start..n]);
            assert_eq!(say(&old, &cut).0, None);
        }
    }
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize % n
    };
    for _ in 0..5000 {
        let mut new = old.clone();
        for _ in 0..=next(3) {
            let at = start + next(old.len() - start);
            new[at] = match next(3) {
                0 => 0xff,
                1 => new[at] ^ 1 << next(8),
                _ => next(256) as u8,
            }
        }
        say(&old, &new);
    }
}
