mod comparison;
mod files;
mod groups;
mod keys;
mod records;
mod values;

use super::pages::differences;
use super::pages::unpack;
use super::values::minimal;
use super::*;
use bytes::Bytes;
use parquet::basic::Encoding;
use parquet::{
    data_type::{ByteArray, DataType, Int96},
    errors::Result as Decoded,
};

use crate::{
    format::{Id, id},
    table::parquet::{describe, load},
};

use parquet::{
    basic::{ConvertedType, LogicalType, TimeUnit},
    file::{
        properties::{WriterProperties, WriterVersion},
        writer::{SerializedColumnWriter, SerializedFileWriter},
    },
};

/// A version in memory, in pieces of a fixed length.
pub struct Mem<'a>(pub &'a [u8]);

const PIECE: u64 = 1 << 16;

impl Text for Mem<'_> {
    fn after(&mut self, at: u64, end: u64) -> Result<&[u8]> {
        let stop = (at - at % PIECE + PIECE).min(end).min(self.0.len() as u64);
        Ok(self.0.get(at as usize..stop as usize).unwrap_or(&[]))
    }
    fn before(&mut self, _: u64, _: u64) -> Result<&[u8]> {
        unreachable!()
    }
    fn piece(&self, at: u64) -> (Id, u64, u64) {
        let from = at - at % PIECE;
        let stop = (from + PIECE).min(self.0.len() as u64);
        let name = id(b'B', &self.0[from as usize..stop as usize]);
        (name, at - from, stop - at)
    }
}

