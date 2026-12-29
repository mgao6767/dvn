//! Dense arrays. Single grids read contiguous rows along the fastest axis.
//! A container with several arrays uses the same row walker, with one
//! measurement per row and the dataset and coordinates alongside it.
use super::{
    diff::{self, Answer, Number, Plan, Rows, Value},
    layout::{COLUMNS, Column, Format, HEADER, Kind, plain, uint},
    r_stream::{Step, Stop, answer},
};
use crate::table::reader::{Coverage, Decode, Schema};
use crate::{
    Result,
    report::Report,
    rows::{self, Text},
};
use scale::Scale;
use std::borrow::Cow;
use std::ops::Range;

mod container;
mod fits;
mod gzip;
mod mrc;
mod nifti;
mod numpy;
mod scale;
mod stack;

const SIZE: &str = "the array size does not agree with the file";
const BAD: &str = "the array header cannot be read";
const TYPE: &str = "the array is not of a supported numeric type";
const LARGE: &str = "the arrays exceed the memory available to the reader";

pub(super) const HDF5: &[u8] = b"\x89HDF\r\n\x1a\n";

pub(crate) fn starts(head: &[u8]) -> Option<Format> {
    if head.starts_with(b"\x93NUMPY") {
        Some(Format::Npy)
    } else if archive(head) {
        Some(Format::Npz)
    } else if head.starts_with(b"SIMPLE  = ")
        && head.get(10..30).is_some_and(|v| v.trim_ascii() == b"T")
    {
        Some(Format::Fits)
    } else if head.starts_with(HDF5) {
        Some(Format::Hdf5)
    } else if matches!(head, [b'C', b'D', b'F', 1 | 2 | 5, ..]) {
        Some(Format::Netcdf)
    } else if container::matlab::starts(head) {
        Some(Format::Mat)
    } else if nifti::starts(head) {
        Some(Format::Nifti)
    } else if mrc::starts(head) {
        Some(Format::Mrc)
    } else {
        gzip::format(head)
    }
}

// np.savez writes the array name in the first ZIP local header.
pub(crate) fn archive(head: &[u8]) -> bool {
    head.starts_with(b"PK\x03\x04")
        && uint(false, head, 26, 2)
            .and_then(|n| head.get(30..30 + n as usize))
            .is_some_and(|s| s.ends_with(b".npy"))
}

#[derive(Clone, Copy, PartialEq)]
enum Type {
    Signed,
    Unsigned,
    Float,
    Bool,
    Text,
    Object,
}

#[derive(Clone, Copy, PartialEq)]
enum Packing {
    Plain,
    Bits(u8),
    Components(&'static [&'static str]),
}
const COMPLEX: Packing = Packing::Components(&["real", "imag"]);

#[derive(Clone, PartialEq)]
struct Grid {
    packing: Packing,
    shape: Vec<u64>,
    first: bool,
    big: bool,
    kind: Type,
    bytes: usize,
    scale: Scale,
}
impl Grid {
    fn stored(&self) -> Option<u64> {
        let n = self.size()?;
        match self.packing {
            Packing::Plain => Some(n),
            Packing::Bits(bits) => Some(n.div_ceil(8 / u64::from(bits))),
            Packing::Components(names) => n.checked_mul(names.len() as u64),
        }
    }
    fn size(&self) -> Option<u64> {
        self.shape
            .iter()
            .try_fold(self.bytes as u64, |n, &axis| n.checked_mul(axis))
    }
    fn shape(&self) -> String {
        self.shape
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(" x ")
    }
    fn note(&self) -> String {
        let mut kind = match self.kind {
            Type::Signed if self.scale.biased => "uint",
            Type::Signed => "int",
            Type::Unsigned => "uint",
            Type::Float => "float",
            Type::Bool => "bool",
            Type::Text => "text",
            Type::Object => "object",
        }
        .to_owned();
        kind.push_str(&(self.bytes * 8).to_string());
        let shape = self.shape();
        let mut note = match self.shape.len() {
            0 => format!("{kind} scalar"),
            1 => format!("{kind} vector of length {shape}"),
            n => {
                let axis = if self.first { 1 } else { n };
                format!("{kind} array, shape {shape}, columns along axis {axis}")
            }
        };
        if self.scale.scaled() {
            note.push_str(&format!(
                ", scale {}, offset {}",
                self.scale.factor, self.scale.offset
            ));
        }
        note
    }
    fn number(&self, cell: &[u8]) -> Option<Number> {
        self.scale.number(self.kind, self.big, cell)
    }
    fn written(&self, cell: &[u8]) -> Option<String> {
        Some(match self.number(cell)? {
            Number::Whole(n) if self.kind == Type::Bool => (n != 0).to_string(),
            Number::Whole(n) => n.to_string(),
            Number::Real(v)
                if self.scale.precision == scale::Precision::Single
                    || self.bytes <= 4 && !self.scale.scaled() =>
            {
                plain(v as f32, v)
            }
            Number::Real(v) => plain(v, v),
        })
    }
}

