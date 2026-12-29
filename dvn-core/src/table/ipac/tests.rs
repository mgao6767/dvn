use super::*;
use crate::{
    format::Id,
    table::{probe::probe, test_data::Mem},
};

struct Pieces<'a>(&'a [u8], usize);

impl Text for Pieces<'_> {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        let stop = if (at as usize) < self.1 {
            self.1.min(end as usize)
        } else {
            end as usize
        };
        Ok(&self.0[at as usize..stop])
    }
    fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        unreachable!()
    }
    fn piece(&self, _: u64) -> (Id, u64, u64) {
        unreachable!()
    }
}

const HEADER: &str = "|id  |count|\n|char|long |\n|    |     |\n|null|-9   |\n";

#[test]
fn a_sequential_lookup_never_rewinds_or_returns_a_partial_answer() {
    use crate::table::lookup::{Blocks, Query};
    struct Forward<'a>(&'a [u8], usize);
    impl Text for Forward<'_> {
        fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
            assert_eq!(at as usize, self.1);
            self.1 += 1;
            Ok(&self.0[at as usize..self.1.min(end as usize)])
        }
        fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
            unreachable!()
        }
        fn piece(&self, _: u64) -> (Id, u64, u64) {
            unreachable!()
        }
    }
    let key = [("id".to_string(), "0012".to_string())].into();
    for (last, error) in [
        (" 0013    17 ", None),
        (" 0012    18 ", Some("duplicate-key")),
        (" 0013   bad ", Some("not-a-table")),
    ] {
        let text = format!("{HEADER} 0012    +3 \n{last}");
        let size = text.len() as u64;
        let h = header(text.as_bytes(), size).unwrap();
        let mut query = Query {
            path: "a.tbl",
            key: &key,
            columns: &[],
            found: None,
            blocks: &mut Blocks::new(0),
        };
        let input = Forward(text.as_bytes(), HEADER.len());
        let outcome = h.lookup(input, size, &mut query);
        assert_eq!(outcome.err().map(|e| e.name), error);
        if error.is_some() {
            assert!(query.found.is_none());
        } else {
            assert_eq!(query.found.unwrap()["count"], Value::Text(b"3".to_vec()));
        }
    }
}

#[test]
fn each_split_keeps_the_values_and_the_table_id() {
    let mut expected = None;
    for ending in ["\n", "\r\n"] {
        for last in ["", "\n"] {
            let text = format!("{HEADER} 0012    +3 \n a|b     -9{last}").replace("\n", ending);
            let size = text.len() as u64;
            for split in 0..=text.len() {
                let mut file = Pieces(text.as_bytes(), split);
                let layout = probe(&mut file, size).unwrap().ipac.unwrap();
                let mut rows = layout.open(file, size, u64::MAX).unwrap();
                let mut buf = Vec::new();
                assert!(rows.read(0..2, &mut buf).unwrap());
                assert_eq!(value(&buf[..5]), b"\x010012");
                assert_eq!(value(&buf[5..11]), b"\x023");
                assert_eq!(value(&buf[11..16]), b"\x01a|b");
                assert!(value(&buf[16..]).is_empty());
                let id = diff::ident::of(&mut rows, 1).unwrap().unwrap();
                assert_eq!(expected.get_or_insert(id.clone()), &id);
            }
        }
    }
}

#[test]
fn pipe_delimiters_and_uneven_headers_do_not_select_ipac() {
    for text in [
        format!("{HEADER}|0012|   12|\n"),
        format!("{HEADER} 0012|   12 \n"),
        format!("{HEADER} 0012 12\n"),
        format!("{HEADER} 0012    12 \n").replace("long ", "long  "),
        format!("{HEADER} 0012    12 \n").replace("long ", "money"),
        HEADER.to_string(),
    ] {
        assert!(
            header(text.as_bytes(), text.len() as u64).is_none(),
            "{text:?}"
        );
    }
}

#[test]
fn seeks_follow_short_last_lines_and_mixed_endings() {
    let mut text = HEADER.to_string();
    for n in 0..600 {
        text.push_str(&format!(" {n:04} {n:>5}"));
        if n != 599 {
            text.push_str(if n % 2 == 0 { " \r\n" } else { "\n" });
        }
    }
    let size = text.len() as u64;
    let layout = header(text.as_bytes(), size).unwrap();
    let mut rows = layout
        .open(Mem(text.into_bytes(), 0), size, u64::MAX)
        .unwrap();
    let mut buf = Vec::new();
    for n in [599, 0, 257, 255, 513, 1] {
        assert!(rows.read(n..n + 1, &mut buf).unwrap());
        assert_eq!(&value(&buf[..5])[1..], format!("{n:04}").as_bytes());
    }
}