pub fn with<R>(file: &[u8], f: impl FnOnce(&Footer<'_>) -> R) -> Option<R> {
    let (bytes, end) = load(file.len() as u64, &mut Mem(file)).unwrap()?;
    Some(f(&Footer::read(&bytes, end)?))
}

/// Values of one column in the order of the rows.
#[derive(Clone)]
pub enum Data {
    Bool(Vec<Option<bool>>),
    Short(Vec<Option<i32>>),
    Long(Vec<Option<i64>>),
    Old(Vec<Option<[u32; 3]>>),
    Single(Vec<Option<f32>>),
    Double(Vec<Option<f64>>),
    Bytes(Vec<Option<Vec<u8>>>),
    Fixed(Vec<Option<Vec<u8>>>, i32),
}

#[derive(Clone)]
pub struct Column {
    pub name: &'static str,
    pub data: Data,
    /// Whether it is in a structure named `s`.
    pub nested: bool,
    logical: Option<LogicalType>,
    converted: ConvertedType,
    /// Scale and precision.
    digits: (i32, i32),
    required: bool,
    pub encoding: Option<Encoding>,
}

pub fn column(name: &'static str, data: Data) -> Column {
    Column {
        name,
        data,
        nested: false,
        logical: None,
        converted: ConvertedType::NONE,
        digits: (-1, -1),
        required: false,
        encoding: None,
    }
}

impl Column {
    pub fn of(mut self, logical: LogicalType) -> Self {
        self.logical = Some(logical);
        self
    }
    fn number(mut self, scale: i32) -> Self {
        self.digits = (scale, 4);
        self.of(LogicalType::decimal(scale, 4))
    }
    fn coded(mut self, encoding: Encoding) -> Self {
        self.encoding = Some(encoding);
        self
    }
    fn write(&self, to: &mut SerializedColumnWriter<'_>, rows: Range<usize>) {
        fn put<T: DataType, V: Clone>(
            to: &mut SerializedColumnWriter<'_>,
            values: &[Option<V>],
            required: bool,
            f: impl Fn(V) -> T::T,
        ) {
            let levels: Vec<i16> = values.iter().map(|v| v.is_some().into()).collect();
            let values: Vec<T::T> = values.iter().flatten().cloned().map(f).collect();
            let levels = (!required).then_some(&levels[..]);
            to.typed::<T>().write_batch(&values, levels, None).unwrap();
        }
        use parquet::data_type as t;
        let need = self.required;
        match &self.data {
            Data::Bool(v) => put::<t::BoolType, _>(to, &v[rows], need, |v| v),
            Data::Short(v) => put::<t::Int32Type, _>(to, &v[rows], need, |v| v),
            Data::Long(v) => put::<t::Int64Type, _>(to, &v[rows], need, |v| v),
            Data::Old(v) => put::<t::Int96Type, _>(to, &v[rows], need, |v| {
                let mut old = Int96::new();
                old.set_data(v[0], v[1], v[2]);
                old
            }),
            Data::Single(v) => put::<t::FloatType, _>(to, &v[rows], need, |v| v),
            Data::Double(v) => put::<t::DoubleType, _>(to, &v[rows], need, |v| v),
            Data::Bytes(v) => put::<t::ByteArrayType, _>(to, &v[rows], need, ByteArray::from),
            Data::Fixed(v, _) => put::<t::FixedLenByteArrayType, _>(to, &v[rows], need, |v| {
                ByteArray::from(v).into()
            }),
        }
    }
}

/// A file with row groups of these lengths and pages of a few hundred rows.
pub fn file(columns: &[Column], groups: &[usize], second: bool) -> Vec<u8> {
    let fields = columns.iter().map(|c| {
        let (stored, length) = match &c.data {
            Data::Bool(_) => (Physical::BOOLEAN, -1),
            Data::Short(_) => (Physical::INT32, -1),
            Data::Long(_) => (Physical::INT64, -1),
            Data::Old(_) => (Physical::INT96, -1),
            Data::Single(_) => (Physical::FLOAT, -1),
            Data::Double(_) => (Physical::DOUBLE, -1),
            Data::Bytes(_) => (Physical::BYTE_ARRAY, -1),
            Data::Fixed(_, n) => (Physical::FIXED_LEN_BYTE_ARRAY, *n),
        };
        let field = Type::primitive_type_builder(c.name, stored)
            .with_length(length)
            .with_logical_type(c.logical.clone())
            .with_converted_type(c.converted)
            .with_scale(c.digits.0)
            .with_precision(c.digits.1)
            .with_repetition(match c.required {
                true => Repetition::REQUIRED,
                false => Repetition::OPTIONAL,
            });
        let field = Arc::new(field.build().unwrap());
        match c.nested {
            true => {
                let group = Type::group_type_builder("s")
                    .with_repetition(Repetition::REQUIRED)
                    .with_fields(vec![field]);
                Arc::new(group.build().unwrap())
            }
            false => field,
        }
    });
    let schema = Type::group_type_builder("r")
        .with_fields(fields.collect())
        .build()
        .unwrap();
    let mut say = WriterProperties::builder()
        .set_data_page_row_count_limit(300)
        .set_write_batch_size(100)
        .set_writer_version(match second {
            true => WriterVersion::PARQUET_2_0,
            false => WriterVersion::PARQUET_1_0,
        });
    for c in columns {
        if let Some(encoding) = c.encoding {
            let path = ColumnPath::new(vec![c.name.into()]);
            say = say
                .set_column_dictionary_enabled(path.clone(), false)
                .set_column_encoding(path, encoding)
        }
    }
    let mut out = Vec::new();
    let mut to =
        SerializedFileWriter::new(&mut out, Arc::new(schema), Arc::new(say.build())).unwrap();
    let mut from = 0;
    for rows in groups {
        let mut group = to.next_row_group().unwrap();
        for c in columns {
            let mut column = group.next_column().unwrap().unwrap();
            c.write(&mut column, from..from + rows);
            column.close().unwrap()
        }
        group.close().unwrap();
        from += rows
    }
    to.close().unwrap();
    out
}

pub fn some<V>(rows: usize, f: impl Fn(usize) -> V) -> Vec<Option<V>> {
    let null = |n: usize| n % 7 == 3 || n / 50 % 5 == 1;
    (0..rows).map(|n| (!null(n)).then(|| f(n))).collect()
}

pub fn word(n: usize) -> Vec<u8> {
    format!("{}word{}", "a".repeat(n % 5), n * n % 83)
        .repeat(n % 3)
        .into()
}

const ROWS: usize = 2000;

/// Every type in every encoding that it can have.
fn all() -> Vec<Column> {
    use Encoding as E;
    let long = |n: usize| (n as i64 - 900).pow(5) * 300;
    let fixed =
        |n: usize| (n as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15).to_be_bytes()[..5].to_vec();
    let types: [(Data, &[Encoding]); 8] = [
        (Data::Bool(some(ROWS, |n| n % 3 == 0)), &[E::PLAIN, E::RLE]),
        (
            Data::Short(some(ROWS, |n| (n as i32 - 700) * 1_000_003)),
            &[E::PLAIN, E::DELTA_BINARY_PACKED, E::BYTE_STREAM_SPLIT],
        ),
        (
            Data::Long(some(ROWS, long)),
            &[E::PLAIN, E::DELTA_BINARY_PACKED, E::BYTE_STREAM_SPLIT],
        ),
        (
            Data::Old(some(ROWS, |n| [n as u32 * 1000, 7, 2_450_000 + n as u32])),
            &[E::PLAIN],
        ),
        (
            Data::Single(some(ROWS, |n| (n as f32).sqrt())),
            &[E::PLAIN, E::BYTE_STREAM_SPLIT],
        ),
        (
            Data::Double(some(ROWS, |n| (n as f64).ln())),
            &[E::PLAIN, E::BYTE_STREAM_SPLIT],
        ),
        (
            Data::Bytes(some(ROWS, word)),
            &[E::PLAIN, E::DELTA_LENGTH_BYTE_ARRAY, E::DELTA_BYTE_ARRAY],
        ),
        (
            Data::Fixed(some(ROWS, fixed), 5),
            &[E::PLAIN, E::DELTA_BYTE_ARRAY, E::BYTE_STREAM_SPLIT],
        ),
    ];
    let mut out = Vec::new();
    for (data, encodings) in types {
        let next = |out: &Vec<Column>| {
            let name: &'static str = format!("c{}", out.len()).leak();
            column(name, data.clone())
        };
        out.push(next(&out));
        for encoding in encodings {
            out.push(next(&out).coded(*encoding))
        }
    }
    out
}

fn cells(footer: &Footer<'_>) -> Vec<Cells> {
    let columns = 0..footer.columns.len();
    columns.map(|n| Cells::of(footer, n).unwrap()).collect()
}

/// Cells of a column as they should be.
fn expected(c: &Column) -> Vec<Vec<u8>> {
    fn cell<V>(v: &[Option<V>], wide: usize, f: impl Fn(&V) -> Vec<u8>) -> Vec<Vec<u8>> {
        let one = |v: &V| [vec![1], f(v)].concat();
        v.iter()
            .map(|v| v.as_ref().map_or(vec![0; wide], one))
            .collect()
    }
    let hash = |v: &Vec<u8>| blake3::hash(v).as_bytes().to_vec();
    match &c.data {
        Data::Bool(v) => cell(v, 9, |v| u64::from(*v).to_le_bytes().into()),
        Data::Short(v) => cell(v, 9, |v| i64::from(*v).to_le_bytes().into()),
        Data::Long(v) => cell(v, 9, |v| v.to_le_bytes().into()),
        Data::Old(v) => cell(v, 33, |v| {
            let time = i128::from(v[1]) << 32 | i128::from(v[0]);
            let time = (i128::from(v[2]) - 2_440_588) * 86_400_000_000_000 + time;
            hash(&[&b"s"[..], &time.to_le_bytes()].concat())
        }),
        Data::Single(v) => cell(v, 9, |v| f64::from(*v).to_le_bytes().into()),
        Data::Double(v) => cell(v, 9, |v| v.to_le_bytes().into()),
        Data::Bytes(v) | Data::Fixed(v, _) => cell(v, 33, hash),
    }
}

/// Files of 60 rows in two row groups, written by pyarrow 21 with each compression.
pub const PACKED_FILES: [(&str, &[u8]); 5] = [
    (
        "snappy",
        include_bytes!("../../../tests/fixtures/parquet/snappy.parquet"),
    ),
    (
        "gzip",
        include_bytes!("../../../tests/fixtures/parquet/gzip.parquet"),
    ),
    (
        "zstd",
        include_bytes!("../../../tests/fixtures/parquet/zstd.parquet"),
    ),
    (
        "lz4",
        include_bytes!("../../../tests/fixtures/parquet/lz4.parquet"),
    ),
    (
        "brotli",
        include_bytes!("../../../tests/fixtures/parquet/brotli.parquet"),
    ),
];

#[test]
fn packed_files_are_read() {
    for (_, bytes) in PACKED_FILES {
        with(bytes, |footer| {
            let room = (usize::MAX, LIMIT);
            let mut rows = Rows::new(footer, Mem(bytes), cells(footer), room);
            for row in 0..60 {
                let mut show = |column| rows.show(row, column, false).unwrap().unwrap();
                let n = (row % 7 != 3).then(|| (row * row).to_string());
                let s = || format!("{}{}", "word ".repeat(row as usize % 4), row % 9);
                assert_eq!(show(0), n);
                assert_eq!(show(1), (row % 5 != 1).then(s));
            }
        })
        .unwrap();
        for at in 4..bytes.len() - 8 {
            let mut new = bytes.to_vec();
            new[at] ^= 1 << (at % 8);
            if with(&new, |_| ()).is_some() {
                let _ = say(bytes, &new, (1, 1 << 25));
            }
        }
    }
    // Two blocks of LZ4 as Hadoop stores them, each a run of plain bytes.
    let block = |s: &[u8]| {
        let n = s.len() as u8;
        [&[0, 0, 0, n, 0, 0, 0, n + 1, n << 4][..], s].concat()
    };
    let both = [block(b"one"), block(b"more")].concat();
    let mut out = [0; 7];
    assert_eq!(unpack(5, &both, &mut out, &mut None), Ok(()));
    assert_eq!(&out, b"onemore");
    assert_eq!(unpack(5, &both, &mut [0; 6], &mut None), Err(DAMAGED));
    assert_eq!(unpack(5, &both[..14], &mut out, &mut None), Err(DAMAGED));
    // The same without its frame.
    assert_eq!(unpack(5, &both[8..12], &mut out[..3], &mut None), Ok(()));
}

/// What `diff` says about two files.
pub fn say(old: &[u8], new: &[u8], limits: (usize, usize)) -> String {
    let open = |which: bool| Ok(Mem(if which { new } else { old }));
    let sizes = (old.len() as u64, new.len() as u64);
    let room = (limits, 16 << 20);
    let (_, line, below) = crate::report::tests::told(20, 100, |report| {
        describe(sizes, &open, room, report).unwrap()
    });
    format!("{line}\n{below}")
}

#[test]
fn a_panic_of_the_crate_is_only_a_reason() {
    assert_eq!(
        guarded(|| -> Decoded<()> { panic!("not shown") }),
        Err(DAMAGED)
    );
    assert!(!crate::table::INSIDE.get());
    assert_eq!(guarded(|| Ok(1)), Ok(1));
}
