//! Tables whose columns change, committed and restored through the command.

mod arrays;
mod contract;
mod damaged;
mod excel;
mod feather;
mod forget;
mod ident;
#[path = "tables/ipac.rs"]
mod ipac;
mod library;
mod paired;
#[path = "tables/parquet.rs"]
mod parquet_cases;
#[path = "tables/sas.rs"]
mod sas;
mod spss;
#[path = "tables/stata.rs"]
mod stata;
#[path = "tables/storage.rs"]
mod storage;

use parquet_cases::lists;
use sas::sas_binary;
use sas::{sas, sas_char};
use stata::long_stata;
use std::{
    fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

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
