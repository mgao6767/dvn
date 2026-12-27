//! Data frames in the files of R's `saveRDS`.
//!
//! Such a file is one object, written as a tree: every item starts with its type and is
//! followed by its attributes. A data frame is a list of vectors. The names of the columns,
//! the class and the names of the rows are attributes and come after all data, so the whole
//! file is read before anything is known about it. This pass also takes digests of blocks
//! of rows, and equal digests spare the comparison of their rows.
//!
//! The layout is that of `serialize.c` of R, versions 2 and 3.
use super::r_stream::{Cursor, DAMAGED, Step, Stop};
use crate::rows::Text;
use std::{borrow::Cow, collections::BTreeMap, ops::Range, sync::Arc};

const NO_FRAME: &str = "it holds an R object that is no data frame";
const SAVED: &str = "save() wrote it, which may keep many objects: saveRDS() writes one table";
const FORM: &str = "it is not in the usual binary form of R";
const DEEP: &str = "its lists are nested too deep";
const CODE: &str = "it holds compiled code of R";
const WIDE: &str = "it has more than 4,096 columns";
const LARGE: &str = "it holds a text of more than 16 MiB";
const LEVELS: &str = "a column has too many levels";

/// Rows that share a digest.
pub(super) const ROWS: u64 = 1 << 14;
/// The longest text, and all texts of an attribute together.
const TEXT: usize = 16 << 20;
/// Columns that are read side by side in a file that is unpacked on the way. Each takes a
/// decoder.
const SIDES: usize = 4096;
/// Items within items.
const DEPTH: u32 = 128;

// The types of items.
const SYMBOL: u8 = 1;
const PAIRS: u8 = 2;
const CHARS: u8 = 9;
const LOGICAL: u8 = 10;
const INT: u8 = 13;
const REAL: u8 = 14;
const TEXTS: u8 = 16;
const LIST: u8 = 19;
const ALTERNATIVE: u8 = 238;
const NOTHING: u8 = 254;
const AGAIN: u8 = 255;

/// What R uses for a missing integer or logical value.
const MISSING: i32 = i32::MIN;

/// What the first bytes of a file, unpacked, say.
pub(super) enum Start {
    /// `saveRDS` in its usual form.
    Object,
    /// Another file of R, and why it is not read.
    Other(&'static str),
}
fn start(head: &[u8]) -> Option<Start> {
    match head {
        [b'X', b'\n', 0, 0, 0, 2 | 3, ..] => Some(Start::Object),
        [b'B', b'\n', 2 | 3, 0, 0, 0, ..] => Some(Start::Other(FORM)),
        [b'R', b'D', b'X' | b'B' | b'A', b'2' | b'3', b'\n', ..] => Some(Start::Other(SAVED)),
        _ => None,
    }
}
/// Whether a file that starts like this is one of R, packed with gzip or not packed.
pub(crate) fn is_r(head: &[u8]) -> bool {
    if !head.starts_with(b"\x1f\x8b") {
        return start(head).is_some();
    }
    use std::io::Read;
    let mut bytes = [0; 8];
    let mut unpacked = flate2::read::GzDecoder::new(head);
    unpacked.read_exact(&mut bytes).is_ok() && start(&bytes).is_some()
}

#[derive(Clone, Copy)]
struct Item {
    kind: u8,
    object: i32,
    attributes: bool,
    tag: bool,
}
/// How texts without a mark of their own are encoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Native {
    Utf8,
    /// Latin-1 as Windows extends it.
    Latin,
    Unknown,
}
/// How the values of a column are stored.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Stored {
    Logical,
    Int,
    Real,
    Texts,
    /// Only the first value and the step are there. They stand for doubles or integers.
    Steps {
        first: f64,
        step: f64,
        real: bool,
    },
    /// Integers, or steps, that R has yet to write out as texts.
    IntTexts,
    StepTexts {
        first: f64,
        step: f64,
    },
    /// Anything else, which is not compared.
    Nested,
}
/// What the values are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Logical,
    Number,
    /// Integers of 64 bits, stored in the place of doubles.
    Long,
    Date,
    Stamp,
    Text,
    Factor,
    Nested,
}
type Texts = Vec<Option<Vec<u8>>>;
pub(super) struct Column {
    pub name: Vec<u8>,
    pub kind: Kind,
    stored: Stored,
    native: Native,
    len: u64,
    /// Where its values start.
    mark: Option<Cursor>,
    /// Digests of its rows, in blocks of `ROWS`. Of a nested column there is one of it all.
    blocks: Vec<[u8; 16]>,
    levels: Option<Arc<Texts>>,
    class: Vec<String>,
    /// Digests of other attributes, such as labels.
    pub others: BTreeMap<String, [u8; 16]>,
}
/// A data frame. Names of rows that are texts are its first column.
pub(super) struct Frame {
    pub rows: u64,
    pub columns: Vec<Column>,
    pub class: Vec<String>,
    /// A digest of row names that are numbers, unless they only count the rows.
    pub numbers: Option<[u8; 16]>,
    pub others: BTreeMap<String, [u8; 16]>,
}

