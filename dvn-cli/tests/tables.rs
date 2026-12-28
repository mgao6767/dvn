//! Tables whose columns change, committed and restored through the command.
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

mod arrays;
mod contract;
mod damaged;
mod excel;
mod feather;
mod forget;
mod ident;
mod library;
mod paired;
mod spss;
struct Sandbox(PathBuf);
static SEQ: AtomicU64 = AtomicU64::new(0);
impl Sandbox {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "dvn-tables-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn ok(&self, args: &[&str]) -> String {
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        // What a comparison cannot read is a reason in its output, not a message.
        let quiet = !args.contains(&"diff") || out.stderr.is_empty();
        assert!(quiet, "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }
    fn packs(&self) -> u64 {
        let packs = fs::read_dir(self.0.join(".dvn/packs")).unwrap();
        packs.map(|p| p.unwrap().metadata().unwrap().len()).sum()
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
struct Random(u64);
impl Random {
    fn next(&mut self, below: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) % below
    }
}
type Table = Vec<Vec<String>>;
/// Firms by month: a few columns that repeat and three that nothing predicts.
fn panel(rows: u64) -> Table {
    let mut x = Random(0x7ab1e);
    let names = ["firm", "month", "code", "price", "volume", "weight"];
    let mut table = vec![names.map(String::from).to_vec()];
    for n in 0..rows {
        table.push(vec![
            format!("{}", 10_000 + n / 120),
            format!("{}-{:02}-28", 1990 + n % 120 / 12, 1 + n % 12),
            format!("{}", 1000 + (n / 120 * 37) % 900),
            format!("{}.{:02}", 5 + x.next(300), x.next(100)),
            format!("{}", x.next(9_000_000)),
            format!("0.{:06}", x.next(1_000_000)),
        ]);
    }
    table
}
fn csv(table: &Table, end: &str) -> Vec<u8> {
    let mut out = String::new();
    for row in table {
        out.push_str(&row.join(","));
        out.push_str(end)
    }
    out.into_bytes()
}
/// Commit versions of one file, and return what each of them added.
fn commit(s: &Sandbox, name: &str, versions: &[Vec<u8>], options: &[&str]) -> Vec<u64> {
    s.ok(&["init"]);
    let mut added = Vec::new();
    for (n, version) in versions.iter().enumerate() {
        fs::write(s.0.join(name), version).unwrap();
        let before = s.packs();
        if n == 0 {
            s.ok(&["add", "--", name]);
        }
        s.ok(&[options, &["commit", "-a", "-m", "version"]].concat());
        added.push(s.packs() - before)
    }
    added
}
fn restores(s: &Sandbox, name: &str, versions: &[Vec<u8>]) {
    s.ok(&["verify"]);
    for (n, version) in versions.iter().rev().enumerate() {
        let out = s.0.join("out");
        let _ = fs::remove_file(&out);
        s.ok(&[
            "checkout",
            &format!("HEAD~{n}"),
            "--output",
            "out",
            "--",
            name,
        ]);
        assert!(
            fs::read(&out).unwrap() == *version,
            "version {n} from the end"
        );
    }
}

#[test]
fn a_new_order_of_columns_takes_next_to_nothing() {
    for end in ["\n", "\r\n"] {
        let table = panel(80_000);
        let order = [3, 0, 5, 1, 4, 2];
        let moved: Table = table
            .iter()
            .map(|row| order.iter().map(|&n| row[n].clone()).collect())
            .collect();
        let versions = [csv(&table, end), csv(&moved, end)];
        let s = Sandbox::new();
        let added = commit(&s, "panel.csv", &versions, &[]);
        assert!(added[1] < added[0] / 10, "{added:?}");
        restores(&s, "panel.csv", &versions);
    }
}
#[test]
fn a_changed_or_added_column_does_not_store_the_others_again() {
    let table = panel(120_000);
    let mut x = Random(5);
    let mut wider = table.clone();
    for row in &mut wider[1..] {
        row[3] = format!("{}.{:03}", 5 + x.next(300), x.next(1000))
    }
    let mut added = wider.clone();
    for (n, row) in added.iter_mut().enumerate() {
        let cell = if n == 0 {
            "flag".into()
        } else {
            format!("{}", x.next(2))
        };
        row.insert(1, cell)
    }
    // All at once: more rows at the end, rows in between everywhere, and another column.
    let mut all = added.clone();
    all.extend(panel(20_000).split_off(1).into_iter().map(|mut row| {
        row.insert(1, "3".into());
        row
    }));
    for n in (100..100_000).rev().step_by(50) {
        let row = all[n].clone();
        all.insert(n, row)
    }
    for (n, row) in all.iter_mut().enumerate() {
        row.push(if n == 0 { "year".into() } else { "2024".into() })
    }
    let versions = [&table, &wider, &added, &all].map(|t| csv(t, "\n"));
    for options in [&[][..], &["--memory", "32MiB", "--threads", "3"]] {
        let s = Sandbox::new();
        let took = commit(&s, "panel.csv", &versions, options);
        // The first version takes four columns, of which the changed one is a quarter.
        assert!(took[1] < took[0] * 2 / 3, "{took:?}");
        assert!(took[2] < took[0] * 2 / 3, "{took:?}");
        assert!(took[3] < took[0], "{took:?}");
        restores(&s, "panel.csv", &versions);
        s.ok(&["gc"]);
        restores(&s, "panel.csv", &versions);
    }
}
/// What researchers do to a panel between two versions. All rows that stay were there
/// before, so little is new, and the number of threads must not matter.
#[test]
fn a_sample_screen_stores_little_with_any_number_of_threads() {
    let mut table = panel(150_000);
    // Firms enter at different times, and some values are missing.
    let mut x = Random(0x5c4ee);
    let late: Vec<u64> = (0..1250).map(|_| x.next(60)).collect();
    for row in &mut table[1..] {
        if x.next(12) == 0 {
            row[4].clear()
        }
    }
    let keep = |keep: &dyn Fn(usize, &[String]) -> bool| -> Table {
        let rows = table.iter().enumerate();
        let kept = rows.filter(|(n, row)| *n == 0 || keep(n - 1, row));
        kept.map(|(_, row)| row.clone()).collect()
    };
    let later = keep(&|n, _| n as u64 % 120 >= late[n / 120]);
    let complete = keep(&|_, row| !row[4].is_empty());
    let industry = keep(&|n, _| !(n / 120).is_multiple_of(7));
    let block = keep(&|n, _| !(40_000..75_000).contains(&n));
    // A block of rows went and a column was computed again.
    let mut again = block.clone();
    for row in &mut again[1..] {
        row[5] = format!("0.{:06}", x.next(1_000_000))
    }
    let cases = [
        (later, 8),
        (complete, 4),
        (industry, 8),
        (block, 50),
        (again, 2),
    ];
    for (n, (new, part)) in cases.iter().enumerate() {
        let versions = [csv(&table, "\n"), csv(new, "\n")];
        let took = ["1", "3", "24"].map(|threads| {
            let s = Sandbox::new();
            let took = commit(&s, "panel.csv", &versions, &["--threads", threads]);
            restores(&s, "panel.csv", &versions);
            took
        });
        assert!(took[0][1] < took[0][0] / part, "case {n}: {took:?}");
        assert!(took.iter().all(|t| *t == took[0]), "case {n}: {took:?}");
    }
}
/// Workers share out small files whole, and each is stored as if it were alone.
#[test]
fn small_tables_are_stored_the_same_together_and_alone() {
    let table = panel(9000);
    let mut x = Random(0x5a11);
    let rows = table.iter().enumerate();
    let kept = rows.filter(|(n, _)| *n == 0 || x.next(5) > 0);
    let versions = [
        csv(&table, "\n"),
        csv(&kept.map(|(_, row)| row.clone()).collect(), "\n"),
    ];
    assert!(versions[0].len() < 512 << 10);
    let took = ["1", "8"].map(|threads| {
        let s = Sandbox::new();
        s.ok(&["init"]);
        versions.each_ref().map(|version| {
            for n in 0..4u8 {
                // Another first line, so that every file is stored.
                let own = [format!("{n}").as_bytes(), version].concat();
                fs::write(s.0.join(format!("{n}.csv")), own).unwrap()
            }
            let before = s.packs();
            s.ok(&["add", "--", "0.csv", "1.csv", "2.csv", "3.csv"]);
            s.ok(&["--threads", threads, "commit", "-a", "-m", "version"]);
            s.packs() - before
        })
    });
    assert_eq!(took[0], took[1]);
    assert!(took[0][1] < took[0][0] / 4, "{took:?}");
}
#[test]
fn tables_have_the_same_ids_and_packs_every_time() {
    let table = panel(60_000);
    let mut next = table.clone();
    for (n, row) in next.iter_mut().enumerate() {
        row.push(format!("{}", n % 7))
    }
    let versions = [csv(&table, "\n"), csv(&next, "\n")];
    let names = |s: &Sandbox, folder: &str| {
        let files = fs::read_dir(s.0.join(".dvn").join(folder)).unwrap();
        let mut names: Vec<_> = files.map(|f| f.unwrap().file_name()).collect();
        names.sort();
        names
    };
    let first = Sandbox::new();
    commit(&first, "t.csv", &versions, &[]);
    let again = Sandbox::new();
    commit(&again, "t.csv", &versions, &[]);
    assert_eq!(names(&first, "packs"), names(&again, "packs"));
    let limited = Sandbox::new();
    let options = ["--threads", "1", "--memory", "32MiB"];
    commit(&limited, "t.csv", &versions, &options);
    assert_eq!(names(&first, "manifests"), names(&limited, "manifests"));
}

/// Numbers by column, with a name for each.
type Numbers = Vec<(String, Vec<f64>)>;
type Cell = Box<dyn FnMut(usize, &mut Random) -> f64>;
fn numbers(rows: usize) -> Numbers {
    let mut x = Random(0xda7a);
    let mut column = |name: &str, mut cell: Cell| {
        let cells = (0..rows).map(|n| cell(n, &mut x)).collect();
        (name.to_string(), cells)
    };
    vec![
        column("firm", Box::new(|n, _| (10_000 + n / 60) as f64)),
        column("month", Box::new(|n, _| (n % 60) as f64)),
        column("price", Box::new(|_, x| x.next(100_000) as f64 / 100.0)),
        column("volume", Box::new(|_, x| x.next(5_000_000) as f64)),
        column("size", Box::new(|_, x| x.next(1 << 30) as f64 / 3.0)),
    ]
}
fn rows_of(table: &Numbers) -> Vec<Vec<u8>> {
    let cell = |n: usize| table.iter().flat_map(move |(_, c)| c[n].to_le_bytes());
    (0..table[0].1.len()).map(|n| cell(n).collect()).collect()
}
fn set(d: &mut [u8], at: usize, v: u64, len: usize) {
    d[at..at + len].copy_from_slice(&v.to_le_bytes()[..len])
}
const PAGE: usize = 64 << 10;
/// A 64-bit SAS file with one page of names and then pages of rows.
fn sas(table: &Numbers) -> Vec<u8> {
    sas_file(table, None)
}
/// The same as SAS writes it with COMPRESS=CHAR or COMPRESS=BINARY.
fn sas_char(table: &Numbers) -> Vec<u8> {
    sas_file(table, Some((b"SASYZCRL", pack_char)))
}
fn sas_binary(table: &Numbers) -> Vec<u8> {
    sas_file(table, Some((b"SASYZCR2", pack_binary)))
}
/// Runs of zeros, and up to 16 other bytes at a time.
fn pack_char(row: &[u8]) -> Vec<u8> {
    let (mut out, mut at) = (Vec::new(), 0);
    while at < row.len() {
        let zeros = row[at..].iter().take_while(|b| **b == 0).count().min(17);
        if zeros >= 2 {
            out.push((0xf0 + zeros - 2) as u8);
            at += zeros;
            continue;
        }
        let rest = &row[at..row.len().min(at + 16)];
        let n = rest.windows(2).position(|w| w == [0, 0]);
        let n = n.unwrap_or(rest.len());
        out.push((0x80 + n - 1) as u8);
        out.extend(&rest[..n]);
        at += n
    }
    out
}
/// Runs of at least three zeros and other bytes one by one.
fn pack_binary(row: &[u8]) -> Vec<u8> {
    let (mut items, mut at) = (Vec::new(), 0);
    while at < row.len() {
        let zeros = row[at..].iter().take_while(|b| **b == 0).count().min(18);
        items.push(match zeros {
            3.. => (1u16, vec![zeros as u8 - 3, 0]),
            _ => (0, vec![row[at]]),
        });
        at += if zeros >= 3 { zeros } else { 1 }
    }
    let mut out = Vec::new();
    for group in items.chunks(16) {
        let bits = group.iter().zip((0..16).rev());
        let bits = bits.fold(0, |all, ((bit, _), n)| all | bit << n);
        out.extend(bits.to_be_bytes());
        group.iter().for_each(|(_, bytes)| out.extend(bytes))
    }
    out
}
type Pack = (&'static [u8; 8], fn(&[u8]) -> Vec<u8>);
fn sas_file(table: &Numbers, pack: Option<Pack>) -> Vec<u8> {
    let rows = rows_of(table);
    let row = table.len() * 8;
    let sign = |sign: i64, len: usize| {
        let mut d = vec![0; len];
        set(&mut d, 0, sign as u64, 8);
        d
    };
    let mut size = sign(0xf7f7_f7f7 << 32, 128);
    set(&mut size, 40, row as u64, 8);
    set(&mut size, 48, rows.len() as u64, 8);
    let mut count = sign(0xf6f6_f6f6 << 32, 24);
    set(&mut count, 8, table.len() as u64, 8);
    let mut words = sign(-3, 400);
    if let Some((mark, _)) = pack {
        words[20..28].copy_from_slice(mark)
    }
    let mut names = sign(-1, 28 + 8 * table.len());
    let mut places = sign(-4, 28 + 16 * table.len());
    let mut at = 28;
    for (i, (name, _)) in table.iter().enumerate() {
        words[8 + at..][..name.len()].copy_from_slice(name.as_bytes());
        set(&mut names, 16 + 8 * i + 2, at as u64, 2);
        set(&mut names, 16 + 8 * i + 4, name.len() as u64, 2);
        at += name.len().next_multiple_of(4);
        set(&mut places, 16 + 16 * i, i as u64 * 8, 8);
        set(&mut places, 24 + 16 * i, 8, 4);
        places[30 + 16 * i] = 1;
    }
    let mut subs = vec![size, count, words, names, places];
    subs.extend(table.iter().map(|_| sign(-1026, 58)));
    let mut out = vec![0; 1024];
    let magic = [
        0u8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xc2, 0xea, 0x81, 0x60, 0xb3, 0x14, 0x11, 0xcf, 0xbd,
        0x92, 8, 0, 9, 0xc7, 0x31, 0x8c, 0x18, 0x1f, 0x10, 0x11,
    ];
    out[..32].copy_from_slice(&magic);
    (out[32], out[35], out[37]) = (0x33, 0x33, 1);
    set(&mut out, 200, 1024, 4);
    set(&mut out, 204, PAGE as u64, 4);
    let mut page = vec![0; PAGE];
    set(&mut page, 34, subs.len() as u64, 2);
    set(&mut page, 36, subs.len() as u64, 2);
    let mut end = PAGE;
    for (n, sub) in subs.iter().enumerate() {
        end = (end - sub.len()) / 8 * 8;
        page[end..end + sub.len()].copy_from_slice(sub);
        set(&mut page, 40 + 24 * n, end as u64, 8);
        set(&mut page, 48 + 24 * n, sub.len() as u64, 8);
    }
    out.extend(page);
    let packed: Vec<(u8, Vec<u8>)> = match pack {
        Some((_, pack)) => rows
            .iter()
            .map(|row| match pack(row) {
                short if short.len() < row.len() => (4, short),
                _ => (0, row.clone()),
            })
            .collect(),
        None => Vec::new(),
    };
    let mut rest = &packed[..];
    while !rest.is_empty() {
        let mut page = vec![0; PAGE];
        let (mut at, mut end, mut n) = (40, PAGE, 0);
        while let Some((kind, row)) = rest.first()
            && end - row.len() >= at + 48
        {
            end -= row.len();
            page[end..end + row.len()].copy_from_slice(row);
            set(&mut page, at, end as u64, 8);
            set(&mut page, at + 8, row.len() as u64, 8);
            (page[at + 16], page[at + 17]) = (*kind, 1);
            at += 24;
            n += 1;
            rest = &rest[1..]
        }
        // The pointer to the room that is left.
        (page[at + 16], page[at + 17]) = (1, 1);
        set(&mut page, 0, out.len() as u64, 8);
        set(&mut page, 34, n + 1, 2);
        set(&mut page, 36, n + 1, 2);
        out.extend(page)
    }
    let plain = if pack.is_some() { &[][..] } else { &rows };
    for part in plain.chunks((PAGE - 40) * 8 / (row * 8 + 1)) {
        let mut page = vec![0; PAGE];
        set(&mut page, 0, out.len() as u64, 8);
        set(&mut page, 32, 0x100, 2);
        set(&mut page, 34, part.len() as u64, 2);
        page[40..40 + part.len() * row].copy_from_slice(&part.concat());
        out.extend(page)
    }
    let pages = (out.len() - 1024) / PAGE;
    set(&mut out, 208, pages as u64, 8);
    out
}
/// A data frame of doubles as `saveRDS(..., compress = FALSE)` of R writes it.
fn rds(table: &Numbers) -> Vec<u8> {
    let mut out = b"X\n\0\0\0\x03\0\x04\x05\x01\0\x03\x05\0\0\0\0\x05UTF-8".to_vec();
    let int = |out: &mut Vec<u8>, v: i32| out.extend(v.to_be_bytes());
    let text = |out: &mut Vec<u8>, text: &str| {
        out.extend(0x0004_0009i32.to_be_bytes());
        out.extend((text.len() as i32).to_be_bytes());
        out.extend(text.as_bytes())
    };
    let rows = table[0].1.len() as i32;
    int(&mut out, 0x313);
    int(&mut out, table.len() as i32);
    for (_, cells) in table {
        int(&mut out, 14);
        int(&mut out, rows);
        cells.iter().for_each(|v| out.extend(v.to_be_bytes()))
    }
    let names: Vec<&str> = table.iter().map(|(name, _)| &name[..]).collect();
    for (tag, texts) in [("names", &names[..]), ("class", &["data.frame"])] {
        int(&mut out, 0x402);
        int(&mut out, 1);
        text(&mut out, tag);
        int(&mut out, 16);
        int(&mut out, texts.len() as i32);
        texts.iter().for_each(|t| text(&mut out, t))
    }
    int(&mut out, 0x402);
    int(&mut out, 1);
    text(&mut out, "row.names");
    for v in [13, 2, i32::MIN, -rows, 254] {
        int(&mut out, v)
    }
    out
}
/// A workbook with one sheet as Excel writes it: the names, and the numbers below them.
fn xlsx(table: &Numbers) -> Vec<u8> {
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    for (c, (name, cells)) in table.iter().enumerate() {
        sheet.write_string(0, c as u16, name).unwrap();
        for (r, v) in cells.iter().enumerate() {
            sheet.write_number(r as u32 + 1, c as u16, *v).unwrap();
        }
    }
    book.save_to_buffer().unwrap()
}
/// The same as `saveRDS` writes it by default.
fn packed_rds(table: &Numbers) -> Vec<u8> {
    use std::io::Write;
    let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    out.write_all(&rds(table)).unwrap();
    out.finish().unwrap()
}
/// A Stata file of version 118.
fn stata(table: &Numbers) -> Vec<u8> {
    stata_with(table, 65526, &[])
}
/// Each cell is eight bytes, also where the last column is text or a reference to it.
fn stata_with(table: &Numbers, last: u16, strings: &[u8]) -> Vec<u8> {
    let (k, rows) = (table.len(), rows_of(table));
    let mut out =
        b"<stata_dta><header><release>118</release><byteorder>LSF</byteorder><K>".to_vec();
    out.extend((k as u16).to_le_bytes());
    out.extend(b"</K><N>");
    out.extend((rows.len() as u64).to_le_bytes());
    out.extend(b"</N><label>\0\0</label><timestamp>\0</timestamp></header>");
    let map = out.len() + 5;
    out.extend(b"<map>");
    out.extend([0; 14 * 8]);
    out.extend(b"</map>");
    let mut places = vec![0, map - 5];
    let mut section = |out: &mut Vec<u8>, name: &str, bytes: &[u8]| {
        places.push(out.len());
        out.extend(format!("<{name}>").as_bytes());
        out.extend(bytes);
        out.extend(format!("</{name}>").as_bytes());
    };
    let fixed = |text: &str, len: usize| {
        let mut d = text.as_bytes().to_vec();
        d.resize(len, 0);
        d
    };
    let names: Vec<u8> = table.iter().flat_map(|(n, _)| fixed(n, 129)).collect();
    let mut types = 65526u16.to_le_bytes().repeat(k - 1);
    types.extend(last.to_le_bytes());
    section(&mut out, "variable_types", &types);
    section(&mut out, "varnames", &names);
    section(&mut out, "sortlist", &vec![0; 2 * (k + 1)]);
    section(&mut out, "formats", &fixed("%10.0g", 57).repeat(k));
    section(&mut out, "value_label_names", &vec![0; 129 * k]);
    section(&mut out, "variable_labels", &vec![0; 321 * k]);
    section(&mut out, "characteristics", b"");
    section(&mut out, "data", &rows.concat());
    section(&mut out, "strls", strings);
    section(&mut out, "value_labels", b"");
    places.push(out.len());
    out.extend(b"</stata_dta>");
    places.push(out.len());
    for (n, place) in places.iter().enumerate() {
        set(&mut out, map + 8 * n, *place as u64, 8)
    }
    out
}
/// Rows one and three refer to the same string. The middle one is empty.
fn long_stata(text: &[u8], at: u64) -> Vec<u8> {
    let mut strings = b"GSO".to_vec();
    strings.extend(2u32.to_le_bytes());
    strings.extend(at.to_le_bytes());
    strings.push(130);
    strings.extend((text.len() as u32 + 1).to_le_bytes());
    strings.extend(text);
    strings.push(0);
    let reference = f64::from_bits((at << 16) | 2);
    let table = vec![
        ("id".into(), vec![1., 2., 3.]),
        ("note".into(), vec![reference, 0., reference]),
    ];
    stata_with(&table, 32768, &strings)
}
#[test]
fn stata_compares_the_long_text_and_not_its_place() {
    let s = Sandbox::new();
    let save = |name: &str, data| fs::write(s.0.join(name), data).unwrap();
    let inline = f64::from_le_bytes(*b"original");
    let table = vec![
        ("id".into(), vec![1., 2., 3.]),
        ("note".into(), vec![inline, 0., inline]),
    ];
    save("inline.dta", stata_with(&table, 8, &[]));
    save("a.dta", long_stata(b"original", 1));
    save("b.dta", long_stata(b"original", 3));
    save("c.dta", long_stata(b"Original", 1));
    let id = |name: &str| {
        let said = s.ok(&["show", name, "--table-id"]);
        said[said.find("t1:").unwrap()..].trim().to_string()
    };
    let shown = s.ok(&["show", "a.dta", "--json"]);
    assert_eq!(shown.matches("original").count(), 2);
    assert!(shown.contains(r#""values":["2",""]"#));
    for name in ["inline.dta", "b.dta"] {
        assert_eq!(id("a.dta"), id(name));
        let same = s.ok(&["diff", "--files", "a.dta", name]);
        assert!(same.contains("0 added, 0 removed, 0 changed"), "{same}");
    }
    assert_ne!(id("a.dta"), id("c.dta"));
    for key in [false, true] {
        let mut args = vec!["diff", "--files", "a.dta", "c.dta", "--json"];
        if key {
            args.extend(["--key", "id"]);
        }
        let diff = s.ok(&args);
        assert!(diff.contains(r#""changed":2"#), "{diff}");
        assert_eq!(diff.matches(r#""differs":[1]"#).count(), 2, "{diff}");
        assert_eq!(diff.matches("Original").count(), 2, "{diff}");
        assert!(!diff.contains("not compared"), "{diff}");
    }
}
#[test]
fn unread_stata_strings_never_give_a_table_id() {
    let s = Sandbox::new();
    let mut binary = long_stata(b"abc", 1);
    let at = binary.windows(3).position(|v| v == b"GSO").unwrap();
    binary[at + 15] = 129;
    let mut broken = long_stata(b"abc", 1);
    broken[at + 7] = 3;
    for (name, file) in [
        ("binary.dta", binary),
        ("broken.dta", broken),
        ("large.dta", long_stata(&vec![b'x'; 2 << 20], 1)),
    ] {
        fs::write(s.0.join(name), file).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(["show", name, "--table-id"])
            .current_dir(&s.0)
            .output()
            .unwrap();
        assert!(!out.status.success(), "{name}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("no-table-id"));
    }
    let shown = s.ok(&["show", "binary.dta", "--json"]);
    assert!(shown.contains(r#""not_read":"long string""#), "{shown}");
    fs::write(s.0.join("text.dta"), long_stata(b"abc", 1)).unwrap();
    let skipped = s.ok(&["diff", "--no-index", "text.dta", "binary.dta"]);
    assert!(
        skipped.contains("long strings in column note are not compared"),
        "{skipped}"
    );
}
#[test]
fn a_key_tracks_one_stata_string_across_saves() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    for (word, at, message) in [
        ("original", 1, "first"),
        ("original", 3, "saved again"),
        ("edited", 1, "corrected"),
    ] {
        fs::write(s.0.join("notes.dta"), long_stata(word.as_bytes(), at)).unwrap();
        s.ok(&["add", "notes.dta"]);
        s.ok(&["commit", "-m", message]);
    }
    let text = s.ok(&[
        "log",
        "--key",
        "id=3",
        "--columns",
        "note",
        "--",
        "notes.dta",
    ]);
    assert!(
        text.contains("original -> edited") && !text.contains("saved again"),
        "{text}"
    );
}

#[test]
fn changes_after_the_last_stata_row_count_in_history() {
    let s = Sandbox::new();
    let mut text = vec![b'x'; 300_000];
    let save = |text: &[u8]| fs::write(s.0.join("notes.dta"), long_stata(text, 1)).unwrap();
    save(&text);
    s.ok(&["init"]);
    s.ok(&["add", "notes.dta"]);
    s.ok(&["commit", "-m", "before"]);
    text[290_000] = b'y';
    save(&text);
    s.ok(&["add", "notes.dta"]);
    let staged = s.ok(&["diff", "--staged"]);
    assert!(staged.contains("0 added, 0 removed, 2 changed"), "{staged}");
    s.ok(&["commit", "-m", "after"]);
    let history = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(history.contains("changed in: note (2)"), "{history}");
    s.ok(&["fsck"]);
}
#[test]
fn files_of_fixed_rows_keep_their_columns() {
    let first = numbers(60_000);
    let mut order = first.clone();
    order.rotate_left(2);
    let mut added = order.clone();
    let mut x = Random(9);
    let flags = (0..60_000).map(|_| x.next(2) as f64).collect();
    added.insert(1, ("flag".into(), flags));
    let mut edited = added.clone();
    edited[3].1[41_234] = 7.25;
    let price = edited.iter().position(|(name, _)| name == "price").unwrap();
    edited[price].1[100] = 0.5;
    let mut shorter = edited.clone();
    for (_, cells) in &mut shorter {
        drop(cells.drain(20_000..20_010));
        cells.push(1.0)
    }
    let tables = [first, order, added, edited, shorter];
    for (name, write) in [
        ("t.sas7bdat", sas as fn(&Numbers) -> Vec<u8>),
        ("t.dta", stata),
    ] {
        let versions = tables.each_ref().map(write);
        let s = Sandbox::new();
        let took = commit(&s, name, &versions, &[]);
        println!("{name} {took:?}");
        assert!(took[1] < took[0] / 10, "{name} {took:?}");
        assert!(took[2] < took[0] / 4, "{name} {took:?}");
        assert!(took[3] < took[0] / 20, "{name} {took:?}");
        assert!(took[4] < took[0] / 4, "{name} {took:?}");
        restores(&s, name, &versions);
        let diff = |a: usize, b: usize| s.ok(&["diff", &format!("HEAD~{a}"), &format!("HEAD~{b}")]);
        let moved = diff(4, 3);
        let tags: Vec<&str> = moved
            .lines()
            .find(|l| l.contains("  !"))
            .unwrap()
            .split_whitespace()
            .collect();
        assert!(tags[0] == "!" && tags[1..].contains(&":"), "{moved}");
        let more = diff(3, 2);
        let lines = more.lines().skip_while(|l| !l.contains("  !"));
        let mut lines = lines.map(|line| line.split_whitespace());
        assert!(lines.next().unwrap().eq(["!", "+++"]), "{more}");
        assert!(lines.next().unwrap().any(|name| name == "flag"), "{more}");
        let cells = diff(2, 1);
        assert!(cells.contains("2 changed"), "{cells}");
        assert!(
            cells.contains("price") && cells.contains("->0.5"),
            "{cells}"
        );
        let rows = s.ok(&["diff", "HEAD~1", "HEAD"]);
        assert!(
            rows.contains("1 added") && rows.contains("10 removed"),
            "{rows}"
        );
        s.ok(&["gc"]);
        restores(&s, name, &versions);
    }
}
#[test]
fn columns_are_found_far_into_a_file() {
    // The headers alone do not tell where the rows of these files end.
    let first = numbers(300_000);
    let mut added = first.clone();
    let flags = (0..300_000).map(|n| (n % 3) as f64).collect();
    added.insert(1, ("flag".into(), flags));
    let write = [sas as fn(&Numbers) -> Vec<u8>, stata];
    std::thread::scope(|scope| {
        for (name, write) in ["t.sas7bdat", "t.dta"].into_iter().zip(write) {
            let versions = [&first, &added].map(write);
            scope.spawn(move || {
                let s = Sandbox::new();
                let took = commit(&s, name, &versions, &[]);
                println!("{name} {took:?}");
                assert!(took[1] < took[0] / 5, "{name} {took:?}");
                restores(&s, name, &versions);
            });
        }
    });
}
#[test]
fn a_column_leaves_a_wide_table_that_packs_well() {
    // Copies of whole stretches are short next to such rows, and still far longer than
    // what the columns take.
    let mut x = Random(0x51de);
    let names = ["firm", "month", "flag", "name", "code"];
    let mut first = vec![names.map(String::from).to_vec()];
    for n in 0..40_000u64 {
        first.push(vec![
            format!("{}", 10_000 + n / 120),
            format!("{}-{:02}-28", 1990 + n % 120 / 12, 1 + n % 12),
            format!("{}", x.next(2)),
            format!("{:<260}", format!("Company {}", n / 120)),
            format!("{}", x.next(8)),
        ]);
    }
    let mut fewer = first.clone();
    for row in &mut fewer {
        row.remove(2);
    }
    let versions = [&first, &fewer].map(|t| csv(t, "\n"));
    let s = Sandbox::new();
    let took = commit(&s, "t.csv", &versions, &[]);
    assert!(took[1] < took[0] / 3, "{took:?}");
    restores(&s, "t.csv", &versions);
}
/// What people do to a dataset between two versions: drop years, keep one kind of row, add
/// a variable, or compute one again. Each of it is counted exactly, in every format.
fn filters_and_new_variables(format: &str) {
    // Enough that a block which was dropped is longer than all that is held at once. A
    // workbook is held as a whole, and is slow to write.
    let rows = if format == "xlsx" { 60_000 } else { 300_000 };
    let mut x = Random(0xda7a);
    let kinds = 4;
    let mut cells = [const { Vec::new() }; 6];
    for n in 0..rows {
        let row = [
            1990.0 + (n / 9000) as f64,
            10_000.0 + x.next(3000) as f64,
            x.next(1 << 30) as f64,
            x.next(5000) as f64,
            x.next(kinds) as f64,
            x.next(1 << 30) as f64,
        ];
        cells.iter_mut().zip(row).for_each(|(c, v)| c.push(v))
    }
    let names = ["year", "firm", "shares", "price", "kind", "extra"];
    // Rows that stay, whether a variable is new, and whether one is computed again.
    let make = |keep: &dyn Fn(usize) -> bool, more: bool, again: bool| -> (Numbers, usize) {
        let kept: Vec<usize> = (0..rows).filter(|&n| keep(n)).collect();
        let take = |c: usize| {
            let factor = if again && c == 3 { 7.0 } else { 1.0 };
            let new = if factor > 1.0 { 100_000.0 } else { 0.0 };
            kept.iter().map(|&n| cells[c][n] * factor + new).collect()
        };
        let table = (0..names.len() - usize::from(!more)).map(|c| (names[c].to_string(), take(c)));
        (table.collect(), kept.len())
    };
    let text = |table: &Numbers| {
        let mut out = names[..table.len()].join(",");
        for n in 0..table[0].1.len() {
            let row: Vec<String> = table.iter().map(|c| c.1[n].to_string()).collect();
            out.push('\n');
            out.push_str(&row.join(","))
        }
        out.push('\n');
        out.into_bytes()
    };
    let kind = |n: usize| cells[4][n];
    type Keep<'a> = &'a dyn Fn(usize) -> bool;
    let keeps: [Keep<'_>; 4] = [
        &|n| n >= rows * 3 / 5,
        &|n| kind(n) == 1.0,
        &|n| !(rows * 2 / 5..rows * 23 / 30).contains(&n) && n % 1000 != 7,
        &|_| true,
    ];
    let s = Sandbox::new();
    let write = |name: &str, table: &Numbers| {
        let bytes = match format {
            "csv" => text(table),
            "dta" => stata(table),
            "rds" => packed_rds(table),
            "xlsx" => xlsx(table),
            _ => sas_char(table),
        };
        fs::write(s.0.join(format!("{name}.{format}")), bytes).unwrap()
    };
    write("old", &make(&|_| true, false, false).0);
    for keep in keeps {
        for (more, again) in [(false, false), (true, false), (true, true)] {
            let (table, left) = make(keep, more, again);
            write("new", &table);
            let gone = rows - left;
            let files = [format!("old.{format}"), format!("new.{format}")];
            let diff = |from: usize, to: usize| {
                let args = ["diff", "--files", &files[from], &files[to]];
                let all = s.ok(&args);
                if again {
                    assert_eq!(s.ok(&[&args[..], &["--threads", "1"]].concat()), all);
                }
                all
            };
            let group = |n: usize| match n {
                0..1000 => n.to_string(),
                _ => format!("{},{:03}", n / 1000, n % 1000),
            };
            let changed = group(if again { left } else { 0 });
            let found = diff(0, 1);
            let title = found.lines().next().unwrap_or_default();
            let rows = format!("rows: 0 added, {} removed, {changed} changed", group(gone));
            let same = gone == 0 && !more;
            assert!(
                same || title.contains(&rows),
                "{format}: {title}, not {rows}"
            );
            assert_eq!(title.contains("; columns: extra added"), more, "{title}");
            // And the other way round.
            let found = diff(1, 0);
            let title = found.lines().next().unwrap_or_default();
            let rows = format!("rows: {} added, 0 removed, {changed} changed", group(gone));
            assert!(
                same || title.contains(&rows),
                "{format}: {title}, not {rows}"
            )
        }
    }
}
#[test]
fn filters_and_new_variables_are_counted_exactly_in_text() {
    filters_and_new_variables("csv")
}
#[test]
fn filters_and_new_variables_are_counted_exactly_in_stata() {
    filters_and_new_variables("dta")
}
#[test]
fn filters_and_new_variables_are_counted_exactly_in_r() {
    filters_and_new_variables("rds")
}
#[test]
fn filters_and_new_variables_are_counted_exactly_in_excel() {
    filters_and_new_variables("xlsx")
}
#[test]
fn an_r_file_that_is_not_packed_stores_only_what_changed() {
    let first = numbers(150_000);
    let mut edited = first.clone();
    edited[1].1[41_234] = 61.0;
    let mut shorter = edited.clone();
    for (_, cells) in &mut shorter {
        cells.remove(20_000);
    }
    let mut added = shorter.clone();
    added.insert(
        1,
        (
            "flag".into(),
            (1..150_000).map(|n| (n % 3) as f64).collect(),
        ),
    );
    let tables = [first, edited, shorter, added];
    let versions = tables.each_ref().map(rds);
    let s = Sandbox::new();
    let took = commit(&s, "t.rds", &versions, &[]);
    println!("{took:?}");
    assert!(took[1..].iter().all(|n| *n < took[0] / 10), "{took:?}");
    restores(&s, "t.rds", &versions);
    // The packed file, which does not fit into what is held, says the same.
    let title = |text: &str| text.lines().skip(1).collect::<Vec<_>>().join("\n");
    for n in 1..tables.len() {
        for (name, table) in [("a", &tables[n - 1]), ("b", &tables[n])] {
            fs::write(s.0.join(format!("{name}.rds")), rds(table)).unwrap();
            fs::write(s.0.join(format!("{name}.gz.rds")), packed_rds(table)).unwrap()
        }
        let plain = s.ok(&["diff", "--files", "a.rds", "b.rds", "--threads", "1"]);
        for (old, new) in [("a.gz.rds", "b.gz.rds"), ("a.rds", "b.gz.rds")] {
            let found = s.ok(&["diff", "--files", old, new, "--memory", "64MiB"]);
            assert_eq!(title(&found), title(&plain))
        }
    }
}
#[test]
fn filters_and_new_variables_are_counted_exactly_in_sas() {
    filters_and_new_variables("sas7bdat")
}
/// Mark rows of a SAS file as deleted, as SAS does: a bit in the type of their page, one
/// bit for each behind the rows of the page, and their number in the header.
fn delete(file: &mut [u8], all: usize, rows: &[usize]) {
    let per = (PAGE - 40) * 8 / (40 * 8 + 1);
    for &row in rows {
        let (page, on_it) = (row / per, row % per);
        let start = 1024 + PAGE * (1 + page);
        file[start + 32] |= 0x80;
        // How far the bits are behind the rows: on every second page not right there.
        let far = page % 2 * 3;
        file[start + 24] = far as u8;
        let bits = start + 40 + per.min(all - page * per) * 40 + far;
        file[bits + on_it / 8] |= 0x80 >> (on_it % 8);
    }
    let mark = (0xf7f7_f7f7u64 << 32).to_le_bytes();
    let at = file.windows(8).position(|w| w == mark).unwrap();
    file[at + 56] = rows.len() as u8;
}
/// Rows that SAS marks as deleted are no rows of the table: they are not shown, not
/// compared and not in its ID, as in SAS itself.
#[test]
fn deleted_rows_of_a_sas_file_are_left_out() {
    let table = numbers(5000);
    let gone = [0, 7, 1631, 1632, 3000, 3001, 4999];
    let mut kept = table.clone();
    for (_, cells) in &mut kept {
        for row in gone.iter().rev() {
            cells.remove(*row);
        }
    }
    let mut marked = sas(&table);
    delete(&mut marked, 5000, &gone);
    let s = Sandbox::new();
    fs::write(s.0.join("marked.sas7bdat"), &marked).unwrap();
    fs::write(s.0.join("kept.sas7bdat"), sas(&kept)).unwrap();
    fs::write(s.0.join("whole.sas7bdat"), sas(&table)).unwrap();
    let shown = s.ok(&["show", "marked.sas7bdat", "--json"]);
    let first = shown.lines().next().unwrap();
    assert!(
        first.contains("\"rows\":4993,") && first.contains("\"notes\":[]"),
        "{first}"
    );
    let rows = |name: &str| {
        let json = s.ok(&["show", name, "--json"]);
        let rows: Vec<_> = json
            .lines()
            .filter(|l| l.contains("\"type\":\"row\""))
            .collect();
        rows.join("\n")
    };
    assert_eq!(rows("marked.sas7bdat"), rows("kept.sas7bdat"));
    let id = |name: &str| {
        let said = s.ok(&["show", name, "--table-id"]);
        said[said.find("t1:").unwrap()..].trim().to_string()
    };
    assert_eq!(id("marked.sas7bdat"), id("kept.sas7bdat"));
    assert_ne!(id("marked.sas7bdat"), id("whole.sas7bdat"));
    let same = s.ok(&["diff", "--files", "marked.sas7bdat", "kept.sas7bdat"]);
    assert!(
        same.contains("  rows: 0 added, 0 removed, 0 changed; "),
        "{same}"
    );
    assert!(!same.contains("deleted"), "{same}");
    // Against the file before the rows were deleted, they are the rows that were removed.
    for threads in ["1", "4"] {
        let less = s.ok(&[
            "--threads",
            threads,
            "diff",
            "--files",
            "whole.sas7bdat",
            "marked.sas7bdat",
        ]);
        assert!(
            less.contains("  rows: 0 added, 7 removed, 0 changed; "),
            "{less}"
        );
    }
}
/// A number as an IBM mainframe holds it, which is how a SAS transport file has it.
fn ibm(v: f64) -> [u8; 8] {
    if v == 0.0 {
        return [0; 8];
    }
    let (mut part, mut power) = (v.abs(), 64u8);
    while part >= 1.0 {
        part /= 16.0;
        power += 1
    }
    while part < 1.0 / 16.0 {
        part *= 16.0;
        power -= 1
    }
    let mut out = ((part * 2f64.powi(56)) as u64).to_be_bytes();
    out[0] = power | if v < 0.0 { 0x80 } else { 0 };
    out
}
/// A SAS transport file of version 5: records of 80 bytes, and blanks behind the rows.
fn xpt(table: &Numbers) -> Vec<u8> {
    let record = |text: &str| format!("{text:<80}").into_bytes();
    let header = |name: &str, numbers: &str| {
        record(&format!(
            "HEADER RECORD*******{name:<8}HEADER RECORD!!!!!!!{numbers:0<30}"
        ))
    };
    let mut out = header("LIBRARY", "");
    out.extend(record("SAS     SAS     SASLIB  9.4     X64_10PR"));
    out.extend(record("25DEC26:10:00:00"));
    out.extend(header("MEMBER", "000000000000000001600000000140"));
    out.extend(header("DSCRPTR", ""));
    out.extend(record("SAS     T       SASDATA 9.4     X64_10PR"));
    out.extend(record("25DEC26:10:00:00"));
    out.extend(header("NAMESTR", &format!("{:010}", table.len())));
    for (n, (name, _)) in table.iter().enumerate() {
        let mut d = vec![0; 140];
        d[1] = 1;
        d[5] = 8;
        d[7] = n as u8 + 1;
        d[8..16].copy_from_slice(format!("{name:<8}").as_bytes());
        d[16..64].fill(b' ');
        d[84..88].copy_from_slice(&(n as u32 * 8).to_be_bytes());
        out.extend(d)
    }
    out.resize(out.len().div_ceil(80) * 80, b' ');
    out.extend(header("OBS", ""));
    for row in 0..table[0].1.len() {
        table
            .iter()
            .for_each(|(_, cells)| out.extend(ibm(cells[row])))
    }
    out.resize(out.len().div_ceil(80) * 80, b' ');
    out
}
#[test]
fn sas_transport_files_are_stored_shown_and_compared() {
    let first = numbers(30_000);
    let mut edited = first.clone();
    edited[2].1[12_345] = 61.5;
    let mut shorter = edited.clone();
    for (_, cells) in &mut shorter {
        cells.remove(20_000);
    }
    let versions = [&first, &edited, &shorter].map(xpt).to_vec();
    let s = Sandbox::new();
    commit(&s, "t.xpt", &versions, &[]);
    restores(&s, "t.xpt", &versions);
    let shown = s.ok(&["show", "HEAD~2:t.xpt", "--rows", "12346"]);
    assert!(shown.contains("xpt  30,000 rows, 5 columns"), "{shown}");
    assert!(shown.contains(&first[3].1[12_345].to_string()), "{shown}");
    let changed = s.ok(&["diff", "HEAD~2", "HEAD~1"]);
    assert!(
        changed.contains("  rows: 0 added, 0 removed, 1 changed; "),
        "{changed}"
    );
    assert!(changed.contains("61.5"), "{changed}");
    let removed = s.ok(&["diff", "HEAD~1", "HEAD"]);
    assert!(
        removed.contains("  rows: 0 added, 1 removed, 0 changed; "),
        "{removed}"
    );
    // The same table as a Stata file: no row differs, and it has the same ID.
    fs::write(s.0.join("t.dta"), stata(&shorter)).unwrap();
    let same = s.ok(&["diff", "--files", "t.xpt", "t.dta"]);
    assert!(
        same.contains("  rows: 0 added, 0 removed, 0 changed; "),
        "{same}"
    );
    let id = |name: &str| {
        let said = s.ok(&["show", name, "--table-id"]);
        said[said.find("t1:").unwrap()..].trim().to_string()
    };
    assert_eq!(id("t.xpt"), id("t.dta"));
    // A file with a second table: stored like any file, and not shown as one table.
    let mut two = xpt(&first);
    two.extend(&xpt(&edited)[240..]);
    fs::write(s.0.join("two.xpt"), &two).unwrap();
    let said = s.ok(&["show", "two.xpt"]);
    assert!(
        said.contains("the file holds more than one table"),
        "{said}"
    );
    s.ok(&["add", "two.xpt"]);
    s.ok(&["commit", "-a", "-m", "two tables"]);
    s.ok(&["checkout", "HEAD", "--output", "both", "--", "two.xpt"]);
    assert_eq!(fs::read(s.0.join("both")).unwrap(), two);
}
/// SAS leaves a deleted row in the file and counts it in the header. dvn shows such rows,
/// so it has to say so, to a program as well, and gives the table no ID.
#[test]
fn a_sas_file_with_deleted_rows_says_so() {
    let table = numbers(300);
    let s = Sandbox::new();
    for (name, write) in [("a", sas as fn(&Numbers) -> Vec<u8>), ("b", sas_char)] {
        let name = format!("{name}.sas7bdat");
        let mut file = write(&table);
        let note = "some rows may be marked as deleted, and are shown as well";
        fs::write(s.0.join(&name), &file).unwrap();
        assert!(!s.ok(&["show", &name]).contains(note));
        assert!(
            s.ok(&["show", &name, "--table-id"])
                .contains("table ID: t1:")
        );
        // The subheader with the size of a row: its eighth number counts deleted rows.
        let mark = (0xf7f7_f7f7u64 << 32).to_le_bytes();
        let at = file.windows(8).position(|w| w == mark).unwrap();
        file[at + 56] = 2;
        fs::write(s.0.join(&name), &file).unwrap();
        assert!(s.ok(&["show", &name]).contains(note));
        for limit in ["0", "1000"] {
            let json = s.ok(&["show", &name, "--json", "--limit", limit]);
            let first = json.lines().next().unwrap();
            assert!(
                first.contains(&format!("\"notes\":[\"{note}\"]")),
                "{first}"
            );
        }
        let out = Command::new(env!("CARGO_BIN_EXE_dvn"))
            .args(["show", &name, "--table-id"])
            .current_dir(&s.0)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(said.contains("marks rows as deleted"), "{said}");
    }
}
#[test]
fn sas_and_stata_files_are_compared_with_each_other() {
    let first = numbers(20_000);
    let mut edited = first.clone();
    edited[1].1[11_234] = 61.0;
    let s = Sandbox::new();
    fs::write(s.0.join("a.sas7bdat"), sas(&first)).unwrap();
    fs::write(s.0.join("packed.sas7bdat"), sas_char(&first)).unwrap();
    fs::write(s.0.join("b.dta"), stata(&edited)).unwrap();
    for old in ["a.sas7bdat", "packed.sas7bdat"] {
        for pair in [[old, "b.dta"], ["b.dta", old]] {
            let found = s.ok(&[&["diff", "--files"][..], &pair].concat());
            assert!(
                found.contains("  rows: 0 added, 0 removed, 1 changed; "),
                "{found}"
            );
            assert!(found.contains("\n  1  11,235  ->"), "{found}");
        }
    }
}
#[test]
fn rows_of_compressed_sas_files_are_compared() {
    let first = numbers(60_000);
    let mut edited = first.clone();
    // As many bytes as before, so that the pages behind it stay as they are.
    edited[1].1[41_234] = 61.0;
    let mut shorter = edited.clone();
    for (_, cells) in &mut shorter {
        cells.remove(20_000);
    }
    let mut every = shorter.clone();
    every[1].1.iter_mut().for_each(|month| *month += 100.0);
    let writers = [sas as fn(&Numbers) -> Vec<u8>, sas_char, sas_binary];
    let bytes = |text: &str| text.rfind(" (").map(|at| text[..at].to_string());
    let mut told = Vec::new();
    for (n, write) in writers.into_iter().enumerate() {
        let versions = [&first, &edited, &shorter, &every, &every, &first].map(write);
        let mut versions = versions.to_vec();
        // The last but one is written in another way.
        versions[4] = writers[(n + 1) % 3](&every);
        let s = Sandbox::new();
        commit(&s, "t.sas7bdat", &versions, &[]);
        restores(&s, "t.sas7bdat", &versions);
        let diff = |a: usize, b: usize, more: &[&str]| {
            let revs = [format!("HEAD~{a}"), format!("HEAD~{b}")];
            let out = s.ok(&[&["diff", &revs[0], &revs[1]], more].concat());
            let (line, below) = out.split_once('\n').unwrap();
            // The header counts the pages, and only packed rows of another length change that.
            let below = below.lines().filter(|l| !l.contains("outside its rows"));
            let below: String = below.map(|l| format!("{l}\n")).collect();
            (bytes(line).unwrap(), below)
        };
        let one = diff(5, 4, &[]);
        assert!(
            one.0
                .ends_with("rows: 0 added, 0 removed, 1 changed; 60,000 rows, 5 columns"),
            "{one:?}"
        );
        assert!(
            one.1.contains("\n  1  41,235  ->   10687  14->61"),
            "{one:?}"
        );
        for options in [
            &["--numbers"][..],
            &["--threads", "1", "--memory", "32MiB"],
            &["--threads", "7"],
        ] {
            assert_eq!(diff(5, 4, options), one);
        }
        let gone = diff(4, 3, &[]);
        assert!(
            gone.0
                .contains("0 added, 1 removed, 0 changed; 60,000 -> 59,999 rows")
        );
        assert!(
            gone.1.contains("\n  1  20,001  ---  10333     20"),
            "{gone:?}"
        );
        let all = diff(3, 2, &[]);
        assert!(all.0.contains("0 added, 0 removed, 59,999 changed;"));
        assert!(
            all.1.contains("column month changed in all 59,999 rows"),
            "{all:?}"
        );
        let same = diff(2, 1, &[]);
        assert!(
            same.0.contains("0 added, 0 removed, 0 changed;"),
            "{same:?}"
        );
        assert!(same.1.contains("no row differs"), "{same:?}");
        // The working file against the last commit.
        fs::write(s.0.join("t.sas7bdat"), &versions[1]).unwrap();
        let out = s.ok(&["diff"]);
        let (line, below) = out.split_once('\n').unwrap();
        assert_eq!((bytes(line).unwrap(), below.to_string()), one);
        told.push([one, gone, all]);
    }
    assert_eq!(told[0], told[1]);
    assert_eq!(told[0], told[2]);
}

/// Trades with a number, a price that may be null, a venue, and a list of tags.
#[derive(Clone)]
struct Trades {
    id: Vec<i64>,
    price: Vec<Option<f64>>,
    venue: Vec<&'static str>,
    tags: Vec<i32>,
}
impl Trades {
    fn new(rows: usize) -> Self {
        let venues = ["north", "south", "", "west"];
        Self {
            id: (1..=rows as i64).collect(),
            price: (0..rows)
                .map(|n| (n % 11 != 5).then_some((n * 37 % 4000) as f64 / 4.0))
                .collect(),
            venue: (0..rows).map(|n| venues[n * n % 7 % 4]).collect(),
            tags: (0..rows as i32).collect(),
        }
    }
    fn remove(&mut self, row: usize) {
        self.id.remove(row);
        self.price.remove(row);
        self.venue.remove(row);
        self.tags.remove(row);
    }
    /// A Parquet file with row groups of this length.
    fn file(&self, group: usize, dictionary: bool) -> Vec<u8> {
        use parquet::{
            data_type::{ByteArray, ByteArrayType, DoubleType, Int32Type, Int64Type},
            file::{properties::WriterProperties, writer::SerializedFileWriter},
            schema::parser::parse_message_type,
        };
        let schema = parse_message_type(
            "message trades {
                required int64 id;
                optional double price;
                required binary venue (string);
                repeated int32 tags;
            }",
        );
        let say = WriterProperties::builder().set_dictionary_enabled(dictionary);
        let mut out = Vec::new();
        let schema = schema.unwrap().into();
        let mut to = SerializedFileWriter::new(&mut out, schema, say.build().into()).unwrap();
        for from in (0..self.id.len()).step_by(group) {
            let rows = from..self.id.len().min(from + group);
            let ones = vec![1; rows.len()];
            let mut group = to.next_row_group().unwrap();
            let mut next = group.next_column().unwrap().unwrap();
            let ids = &self.id[rows.clone()];
            next.typed::<Int64Type>()
                .write_batch(ids, None, None)
                .unwrap();
            next.close().unwrap();
            let mut next = group.next_column().unwrap().unwrap();
            let prices = &self.price[rows.clone()];
            let some: Vec<f64> = prices.iter().flatten().copied().collect();
            let levels: Vec<i16> = prices.iter().map(|v| v.is_some().into()).collect();
            let typed = next.typed::<DoubleType>();
            typed.write_batch(&some, Some(&levels), None).unwrap();
            next.close().unwrap();
            let mut next = group.next_column().unwrap().unwrap();
            let venues = self.venue[rows.clone()].iter();
            let venues: Vec<ByteArray> = venues.map(|v| ByteArray::from(*v)).collect();
            let typed = next.typed::<ByteArrayType>();
            typed.write_batch(&venues, None, None).unwrap();
            next.close().unwrap();
            let mut next = group.next_column().unwrap().unwrap();
            let starts = vec![0; rows.len()];
            let typed = next.typed::<Int32Type>();
            let tags = &self.tags[rows];
            typed.write_batch(tags, Some(&ones), Some(&starts)).unwrap();
            next.close().unwrap();
            group.close().unwrap();
        }
        to.close().unwrap();
        out
    }
}
#[test]
fn a_key_crosses_parquet_pages_and_row_groups() {
    let s = Sandbox::new();
    s.ok(&["init"]);
    let mut trades = Trades::new(25_000);
    trades.venue[16_384] = "east";
    trades.id[1] = i64::MAX;
    trades.price[22_000] = Some(-1.25);
    fs::write(s.0.join("trades.parquet"), trades.file(9000, true)).unwrap();
    s.ok(&["add", "."]);
    s.ok(&["commit", "-m", "first"]);
    let lookup = |key: &str| {
        let log = s.ok(&[
            "log",
            "--json",
            "--key",
            key,
            "--columns",
            "id,venue",
            "--",
            "trades.parquet",
        ]);
        let first: serde_json::Value = serde_json::from_str(log.lines().next().unwrap()).unwrap();
        first["observation"]["new"].clone()
    };
    assert_eq!(lookup("venue=east")["id"], "16385");
    assert_eq!(lookup("price=-1.25")["id"], "22001");
    assert_eq!(lookup("id=9223372036854775807")["id"], i64::MAX.to_string());
    assert!(lookup("id=0001").is_null());
    assert!(lookup("price=null").is_null());
}

#[test]
fn rows_of_parquet_files_are_compared() {
    let first = Trades::new(100_000);
    let mut edited = first.clone();
    edited.price[2] = None;
    edited.venue[70_001] = "east";
    let mut shorter = edited.clone();
    shorter.remove(45_000);
    let mut damaged = shorter.file(30_000, true);
    damaged[4..20].fill(0xff);
    let versions = [
        first.file(30_000, true),
        edited.file(30_000, true),
        shorter.file(30_000, true),
        shorter.file(30_000, false),
        shorter.file(99_999, false),
        damaged,
    ];
    let s = Sandbox::new();
    commit(&s, "t.parquet", &versions, &[]);
    restores(&s, "t.parquet", &versions);
    // The sizes at the end of the line are left out.
    let diff = |new: usize, more: &[&str]| {
        let revs = [format!("HEAD~{}", 6 - new), format!("HEAD~{}", 5 - new)];
        let out = s.ok(&[&["diff", "--width", "100", &revs[0], &revs[1]], more].concat());
        let (line, below) = out.split_once('\n').unwrap();
        format!("{}\n{below}", &line[..line.rfind(" (").unwrap()])
    };
    let expected = [
        "modified  t.parquet  rows: 0 added, 0 removed, 2 changed; 100,000 rows, 4 columns\n\
         \x20 changed in: price (1), venue (1)\n\
         \x20 #     row  @@      id  price       venue        tags\n\
         \x20 1       3  ->       3  18.5->null  north        [2]\n\
         \x20 2  70,002  ->   70002  509.25      south->east  [70001]\n",
        "modified  t.parquet  rows: 0 added, 1 removed, 0 changed; 100,000 -> 99,999 rows, 4 columns\n\
         \x20 #     row  @@      id  price  venue  tags\n\
         \x20 1  45,001  ---  45001    250         [45000]\n",
        "modified  t.parquet  rows: 0 added, 0 removed, 0 changed; 99,999 rows, 4 columns\n\
         \x20 stored in another way, with the same values: id (4 of 4 row groups), price (4 of 4), venue (4 of 4), tags (4 of 4)\n",
        "modified  t.parquet  rows: 0 added, 0 removed, 0 changed; 99,999 rows, 4 columns\n\
         \x20 no row differs, but they are in other row groups than before\n",
        "modified  t.parquet  rows: 99,999 (same); 4 columns\n\
         \x20 the row groups differ, so columns were not compared\n\
         \x20 changed rows are not listed: a page is damaged, or stored in a way that dvn does not know\n",
    ];
    for (n, expected) in expected.iter().enumerate() {
        for options in [
            &[][..],
            &["--threads", "1", "--memory", "32MiB"],
            &["--threads", "7", "--memory", "2GiB"],
        ] {
            assert_eq!(diff(n + 1, options), *expected, "{options:?}")
        }
    }
}