/// Where the sample bytes can be read again.
enum Data<T> {
    Plain(T),
    Packed(Box<gzip::Packed<T>>),
    Mat(Box<container::matlab::Pages<T>>),
    Hdf(Box<container::hdf5::pages::Pages<T>>),
    Held(Vec<u8>),
    // FITS can mix streamable images with decoded tables and tiles.
    Appended(Box<Self>, u64, Vec<u8>),
}
impl<T: Text> Data<T> {
    fn bits(&mut self, bits: u8, offset: u64, range: Range<u64>, into: &mut Vec<u8>) -> Result<()> {
        let per = 8 / u64::from(bits);
        let start = range.start / per;
        let mut raw = Vec::new();
        self.read(offset + start..offset + range.end.div_ceil(per), &mut raw)?;
        into.clear();
        for i in range {
            let b = raw[(i / per - start) as usize];
            into.push((b >> ((i % per) * u64::from(bits))) & ((1 << bits) - 1));
        }
        Ok(())
    }

    fn read(&mut self, range: Range<u64>, into: &mut Vec<u8>) -> Result<()> {
        match self {
            Self::Appended(source, start, bytes) => {
                if range.start < *start {
                    return source.read(range, into);
                }
                into.clear();
                into.extend_from_slice(
                    &bytes[(range.start - *start) as usize..(range.end - *start) as usize],
                );
                Ok(())
            }
            Self::Plain(text) => rows::read(text, range, into),
            Self::Mat(pages) => pages.read(range, into),
            Self::Hdf(pages) => pages.read(range, into),
            Self::Packed(gz) => gz.read(range, into),
            Self::Held(bytes) => {
                into.clear();
                into.extend_from_slice(&bytes[range.start as usize..range.end as usize]);
                Ok(())
            }
        }
    }
}

struct Part {
    // Sparse values follow their sorted, zero-based linear indices.
    sparse: Option<usize>,
    name: String,
    grid: Grid,
    offset: u64,
    header: Vec<u8>,
    rows: Range<u64>,
}

pub(crate) struct Array<T> {
    data: Data<T>,
    format: Format,
    parts: Vec<Part>,
    columns: Vec<Column>,
    long: bool,
    indirect: bool,
    complete: bool,
    notes: Vec<String>,
}

pub(crate) fn open<T: Text>(
    format: Format,
    size: u64,
    mut text: T,
    room: usize,
) -> Result<Answer<Array<T>>> {
    match format {
        Format::Fits => return answer(fits::open(size, text, room)),
        Format::Hdf5 | Format::Netcdf | Format::Mat | Format::Npz => {
            return answer(container::open(format, size, text, room));
        }
        Format::Nifti | Format::Mrc if text.after(0, size)?.starts_with(b"\x1f\x8b") => {
            return answer(gzip::open(format, size, text));
        }
        _ => {}
    }
    answer(single(format, size, text, room))
}