/// The bytes of a cell. Equal values have equal cells, except that a missing one has
/// another cell among texts than among numbers.
pub(super) const NUMBER: usize = 9;
pub(super) const TEXTUAL: usize = 24;
const VALUE: u8 = 0;
const NA: u8 = 1;
const NAN: u8 = 2;
const LONG: u8 = 3;
/// In place of a length: no text, or one that is too long to be in its cell.
const NO_TEXT: u8 = 255;
const HASHED: u8 = 254;

pub(super) fn number(v: f64) -> [u8; NUMBER] {
    let mut cell = [0; NUMBER];
    // A missing number is one of the many that are none, marked by its low half.
    cell[0] = match v.is_nan() {
        true if v.to_bits() as u32 == 1954 => NA,
        true => NAN,
        false => VALUE,
    };
    if cell[0] == VALUE {
        // There are two zeros.
        cell[1..].copy_from_slice(&(if v == 0.0 { 0.0 } else { v }).to_le_bytes())
    }
    cell
}
fn int(v: i32) -> [u8; NUMBER] {
    match v {
        MISSING => missing(),
        v => number(v.into()),
    }
}
fn missing() -> [u8; NUMBER] {
    let mut cell = [0; NUMBER];
    cell[0] = NA;
    cell
}
fn long(v: i64) -> [u8; NUMBER] {
    const EXACT: i64 = 1 << 53;
    match v {
        i64::MIN => missing(),
        v if (-EXACT..=EXACT).contains(&v) => number(v as f64),
        _ => {
            let mut cell = [LONG; NUMBER];
            cell[1..].copy_from_slice(&v.to_le_bytes());
            cell
        }
    }
}
fn textual(text: Option<&[u8]>) -> [u8; TEXTUAL] {
    let mut cell = [0; TEXTUAL];
    match text {
        None => cell[0] = NO_TEXT,
        Some(text) if text.len() < TEXTUAL => {
            cell[0] = text.len() as u8;
            cell[1..=text.len()].copy_from_slice(text)
        }
        Some(text) => {
            cell[0] = HASHED;
            cell[1..17].copy_from_slice(&blake3::hash(text).as_bytes()[..16]);
            cell[17..].copy_from_slice(&(text.len() as u64).to_le_bytes()[..7])
        }
    }
    cell
}
/// What a cell holds.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Value<'a> {
    Missing,
    Real(f64),
    Long(i64),
    Text(&'a [u8]),
    /// A text that has to be read from the file.
    Elsewhere,
}
pub(super) fn value(cell: &[u8]) -> Value<'_> {
    let eight = |cell: &[u8]| cell[1..].first_chunk().copied().unwrap_or_default();
    match (cell.len(), cell.first()) {
        (NUMBER, Some(&NA)) | (TEXTUAL, Some(&NO_TEXT)) => Value::Missing,
        (NUMBER, Some(&NAN)) => Value::Real(f64::NAN),
        (NUMBER, Some(&LONG)) => Value::Long(i64::from_le_bytes(eight(cell))),
        (NUMBER, _) => Value::Real(f64::from_le_bytes(eight(cell))),
        (TEXTUAL, Some(&n)) if usize::from(n) < TEXTUAL => Value::Text(&cell[1..=n.into()]),
        _ => Value::Elsewhere,
    }
}

