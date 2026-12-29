use super::width::{cut, share};
use super::*;
use unicode_width::UnicodeWidthStr;

struct Sheet {
    columns: Vec<Column>,
    names: Vec<String>,
    rows: Vec<(Mark, Vec<Option<Cell>>)>,
    at: usize,
}

impl Table for Sheet {
    fn columns(&self) -> &[Column] {
        &self.columns
    }
    fn name(&self, column: usize, _: usize) -> String {
        self.names[column].clone()
    }
    fn number(&self, row: usize) -> Option<u64> {
        Some(row as u64 + 1)
    }
    fn places(&self, _: usize) -> (Option<u64>, Option<u64>) {
        (None, None)
    }
    fn values(&mut self, _: bool, _: &mut dyn FnMut(Held<'_>)) -> Result<()> {
        Ok(())
    }
    fn rows(&self) -> usize {
        self.rows.len()
    }
    fn place(&self, row: usize) -> String {
        (row * 7 + 1).to_string()
    }
    fn load(&mut self, row: usize) -> Result<Mark> {
        self.at = row;
        Ok(self.rows[row].0)
    }
    /// A row of one cell stands for a line.
    fn aligned(&self) -> bool {
        self.rows[self.at].1.len() == self.columns.len()
    }
    fn whole(&self, _: usize) -> Shown {
        (self.rows[self.at].1[0].clone().unwrap(), false)
    }
    fn differs(&self, column: usize) -> bool {
        matches!(self.rows[self.at].1[column], Some(Cell::Changed(..)))
    }
    fn cell(&mut self, column: usize, _: usize) -> Result<Option<Shown>> {
        Ok(self.rows[self.at].1[column]
            .clone()
            .map(|cell| (cell, false)))
    }
}

/// Columns that are in both versions. A cell `a>b` is a changed one.
fn sheet(names: &str, rows: &[(Mark, &str)]) -> Sheet {
    let names: Vec<String> = names.split(' ').map(String::from).collect();
    let same: Vec<_> = (0..names.len()).map(|n| (n, n)).collect();
    let cell = |text: &str| match text.split_once('>') {
        Some((was, now)) if !was.ends_with('-') => Cell::Changed(was.into(), now.into()),
        _ => Cell::Value(text.into()),
    };
    let row = |text: &str| text.split(' ').map(|text| Some(cell(text))).collect();
    Sheet {
        columns: columns((names.len(), names.len()), &same),
        names,
        rows: rows.iter().map(|(mark, text)| (*mark, row(text))).collect(),
        at: 0,
    }
}

/// The table without the numbers of the changes, which take three characters here.
fn printed(sheet: &mut Sheet, width: usize) -> String {
    let width = width + 3;
    let print = |sheet: &mut Sheet, color| {
        let mut out = Vec::new();
        print(sheet, "row", &Look { width, color }, &mut out).unwrap();
        String::from_utf8(out).unwrap()
    };
    let (plain, painted) = (print(sheet, false), print(sheet, true));
    assert!(painted.contains("\x1b["));
    assert_eq!(stripped(&painted), plain);
    for line in plain.lines() {
        assert!(line.width() <= width && !line.ends_with(' '), "{line:?}")
    }
    plain.lines().map(|l| format!("  {}\n", &l[5..])).collect()
}

fn stripped(text: &str) -> String {
    let mut parts = text.split("\x1b[");
    let first = parts.next().unwrap().to_string();
    parts.fold(first, |out, part| out + part.split_once('m').unwrap().1)
}

#[test]
fn columns_stand_where_they_were() {
    let show = |counts, shared: &[(usize, usize)]| -> String {
        let name = |c: &Column| match (c.old, c.new) {
            (None, Some(n)) => format!("+{n}"),
            (Some(n), None) => format!("-{n}"),
            (_, Some(n)) if c.moved => format!(":{n}"),
            (_, n) => n.unwrap().to_string(),
        };
        let all: Vec<_> = columns(counts, shared).iter().map(name).collect();
        all.join(" ")
    };
    assert_eq!(show((2, 2), &[(0, 0), (1, 1)]), "0 1");
    assert_eq!(show((3, 2), &[(1, 0), (2, 1)]), "-0 0 1");
    assert_eq!(show((4, 3), &[(0, 0), (3, 2)]), "0 -1 -2 +1 2");
    assert_eq!(show((3, 3), &[(0, 1), (1, 2), (2, 0)]), ":0 1 2");
    assert_eq!(show((0, 0), &[]), "");
    assert_eq!(show((1, 1), &[]), "-0 +0");
}

#[test]
fn everything_fits_or_is_left_out_by_name() {
    let rows = [
        (Mark::Changed, "1 aaaaaaaaaa bbbbbbbbbb 5>6 cccccccccc 9"),
        (Mark::Added, "22 dd ee 7 ff 10"),
    ];
    let mut table = sheet("id first second price third last", &rows);
    assert_eq!(
        printed(&mut table, 80),
        "  row  @@   id  first       second      price  third       last\n\
         \x20   1  ->    1  aaaaaaaaaa  bbbbbbbbbb  5->6   cccccccccc     9\n\
         \x20   8  +++  22  dd          ee          7      ff            10\n"
    );
    // The key and the change stay, then come the others in order.
    assert_eq!(
        printed(&mut table, 49),
        "  row  @@   id  first       ...  price  ...  last\n\
         \x20   1  ->    1  aaaaaaaaaa  ...  5->6   ...     9\n\
         \x20   8  +++  22  dd          ...  7      ...    10\n"
    );
    // Cells are cut before columns go.
    let long = "k xxxxxxxxxxxxxxxxxxxx1>xxxxxxxxxxxxxxxxxxxx2 yyyyyyyyyyyyyyyyyyyyyy>z";
    let mut table = sheet("id a b", &[(Mark::Changed, long)]);
    assert_eq!(
        printed(&mut table, 60),
        "  row  @@   id  a                      b\n\
         \x20   1  ->   k   …xxxxxxx1->…xxxxxxx2   yyyyyyyyyyyyyyyyy…->z\n"
    );
    // Then they go, and are counted.
    let names: Vec<String> = (0..3000).map(|n| format!("c{n}")).collect();
    let cells = |edit: &dyn Fn(usize) -> bool| -> String {
        let cell = |n| if edit(n) { "0>1" } else { "0" };
        (0..3000).map(cell).collect::<Vec<_>>().join(" ")
    };
    let row = cells(&|n| n == 1500 || n == 2999);
    let mut table = sheet(&names.join(" "), &[(Mark::Changed, &row)]);
    assert_eq!(
        printed(&mut table, 50),
        "  row  @@   c0  c1  c2  c3  ...  c1500  ...  c2999\n\
         \x20   1  ->    0   0   0   0  ...  0->1   ...  0->1\n"
    );
    let row = cells(&|_| true);
    let mut table = sheet(&names.join(" "), &[(Mark::Changed, &row)]);
    assert_eq!(
        printed(&mut table, 40),
        "  row  @@   c0    c1    c2    c3    ...\n\
         \x20   1  ->   0->1  0->1  0->1  0->1  ...\n"
    );
    let look = Look {
        width: 43,
        color: false,
    };
    let left = print(&mut table, "row", &look, &mut Vec::new()).unwrap();
    assert_eq!((left.columns, left.values), ((2996, 2996), 0));
}

#[test]
fn wide_characters_and_arrows_keep_the_columns_straight() {
    let rows = [
        (Mark::Changed, "東京 a->b 1>2"),
        (Mark::Changed, "x a-->b->c 1>2"),
        (Mark::Removed, "line->text"),
    ];
    let mut table = sheet("名 b c", &rows);
    assert_eq!(
        printed(&mut table, 60),
        "  row  @@    名    b         c\n\
         \x20   1  -->   東京  a->b      1-->2\n\
         \x20   8  --->  x     a-->b->c  1--->2\n\
         \x20  15  ---   line->text\n"
    );
}

#[test]
fn cut_values_still_differ() {
    let mut x = 7u32;
    let mut next = |n: u32| {
        x = x.wrapping_mul(1664525).wrapping_add(1013904223);
        (x >> 16) % n
    };
    let letters = ['a', 'b', '東', '-', 'é', '京'];
    for _ in 0..4000 {
        let len = next(40);
        let was: String = (0..len).map(|_| letters[next(6) as usize]).collect();
        let at = next(len + 1) as usize;
        let mut now: String = was.chars().take(at).collect();
        now.push('X');
        now.extend((0..next(30)).map(|_| 'z'));
        for room in 10..40 {
            let (a, b) = share(&was, &now, room);
            assert!(a.width() + b.width() <= room, "{was} {now} {room}");
            assert_ne!(a, b, "{was} {now} {room}");
        }
    }
    assert_eq!(cut("東京", 3), "東…");
    assert_eq!((cut("ab", 1), cut("ab", 0)), ("…".into(), String::new()));
}

#[test]
fn rows_are_read_again_where_they_are_not_kept() {
    for (room, reads) in [(100, 3), (6, 4), (0, 6)] {
        let mut kept = Kept {
            rows: Vec::new(),
            room,
        };
        let mut count = 0;
        for n in [0, 1, 2, 0, 1, 2] {
            let row = kept.get(n, |was, now| {
                count += 1;
                was.push(n as u8);
                now.extend([n as u8; 2]);
                Ok(())
            });
            let n = n as u8;
            assert_eq!(*row.unwrap(), (vec![n], vec![n, n]));
        }
        assert_eq!(count, reads);
    }
}