type Header<R> = fn(&[u8]) -> Answer<R>;
fn single<T: Text>(format: Format, size: u64, mut text: T, room: usize) -> Step<Array<T>> {
    let (first, offset, read): (u64, Header<u64>, Header<Grid>) = match format {
        Format::Npy => (12, numpy::offset, numpy::read),
        Format::Mrc => (1024, mrc::offset, mrc::read),
        Format::Nifti => (352, nifti::offset, nifti::read),
        _ => return Err(Stop::Why(BAD)),
    };
    let mut head = Vec::new();
    if first > size {
        return Err(Stop::Why(SIZE));
    }
    rows::read(&mut text, 0..first, &mut head)?;
    let end = offset(&head).map_err(Stop::Why)?;
    if end < first || end > size {
        return Err(Stop::Why(SIZE));
    }
    if end > HEADER {
        return Err(Stop::Why("the array header exceeds 8 MiB"));
    }
    rows::read(&mut text, 0..end, &mut head)?;
    let grid = match read(&head) {
        Err(TYPE) if format == Format::Npy => return container::open(format, size, text, room),
        other => other.map_err(Stop::Why)?,
    };
    if grid.stored() != Some(size - end) {
        return Err(Stop::Why(SIZE));
    }
    Array::new(Data::Plain(text), format, grid, head).map_err(Stop::Why)
}

impl<T> Array<T> {
    fn new(data: Data<T>, format: Format, grid: Grid, header: Vec<u8>) -> Answer<Self> {
        let offset = if matches!(data, Data::Plain(_)) {
            header.len() as u64
        } else {
            0
        };
        if let Packing::Components(names) = grid.packing {
            let mut parts = Vec::new();
            for &name in names {
                let mut grid = grid.clone();
                // (a + bi) * slope + intercept
                if name == "imag" {
                    grid.scale.offset = 0.;
                }
                parts.push(Part {
                    sparse: None,
                    name: name.into(),
                    grid,
                    offset,
                    header: header.clone(),
                    rows: 0..0,
                });
            }
            return Self::collect(data, format, parts, Vec::new(), true);
        }
        let part = Part {
            sparse: None,
            name: String::new(),
            grid,
            offset,
            header,
            rows: 0..0,
        };
        Self::collect(data, format, vec![part], Vec::new(), true)
    }
    fn collect(
        data: Data<T>,
        format: Format,
        parts: Vec<Part>,
        notes: Vec<String>,
        complete: bool,
    ) -> Answer<Self> {
        if parts.is_empty() {
            return Err("there is no supported array to read");
        }
        let mut array = Self {
            data,
            format,
            parts,
            notes,
            columns: Vec::new(),
            long: false,
            indirect: false,
            complete,
        };
        if array.parts.len() > 1
            || format == Format::Npz
            || format == Format::Npy && matches!(array.data, Data::Held(_))
            || matches!(format, Format::Hdf5 | Format::Netcdf | Format::Mat)
            || format == Format::Fits && !array.parts[0].grid.first
        {
            array.stack()?;
            return Ok(array);
        }
        let part = &mut array.parts[0];
        let grid = &part.grid;
        let cols = match grid.shape.as_slice() {
            [] | [_] => 1,
            shape if grid.first => shape[0],
            shape => shape[shape.len() - 1],
        };
        if cols == 0 || cols > COLUMNS as u64 {
            if part.name.is_empty() {
                part.name = "value".into();
            }
            array.stack()?;
            return Ok(array);
        }
        part.rows = 0..grid.size().ok_or(SIZE)? / grid.bytes as u64 / cols;
        array.columns = (0..cols as usize)
            .map(|i| Column {
                name: (i + 1).to_string(),
                start: (i * grid.bytes) as u32,
                width: grid.bytes as u32,
                kind: match grid.kind {
                    _ if grid.scale.scaled() => Kind::Double,
                    Type::Float if grid.bytes <= 4 => Kind::Float,
                    Type::Float => Kind::Double,
                    Type::Bool => Kind::Decoded,
                    _ => Kind::Int,
                },
            })
            .collect();
        Ok(array)
    }
    pub(crate) fn note(&self) -> String {
        let mut notes = self.notes.clone();
        notes.insert(0, self.description());
        notes.join(". ")
    }
    fn description(&self) -> String {
        if self.long {
            return self.inventory();
        }
        let part = &self.parts[0];
        if part.name.is_empty() || part.name == "PRIMARY" {
            part.grid.note()
        } else {
            format!("image {}, {}", crate::visible(&part.name), part.grid.note())
        }
    }
    fn written_value(&self, column: usize, cell: &[u8]) -> Option<String> {
        if self.long {
            self.field(column, cell)
        } else {
            self.parts[0].grid.written(cell)
        }
    }
}