/// A text of R in UTF-8. Bytes in an unknown encoding stay what they are.
fn utf8(bytes: &[u8], levels: u32, native: Native) -> Cow<'_, [u8]> {
    const BYTES: u32 = 1 << 1;
    const LATIN: u32 = 1 << 2;
    const UTF8: u32 = 1 << 3;
    let latin = levels & LATIN != 0 || levels & (UTF8 | BYTES) == 0 && native == Native::Latin;
    if !latin || bytes.is_ascii() {
        return Cow::Borrowed(bytes);
    }
    const HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    let text: String = bytes
        .iter()
        .map(|&b| match b {
            0x80..0xa0 => HIGH[usize::from(b - 0x80)],
            b => b.into(),
        })
        .collect();
    Cow::Owned(text.into_bytes())
}

/// Goes through a file from its start.
struct Walk<'a, T> {
    at: Cursor,
    text: &'a mut T,
    native: Native,
    /// What later items refer to by a number. Only the names of symbols matter.
    known: Vec<Option<Arc<str>>>,
    marks: usize,
}
impl<T: Text> Walk<'_, T> {
    fn int(&mut self) -> Step<i32> {
        self.at.int(self.text)
    }
    /// How an item starts. The number of an earlier one takes no part in a digest, since it
    /// changes with everything before it. Its name does.
    fn item(&mut self) -> Step<Item> {
        let text = &mut *self.text;
        let bits = self.at.untapped(|at| {
            let bits = at.int(text)?;
            let named = matches!(bits as u8, SYMBOL | AGAIN);
            let instead = if named {
                Vec::new()
            } else {
                bits.to_be_bytes().into()
            };
            Ok((bits, instead))
        })?;
        Ok(Item {
            kind: bits as u8,
            object: bits >> 8,
            attributes: bits & 1 << 9 != 0,
            tag: bits & 1 << 10 != 0,
        })
    }
    fn len(&mut self) -> Step<u64> {
        let len = match self.int()? {
            -1 => {
                let (high, low) = (self.int()? as u32, self.int()? as u32);
                u64::from(high) << 32 | u64::from(low)
            }
            len => u64::try_from(len).map_err(|_| Stop::Why(DAMAGED))?,
        };
        // No vector of R is longer.
        match len <= 1 << 52 {
            true => Ok(len),
            false => Err(Stop::Why(DAMAGED)),
        }
    }
    fn skip_bytes(&mut self, n: u64) -> Step<()> {
        self.at.skip(n, self.text)
    }
    fn remember(&mut self, name: Option<Arc<str>>) -> Step<()> {
        if self.known.len() == 1 << 20 {
            return Err(Stop::Why(DAMAGED));
        }
        self.known.push(name);
        Ok(())
    }
    /// The name of a symbol, which is new or was there before.
    fn name(&mut self, item: Item) -> Step<Option<Arc<str>>> {
        let (known, native, text) = (&self.known, self.native, &mut *self.text);
        let name = self.at.untapped(|at| {
            let name = if item.kind == AGAIN {
                let n = match item.object {
                    0 => at.int(text)?,
                    n => n,
                };
                let n = usize::try_from(n).ok().and_then(|n| n.checked_sub(1));
                n.and_then(|n| known.get(n))
                    .ok_or(Stop::Why(DAMAGED))?
                    .clone()
            } else {
                let bits = at.int(text)?;
                let len = at.int(text)?;
                let len = usize::try_from(len.max(0)).unwrap_or(0);
                if bits as u8 != CHARS || len > 1 << 16 {
                    return Err(Stop::Why(DAMAGED));
                }
                let mut name = Vec::with_capacity(len);
                gather(at, text, len, &mut name)?;
                let name = utf8(&name, bits as u32 >> 12, native);
                Some(String::from_utf8_lossy(&name).into())
            };
            let instead = name.as_deref().unwrap_or("").as_bytes();
            let instead = [&(instead.len() as u32).to_le_bytes(), instead].concat();
            Ok((name, instead))
        })?;
        if item.kind == SYMBOL {
            self.remember(name.clone())?
        }
        Ok(name)
    }
    fn skip(&mut self, depth: u32) -> Step<()> {
        let item = self.item()?;
        self.body(item, depth)
    }
    /// Go past the rest of an item.
    fn body(&mut self, mut item: Item, depth: u32) -> Step<()> {
        if depth == DEPTH {
            return Err(Stop::Why(DEEP));
        }
        let depth = depth + 1;
        // What follows in a list of pairs is no deeper than its start.
        while let PAIRS | 3 | 5 | 6 | 17 = item.kind {
            if item.attributes {
                self.skip(depth)?
            }
            if item.tag {
                self.skip(depth)?
            }
            self.skip(depth)?;
            item = self.item()?
        }
        match item.kind {
            SYMBOL | AGAIN => return self.name(item).map(drop),
            // Names that stand for an environment, a package or something kept elsewhere.
            247..=249 => {
                if self.int()? != 0 {
                    return Err(Stop::Why(DAMAGED));
                }
                for _ in 0..self.len()? {
                    self.skip(depth)?
                }
                return self.remember(None);
            }
            241 | 242 | 250..=NOTHING => return Ok(()),
            // An environment: whether it is locked, and four items.
            4 => {
                self.int()?;
                self.remember(None)?;
                for _ in 0..4 {
                    self.skip(depth)?
                }
                return Ok(());
            }
            ALTERNATIVE => {
                for _ in 0..3 {
                    self.skip(depth)?
                }
                return Ok(());
            }
            21 => return Err(Stop::Why(CODE)),
            // A pointer, with two items.
            22 => {
                self.remember(None)?;
                self.skip(depth)?;
                self.skip(depth)?
            }
            23 => self.remember(None)?,
            CHARS => {
                let len = self.int()?;
                self.skip_bytes(len.max(0) as u64)?
            }
            7 | 8 | 24 => {
                let len = self.len()?;
                self.skip_bytes(len)?
            }
            LOGICAL | INT => {
                let len = self.len()?;
                self.skip_bytes(len * 4)?
            }
            REAL => {
                let len = self.len()?;
                self.skip_bytes(len * 8)?
            }
            15 => {
                let len = self.len()?;
                self.skip_bytes(len * 16)?
            }
            TEXTS | LIST | 20 => {
                for _ in 0..self.len()? {
                    self.skip(depth)?
                }
            }
            25 => {}
            _ => return Err(Stop::Why(DAMAGED)),
        }
        match item.attributes {
            true => self.skip(depth),
            false => Ok(()),
        }
    }
    /// Do something for every attribute, which has to go past its value.
    fn attributes(&mut self, mut each: impl FnMut(&mut Self, &str) -> Step<()>) -> Step<()> {
        loop {
            let item = self.item()?;
            if item.kind == NOTHING {
                return Ok(());
            }
            if item.kind != PAIRS || !item.tag {
                return Err(Stop::Why(DAMAGED));
            }
            if item.attributes {
                self.skip(0)?
            }
            let tag = self.item()?;
            if !matches!(tag.kind, SYMBOL | AGAIN) {
                return Err(Stop::Why(DAMAGED));
            }
            let name = self.name(tag)?.ok_or(Stop::Why(DAMAGED))?;
            each(self, &name)?
        }
    }
    /// The digest of an item, which this goes past.
    fn digest(&mut self) -> Step<[u8; 16]> {
        self.at.tap();
        self.skip(0)?;
        Ok(self.at.digest())
    }
    fn place(&mut self) -> Step<Option<Cursor>> {
        if self.at.packed() {
            self.marks += 1;
            if self.marks > SIDES {
                return Err(Stop::Why(WIDE));
            }
        }
        self.at.copy().map(Some)
    }
    fn column(&mut self) -> Step<Column> {
        self.vector(0)
    }
    fn vector(&mut self, depth: u32) -> Step<Column> {
        // If it is nested, its type is not in the digest, but all below it is.
        let item = self.item()?;
        let mut column = Column {
            name: Vec::new(),
            kind: Kind::Nested,
            stored: Stored::Nested,
            native: self.native,
            len: 0,
            mark: None,
            blocks: Vec::new(),
            levels: None,
            class: Vec::new(),
            others: BTreeMap::new(),
        };
        let numbers = |stored, size| Some((stored, size));
        let found = match item.kind {
            LOGICAL => numbers(Stored::Logical, 4),
            INT => numbers(Stored::Int, 4),
            REAL => numbers(Stored::Real, 8),
            _ => None,
        };
        if let Some((stored, size)) = found {
            column.stored = stored;
            column.len = self.len()?;
            column.mark = self.place()?;
            let mut left = column.len;
            while left != 0 {
                let some = left.min(ROWS);
                self.at.tap();
                self.skip_bytes(some * size)?;
                column.blocks.push(self.at.digest());
                left -= some
            }
        } else if item.kind == TEXTS {
            column.stored = Stored::Texts;
            column.len = self.len()?;
            column.mark = self.place()?;
            let mut left = column.len;
            while left != 0 {
                let some = left.min(ROWS);
                self.at.tap();
                for _ in 0..some {
                    let (_, len) = chars(&mut self.at, self.text)?;
                    self.skip_bytes(len.unwrap_or(0) as u64)?
                }
                column.blocks.push(self.at.digest());
                left -= some
            }
        } else if item.kind == ALTERNATIVE {
            self.alternative(&mut column, depth)?
        } else {
            self.at.tap();
            self.body(item, 0)?;
            column.blocks.push(self.at.digest());
            return Ok(column);
        }
        // They always follow the second kind, if only as nothing.
        if item.attributes || item.kind == ALTERNATIVE {
            self.attributes(|walk, name| {
                match name {
                    "class" => {
                        let class = walk.texts()?.ok_or(Stop::Why(DAMAGED))?;
                        column.class = words(class)
                    }
                    "levels" => column.levels = walk.texts()?.map(Arc::new),
                    _ => {
                        let digest = walk.digest()?;
                        column.others.insert(name.into(), digest);
                    }
                }
                Ok(())
            })?
        }
        let is = |name: &str| column.class.iter().any(|class| class == name);
        column.kind = match column.stored {
            Stored::Nested => Kind::Nested,
            Stored::Int if is("factor") => match column.levels {
                Some(_) => Kind::Factor,
                None => return Err(Stop::Why(LEVELS)),
            },
            Stored::Texts | Stored::IntTexts | Stored::StepTexts { .. } => Kind::Text,
            Stored::Logical => Kind::Logical,
            Stored::Real if is("integer64") => Kind::Long,
            _ if is("Date") => Kind::Date,
            _ if is("POSIXct") => Kind::Stamp,
            _ => Kind::Number,
        };
        Ok(column)
    }
    /// A vector that R keeps in another way than by its values. Its attributes follow.
    fn alternative(&mut self, column: &mut Column, depth: u32) -> Step<()> {
        if depth == 4 {
            return Err(Stop::Why(DEEP));
        }
        // What it is called, in which package, and its type.
        let pairs = self.item()?;
        let name = self.item()?;
        if pairs.kind != PAIRS
            || pairs.tag
            || pairs.attributes
            || !matches!(name.kind, SYMBOL | AGAIN)
        {
            return Err(Stop::Why(DAMAGED));
        }
        let name = self.name(name)?.ok_or(Stop::Why(DAMAGED))?;
        self.skip(0)?;
        let within = |walk: &mut Self| {
            let pairs = walk.item()?;
            if pairs.kind != PAIRS || pairs.tag || pairs.attributes {
                return Err(Stop::Why(DAMAGED));
            }
            let within = walk.vector(depth + 1)?;
            // Whether it is sorted, or how to write numbers.
            walk.skip(0)?;
            Ok(within)
        };
        match &*name {
            "compact_intseq" | "compact_realseq" => {
                let state = self.item()?;
                if state.kind != REAL || state.attributes || self.len()? != 3 {
                    return Err(Stop::Why(DAMAGED));
                }
                let mut next = || self.at.array(self.text).map(f64::from_be_bytes);
                let (len, first, step) = (next()?, next()?, next()?);
                if !(0.0..=(1u64 << 52) as f64).contains(&len) || len.fract() != 0.0 {
                    return Err(Stop::Why(DAMAGED));
                }
                column.len = len as u64;
                column.stored = Stored::Steps {
                    first,
                    step,
                    real: &*name == "compact_realseq",
                }
            }
            "wrap_integer" | "wrap_logical" | "wrap_real" | "wrap_string" => {
                *column = within(self)?
            }
            "deferred_string" => {
                let numbers = within(self)?;
                let whole = |v: f64| v.fract() == 0.0 && v.abs() <= f64::from(i32::MAX);
                column.stored = match numbers.stored {
                    Stored::Int => Stored::IntTexts,
                    // R writes a double as 1e+05 and an integer as 100000. Only for
                    // numbers below that this makes no difference.
                    Stored::Steps { first, step, .. }
                        if whole(first)
                            && whole(step)
                            && first.abs() + step.abs() * (numbers.len as f64) < 1e5 =>
                    {
                        Stored::StepTexts { first, step }
                    }
                    _ => Stored::Nested,
                };
                (column.len, column.mark, column.blocks) =
                    (numbers.len, numbers.mark, numbers.blocks)
            }
            _ => {
                self.at.tap();
                self.skip(0)?;
                column.blocks.push(self.at.digest())
            }
        }
        Ok(())
    }
    /// All texts of an attribute. None if they are too long or something else.
    fn texts(&mut self) -> Step<Option<Texts>> {
        let marks = self.marks;
        let column = self.vector(0)?;
        self.marks = marks;
        if column.kind != Kind::Text {
            return Ok(None);
        }
        let mut all = Vec::new();
        let mut size = 0;
        let mut active = None;
        let mut from = 0;
        while from < column.len && size <= TEXT {
            let to = column.len.min(from + ROWS);
            column.cells(&mut active, self.text, from..to, |_, _, text| {
                size += 32 + text.map_or(0, <[u8]>::len);
                if size <= TEXT {
                    all.push(text.map(<[u8]>::to_vec))
                }
            })?;
            from = to
        }
        Ok((size <= TEXT).then_some(all))
    }
}
fn words(texts: Texts) -> Vec<String> {
    let texts = texts.into_iter().flatten();
    texts
        .map(|text| String::from_utf8_lossy(&text).into_owned())
        .collect()
}
/// Read this many bytes.
fn gather(at: &mut Cursor, text: &mut impl Text, len: usize, into: &mut Vec<u8>) -> Step<()> {
    into.clear();
    while into.len() < len {
        let part = at.some(text)?;
        let n = part.len().min(len - into.len());
        into.extend_from_slice(&part[..n]);
        at.eat(n)
    }
    Ok(())
}
/// How a text in a vector starts: its marks and its length, or None if it is missing.
fn chars(at: &mut Cursor, text: &mut impl Text) -> Step<(u32, Option<usize>)> {
    let [a, b, c, d, len @ ..] = at.array::<8>(text)?;
    let bits = u32::from_be_bytes([a, b, c, d]);
    let len = i32::from_be_bytes(len);
    // No attributes and no tag.
    if bits as u8 != CHARS || bits & 0x600 != 0 || len < -1 {
        return Err(Stop::Why(DAMAGED));
    }
    Ok((bits >> 12, usize::try_from(len).ok()))
}

