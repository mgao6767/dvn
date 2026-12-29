//! Data frames in the files of R's `saveRDS`.
//!
//! Such a file is one object, written as a tree: every item starts with its type and is
//! followed by its attributes. A data frame is a list of vectors. The names of the columns,
//! the class and the names of the rows are attributes and come after all data, so the whole
//! file is read before anything is known about it. This pass also takes digests of blocks
//! of rows, and equal digests spare the comparison of their rows.
//!
//! The layout is that of `serialize.c` of R, versions 2 and 3.

mod decode;
mod values;

use super::{
    reader::{Step, Stop},
    stream::Cursor,
};
use crate::rows::Text;
use std::{collections::BTreeMap, ops::Range, sync::Arc};
use values::{int, long, textual, utf8};

pub(super) use values::{NUMBER, TEXTUAL, Value, number, value};

pub(super) const DAMAGED: &str =
    "the file is damaged, or R wrote it in a way that dvn does not know";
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
    Object(u8),
    /// Another file of R, and why it is not read.
    Other(&'static str),
}
fn start(head: &[u8]) -> Option<Start> {
    match head {
        [b'X', b'\n', 0, 0, 0, version @ (2 | 3), ..] => Some(Start::Object(*version)),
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

/// Goes through a file from its start.
struct Walk<'a, T> {
    at: Cursor,
    text: &'a mut T,
    native: Native,
    /// What later items refer to by a number. Only the names of symbols matter.
    known: Vec<Option<Arc<str>>>,
    marks: usize,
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
        let mut head = [0; 6];
        let n = at.read(text, &mut head)?;
        let version = match start(&head[..n]) {
            Some(Start::Object(version)) => version,
            Some(Start::Other(why)) => return Err(Stop::Why(why)),
            None => return Err(Stop::Why(DAMAGED)),
        };
        let mut walk = Walk {
            at,
            text,
            native: Native::Unknown,
            known: Vec::new(),
            marks: 0,
        };
        // The version of R and the oldest one that can read this form.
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