impl<T: Text> Schema for Array<T> {
    fn columns(&self) -> &[Column] {
        &self.columns
    }
    fn width(&self) -> usize {
        let last = self.columns.last().unwrap();
        (last.start + last.width) as usize
    }
    fn count(&self) -> u64 {
        self.parts.last().unwrap().rows.end
    }
    fn coding(&self) -> (Format, bool) {
        (self.format, self.parts[0].grid.big)
    }
    fn indirect(&self, _: usize) -> bool {
        self.indirect
    }
    fn aliases(&self, column: usize) -> bool {
        // A change of stored code need not change the reading. Names
        // and coordinates still compare directly.
        (!self.long || column == 2)
            && self
                .parts
                .iter()
                .any(|part| part.grid.scale.by_value(part.grid.kind))
    }
    fn holds(&self, column: usize) -> &'static str {
        if self.long && column < 2 {
            "text"
        } else if self.long && (self.parts.len() > 1 || self.parts[0].grid.kind == Type::Object) {
            ""
        } else if self.parts[0].grid.kind == Type::Text {
            "text"
        } else if self.parts[0].grid.kind == Type::Bool {
            "boolean"
        } else {
            "number"
        }
    }
    fn named(&self) -> bool {
        self.long
    }
}

impl<T: Text> Decode for Array<T> {
    fn value<'a>(&self, column: usize, cell: &'a [u8]) -> Cow<'a, [u8]> {
        if self.long && column == 2 && self.sample(cell).0.grid.kind == Type::Object {
            return self
                .literal(cell)
                .unwrap_or_default()
                .as_bytes()
                .to_vec()
                .into();
        }
        if self.long && column == 2 && self.sample(cell).0.grid.kind == Type::Text {
            // Distinguish empty text from a missing value and "1" from 1.
            return self
                .field(column, cell)
                .map_or_else(Vec::new, |s| {
                    let mut value = vec![0];
                    value.extend(s.as_bytes());
                    value
                })
                .into();
        }
        self.written_value(column, cell)
            .unwrap_or_default()
            .into_bytes()
            .into()
    }
    fn amount(&self, column: usize, cell: &[u8]) -> Option<Number> {
        if self.long {
            if column != 2 {
                return None;
            }
            let (part, raw) = self.sample(cell);
            if part.grid.kind == Type::Object {
                let value = self.literal(cell)?;
                return value
                    .parse()
                    .map(Number::Whole)
                    .ok()
                    .or_else(|| value.parse().map(Number::Real).ok());
            }
            if part.grid.kind == Type::Bool {
                return None;
            }
            part.grid.number(raw)
        } else {
            self.parts[0].grid.number(cell)
        }
    }
    fn show(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<String> {
        if self.long
            && (column == 0
                || column == 2
                    && matches!(self.sample(cell).0.grid.kind, Type::Text | Type::Object))
        {
            return Ok(self
                .field(column, cell)
                .map_or_else(|| "null".into(), |s| crate::visible(&s)));
        }
        Ok(self
            .written_value(column, cell)
            .unwrap_or_else(|| "null".into()))
    }
    fn exact(&mut self, row: u64, column: usize, cell: &[u8]) -> Result<String> {
        self.show(row, column, cell)
    }
    fn full(&mut self, _: u64, column: usize, cell: &[u8]) -> Result<Value> {
        Ok(match self.written_value(column, cell) {
            Some(text) => Value::Text(text.into_bytes()),
            None => Value::Missing,
        })
    }
}