/// Where a column is being read.
pub(super) struct Active {
    at: Cursor,
    row: u64,
    bytes: Vec<u8>,
}
impl Column {
    /// Bytes of a cell.
    pub fn width(&self) -> usize {
        match self.kind {
            Kind::Text | Kind::Factor => TEXTUAL,
            Kind::Nested => 0,
            _ => NUMBER,
        }
    }
    /// What it holds, for a program.
    pub fn holds(&self) -> &'static str {
        match self.kind {
            Kind::Logical => "boolean",
            Kind::Number | Kind::Long => "number",
            Kind::Date => "date",
            Kind::Stamp => "datetime",
            Kind::Text | Kind::Factor => "text",
            Kind::Nested => "nested",
        }
    }
    /// What R calls its type.
    pub fn says(&self) -> String {
        if !self.class.is_empty() {
            return self.class.join("/");
        }
        match self.stored {
            Stored::Logical => "logical",
            Stored::Int => "integer",
            Stored::Real => "double",
            Stored::Steps { real: true, .. } => "double",
            Stored::Steps { .. } => "integer",
            Stored::Texts | Stored::IntTexts | Stored::StepTexts { .. } => "character",
            Stored::Nested => "nested",
        }
        .into()
    }
    pub fn levels_differ(&self, other: &Self) -> bool {
        self.kind == Kind::Factor && other.kind == Kind::Factor && self.levels != other.levels
    }
    /// Whether all is stored in the same bytes.
    pub fn same(&self, other: &Self) -> bool {
        self.stored == other.stored && self.blocks == other.blocks
    }
    /// Whether equal digests of two versions mean equal values.
    fn akin(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.stored == other.stored
            && self.native == other.native
            && !self.levels_differ(other)
    }
    /// Whether the rows of a block are known to be equal.
    pub fn agrees(&self, other: &Self, block: usize) -> bool {
        self.akin(other)
            && match self.stored {
                Stored::Steps { .. } | Stored::StepTexts { .. } => true,
                _ => {
                    let (a, b) = (self.blocks.get(block), other.blocks.get(block));
                    a.is_some() && a == b
                }
            }
    }
    /// Give the cells of these rows, and the texts of those that have one. `active` is where
    /// the last call ended, so that rows in order are read in one go.
    pub fn cells(
        &self,
        active: &mut Option<Active>,
        text: &mut impl Text,
        rows: Range<u64>,
        mut put: impl FnMut(usize, &[u8], Option<&[u8]>),
    ) -> Step<()> {
        if rows.end > self.len {
            return Err(Stop::Why(DAMAGED));
        }
        let count = (rows.end - rows.start) as usize;
        match self.stored {
            Stored::Nested => return Ok(()),
            Stored::Steps { first, step, .. } => {
                for (n, row) in rows.enumerate() {
                    put(n, &number(first + step * row as f64), None)
                }
                return Ok(());
            }
            Stored::StepTexts { first, step } => {
                for (n, row) in rows.enumerate() {
                    let text = format!("{}", first + step * row as f64);
                    put(n, &textual(Some(text.as_bytes())), Some(text.as_bytes()))
                }
                return Ok(());
            }
            _ => {}
        }
        // After an error, the next call starts anew.
        let mut now = match active.take().filter(|a| a.row <= rows.start) {
            Some(active) => active,
            None => Active {
                at: self.mark.as_ref().ok_or(Stop::Why(DAMAGED))?.copy()?,
                row: 0,
                bytes: Vec::new(),
            },
        };
        let past = rows.start - now.row;
        match self.stored {
            Stored::Texts => {
                for _ in 0..past {
                    let (_, len) = chars(&mut now.at, text)?;
                    now.at.skip(len.unwrap_or(0) as u64, text)?
                }
                for n in 0..count {
                    let (levels, len) = chars(&mut now.at, text)?;
                    let Some(len) = len else {
                        put(n, &textual(None), None);
                        continue;
                    };
                    if len > TEXT {
                        return Err(Stop::Why(LARGE));
                    }
                    // Most texts lie in one piece.
                    let whole = len == 0 || now.at.some(text)?.len() >= len;
                    let bytes: &[u8] = match (len, whole) {
                        (0, _) => &[],
                        (_, true) => &now.at.some(text)?[..len],
                        _ => {
                            gather(&mut now.at, text, len, &mut now.bytes)?;
                            &now.bytes
                        }
                    };
                    let shown = utf8(bytes, levels, self.native);
                    put(n, &textual(Some(&shown)), Some(&shown));
                    if whole {
                        now.at.eat(len)
                    }
                }
            }
            Stored::Real => {
                now.at.skip(past * 8, text)?;
                for n in 0..count {
                    let bytes = now.at.array(text)?;
                    match self.kind {
                        Kind::Long => put(n, &long(i64::from_be_bytes(bytes)), None),
                        _ => put(n, &number(f64::from_be_bytes(bytes)), None),
                    }
                }
            }
            _ => {
                now.at.skip(past * 4, text)?;
                let levels = match (self.kind, &self.levels) {
                    (Kind::Factor, Some(levels)) => Some(&**levels),
                    _ => None,
                };
                for n in 0..count {
                    let v = now.at.int(text)?;
                    match levels {
                        Some(levels) => {
                            let level = match v {
                                MISSING => None,
                                v => {
                                    let n = usize::try_from(v).ok().and_then(|v| v.checked_sub(1));
                                    let level = n.and_then(|n| levels.get(n));
                                    level.ok_or(Stop::Why(DAMAGED))?.as_deref()
                                }
                            };
                            put(n, &textual(level), level)
                        }
                        None if self.stored == Stored::IntTexts => {
                            let text = (v != MISSING).then(|| v.to_string());
                            let text = text.as_deref().map(str::as_bytes);
                            put(n, &textual(text), text)
                        }
                        None => put(n, &int(v), None),
                    }
                }
            }
        }
        now.row = rows.end;
        *active = Some(now);
        Ok(())
    }
}