impl<T: Text> Coverage for Array<T> {
    fn complete(&self) -> bool {
        self.complete
    }
    fn notes(&self, _: u64) -> Option<Vec<String>> {
        Some(self.notes.clone())
    }
}

impl<T: Text> Rows for Array<T> {
    fn sparse(&self, row: u64) -> Option<(&'static str, u64)> {
        self.zeros(row)
    }
    fn groups(&self, column: usize, visit: &mut dyn FnMut(&str, Range<u64>)) {
        if self.long && column == 0 {
            for part in &self.parts {
                if !part.rows.is_empty() {
                    visit(&part.name, part.rows.clone())
                }
            }
        }
    }
    fn read(&mut self, rows: Range<u64>, into: &mut Vec<u8>) -> Result<bool> {
        if rows.start > rows.end || rows.end > self.count() {
            return Ok(false);
        }
        if self.long {
            return self.lines(rows, into);
        }
        if let Packing::Bits(bits) = self.parts[0].grid.packing {
            let w = self.width() as u64;
            self.data.bits(
                bits,
                self.parts[0].offset,
                rows.start * w..rows.end * w,
                into,
            )?;
            return Ok(true);
        }
        let at = |i| self.parts[0].offset + i * self.width() as u64;
        let range = at(rows.start)..at(rows.end);
        self.data.read(range, into)?;
        Ok(true)
    }
    fn offset(&mut self, _: u64) -> Result<Option<u64>> {
        Ok(None)
    }
}

pub(crate) fn describe<T: Text>(
    format: Format,
    sizes: (u64, u64),
    source: &dyn Fn(bool) -> Result<T>,
    memory: usize,
    report: &mut Report<'_>,
) -> Result<Answer<()>> {
    let room = report.room;
    let mut old = match open(format, sizes.0, source(false)?, room)? {
        Ok(a) => a,
        Err(why) => return Ok(Err(why)),
    };
    let mut new = match open(format, sizes.1, source(true)?, room)? {
        Ok(a) => a,
        Err(why) => return Ok(Err(why)),
    };
    if old.format != new.format {
        return Ok(Err("the versions are in different formats"));
    }
    report.partial |= !old.complete || !new.complete;
    let parts = if old.long || new.long || old.parts[0].name != new.parts[0].name {
        match old.match_parts(&mut new) {
            Ok(parts) => parts,
            Err(why) => return Ok(Err(why)),
        }
    } else {
        let (a, b) = (&old.parts[0], &new.parts[0]);
        if a.grid.shape != b.grid.shape
            || a.grid.first != b.grid.first && a.grid.shape.len() > 1
            || format == Format::Mrc && mrc::axes(&a.header) != mrc::axes(&b.header)
        {
            return Ok(Err("the arrays have a different shape or axis order"));
        }
        if (a.grid.kind, a.grid.bytes) != (b.grid.kind, b.grid.bytes) {
            return Ok(Err("the arrays have different element types"));
        }
        new.indirect = a.grid.scale != b.grid.scale;
        if a.header != b.header {
            new.notes.push(
                match format {
                    Format::Npy => "the array header differs",
                    _ => "the image header differs. Check that the coordinates still agree",
                }
                .into(),
            );
        }
        vec![(0..old.count(), 0..new.count())]
    };
    if let Err(why) = diff::filled(&old, &new) {
        return Ok(Err(why));
    }
    new.notes.insert(0, new.description());
    old.notes.retain(|note| !new.notes.contains(note));
    let plan = Plan {
        parts,
        outside: (false, false),
        numbers: &mut diff::counted,
    };
    diff::compare(&mut old, &mut new, plan, memory, None, report)
}