impl Frame {
    pub fn read(size: u64, text: &mut impl Text) -> Step<Self> {
        let mut at = Cursor::open(size, text)?;
        let head = {
            let some = at.some(text)?;
            start(&some[..some.len().min(8)])
        };
        match head {
            Some(Start::Object) => {}
            Some(Start::Other(why)) => return Err(Stop::Why(why)),
            None => return Err(Stop::Why(DAMAGED)),
        }
        at.skip(2, text)?;
        let mut walk = Walk {
            at,
            text,
            native: Native::Unknown,
            known: Vec::new(),
            marks: 0,
        };
        // The version of the form, that of R, and the oldest one that can read it.
        let version = walk.int()?;
        walk.int()?;
        walk.int()?;
        if version == 3 {
            let len = walk.int()?;
            if !(0..=64).contains(&len) {
                return Err(Stop::Why(DAMAGED));
            }
            let mut name = Vec::new();
            gather(&mut walk.at, walk.text, len as usize, &mut name)?;
            walk.native = match &name.to_ascii_uppercase()[..] {
                b"UTF-8" | b"UTF8" => Native::Utf8,
                b"CP1252" | b"ISO-8859-1" | b"ISO8859-1" | b"LATIN1" => Native::Latin,
                _ => Native::Unknown,
            }
        }
        walk.frame()
    }
}
impl<T: Text> Walk<'_, T> {
    fn frame(mut self) -> Step<Frame> {
        let item = self.item()?;
        if item.kind != LIST || !item.attributes {
            return Err(Stop::Why(NO_FRAME));
        }
        let count = self.len()?;
        if count > super::layout::COLUMNS as u64 {
            return Err(Stop::Why(WIDE));
        }
        let mut columns = Vec::new();
        for _ in 0..count {
            columns.push(self.column()?)
        }
        let (mut names, mut class, mut rows) = (None, Vec::new(), None);
        let mut others = BTreeMap::new();
        self.attributes(|walk, name| {
            match name {
                "names" => names = walk.texts()?,
                "class" => class = walk.texts()?.map(words).unwrap_or_default(),
                "row.names" => rows = Some(walk.vector(0)?),
                _ => {
                    let digest = walk.digest()?;
                    others.insert(name.to_string(), digest);
                }
            }
            Ok(())
        })?;
        self.at.end(self.text)?;
        if !class.iter().any(|class| class == "data.frame") {
            return Err(Stop::Why(NO_FRAME));
        }
        let Some(names) = names else {
            return Err(Stop::Why(DAMAGED));
        };
        if names.len() != columns.len() {
            return Err(Stop::Why(DAMAGED));
        }
        for (column, name) in columns.iter_mut().zip(names) {
            column.name = name.unwrap_or_else(|| b"NA".into())
        }
        let Some(mut rows) = rows else {
            // pyreadr leaves out row.names when it writes an empty frame. Only
            // accept it when the columns themselves establish the row count.
            if columns.is_empty() || columns.iter().any(|c| c.len != 0) {
                return Err(Stop::Why(DAMAGED));
            }
            return Ok(Frame {
                rows: 0,
                columns,
                class,
                numbers: None,
                others,
            });
        };
        let mut count = rows.len;
        let mut numbers = None;
        match rows.stored {
            Stored::Int => {
                // Rows that are only counted have a missing number and their count.
                let mut first = Vec::new();
                if count == 2 {
                    rows.kind = Kind::Number;
                    rows.cells(&mut None, self.text, 0..2, |_, cell, _| {
                        first.push(match value(cell) {
                            Value::Real(v) => Some(v),
                            _ => None,
                        })
                    })?
                }
                match first[..] {
                    [None, Some(n)] => count = n.abs() as u64,
                    _ => {
                        let all: Vec<u8> = rows.blocks.concat();
                        let mut digest = [0; 16];
                        digest.copy_from_slice(&blake3::hash(&all).as_bytes()[..16]);
                        numbers = Some(digest)
                    }
                }
            }
            Stored::Steps { first, step, .. } if (first, step) != (1.0, 1.0) => {
                let mut digest = [0; 16];
                digest[..8].copy_from_slice(&first.to_le_bytes());
                digest[8..].copy_from_slice(&step.to_le_bytes());
                numbers = Some(digest)
            }
            Stored::Steps { .. } => {}
            _ if rows.kind == Kind::Text => {
                rows.name = b"row.names".into();
                rows.others.clear();
                columns.insert(0, rows)
            }
            _ => return Err(Stop::Why(DAMAGED)),
        }
        // No table of R is that long, and nobody waits for one that says so.
        if count > 1 << 40 {
            return Err(Stop::Why(DAMAGED));
        }
        for column in &mut columns {
            // A matrix, for example, has more values than there are rows.
            if column.len != count {
                (column.kind, column.stored, column.mark) = (Kind::Nested, Stored::Nested, None)
            }
        }
        Ok(Frame {
            rows: count,
            columns,
            class,
            numbers,
            others,
        })
    }
}
