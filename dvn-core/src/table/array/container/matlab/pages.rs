//! Oversized workspaces. Index dense numeric arrays in the source and
//! pass the remaining variables to the usual reader together, so they
//! can still share a MATLAB subsystem.
use super::{BAD, Contents, LARGE, MANY, SIZE, Type, check, level4};
use crate::{
    Result, bad,
    rows::{self, Text},
    table::{
        array::{Data, Grid, Packing, Part, Scale, gzip::take},
        contained,
        layout::uint,
        r_stream::{Cursor, Step, Stop},
    },
};
use std::ops::Range;

// Plain samples retain their file offsets. Each compressed matrix
// gets a separate range after the end of the file.
pub(in crate::table::array) struct Pages<T> {
    text: T,
    blocks: Vec<(u64, Range<u64>)>,
    here: Option<(usize, u64, Cursor)>,
}

impl<T: Text> Pages<T> {
    pub(in crate::table::array) fn read(
        &mut self,
        range: Range<u64>,
        into: &mut Vec<u8>,
    ) -> Result<()> {
        let Some(i) = self
            .blocks
            .partition_point(|(base, _)| *base <= range.start)
            .checked_sub(1)
        else {
            return rows::read(&mut self.text, range, into);
        };
        let (base, source) = &self.blocks[i];
        let mut read = || -> Step<()> {
            if self
                .here
                .as_ref()
                .is_none_or(|(block, at, _)| *block != i || range.start < *at)
            {
                self.here = Some((i, *base, Cursor::region(source.clone(), true)?));
            }
            let (_, at, decoder) = self.here.as_mut().unwrap();
            decoder.skip(range.start - *at, &mut self.text)?;
            into.resize((range.end - range.start) as usize, 0);
            take(decoder, &mut self.text, into)?;
            *at = range.end;
            Ok(())
        };
        read().map_err(|why| match why {
            Stop::Why(why) => bad(why),
            Stop::Fail(error) => error,
        })
    }
}

fn part(out: &mut Contents, name: String, grid: Grid, offset: u64) -> Step<()> {
    if out.parts.len() >= 4096 || name.len() > 4096 {
        return Err(Stop::Why(MANY));
    }
    out.parts.push(Part {
        name,
        grid,
        offset,
        rows: 0..0,
        header: Vec::new(),
        sparse: None,
    });
    Ok(())
}

fn names(name: &str, complex: bool) -> Vec<String> {
    if complex {
        vec![format!("{name}.real"), format!("{name}.imag")]
    } else {
        vec![name.into()]
    }
}

pub(in crate::table::array::container) fn open<T: Text>(
    mut text: T,
    size: u64,
    out: &mut Contents,
) -> Step<Data<T>> {
    let mut rest = Vec::new();
    rows::read(&mut text, 0..size.min(276), &mut rest)?;
    let mut blocks = Vec::new();
    let mut base = size;
    let mut head = Vec::new();
    if level4::header(&rest).is_some() {
        rest.clear();
        let mut start = 0;
        while start < size {
            rows::read(&mut text, start..size.min(start + 276), &mut head)?;
            let h = level4::header(&head).ok_or(Stop::Why(BAD))?;
            let grid = Grid {
                kind: h.kind,
                bytes: h.width,
                shape: vec![h.rows as u64, h.cols as u64],
                big: h.big,
                first: true,
                packing: Packing::Plain,
                scale: Scale::PLAIN,
            };
            let mut at = start + 21 + h.name.len() as u64;
            let n = grid.size().ok_or(Stop::Why(SIZE))?;
            for name in names(h.name, h.complex) {
                if n > size - at {
                    return Err(Stop::Why(SIZE));
                }
                if h.class == 0 {
                    part(out, name, grid.clone(), at)?;
                } else {
                    append(&mut text, start..at + n, &mut rest, out.room)?;
                }
                at += n;
            }
            start = at;
        }
    } else {
        let big = match rest.get(124..128) {
            Some(b"\0\x01IM") => false,
            Some(b"\x01\0MI") => true,
            _ => return Err(Stop::Why(LARGE)),
        };
        rest.truncate(128);
        let subsystem = uint(big, &rest, 116, 8).unwrap();
        rest[116..124].fill(0);
        let mut start = 128;
        while start < size {
            rows::read(&mut text, start..size.min(start + 8), &mut head)?;
            let (tag, len) = tag(&head, big)?;
            let end = start + 8 + len;
            if end > size || !matches!(tag, 14 | 15) {
                return Err(Stop::Why(BAD));
            }
            let compressed = tag == 15;
            let source = if compressed {
                start + 8..end
            } else {
                start..end
            };
            let mut cursor = Cursor::region(source.clone(), compressed)?;
            let (tag, n) = tag_bytes(&mut cursor, &mut text, big)?;
            if tag != 14 {
                return Err(Stop::Why(BAD));
            }
            let offset = if compressed { base } else { start };
            if start != subsystem
                && n >= 65536
                && dense(&mut text, &mut cursor, big, offset, n, out)?
            {
                cursor.end(&mut text)?;
                if compressed {
                    blocks.push((base, source));
                    base = base.checked_add(n + 8).ok_or(Stop::Why(SIZE))?;
                }
            } else {
                if start == subsystem {
                    let at = rest.len() as u64;
                    rest[116..124].copy_from_slice(&if big {
                        at.to_be_bytes()
                    } else {
                        at.to_le_bytes()
                    });
                }
                append(&mut text, start..end, &mut rest, out.room)?;
            }
            start = end;
        }
    }
    let first = out.parts.len();
    if first == 0 {
        return Err(Stop::Why(LARGE));
    }
    if !rest.is_empty() {
        contained(|| super::read(rest, out))
            .unwrap_or(Err(BAD))
            .map_err(Stop::Why)?;
    }
    base.checked_add(out.bytes.len() as u64)
        .ok_or(Stop::Why(SIZE))?;
    for part in &mut out.parts[first..] {
        part.offset += base;
    }
    let data = if blocks.is_empty() {
        Data::Plain(text)
    } else {
        Data::Mat(Box::new(Pages {
            text,
            blocks,
            here: None,
        }))
    };
    Ok(Data::Appended(
        Box::new(data),
        base,
        std::mem::take(&mut out.bytes),
    ))
}

fn append(text: &mut impl Text, range: Range<u64>, rest: &mut Vec<u8>, room: usize) -> Step<()> {
    if range.end - range.start > room.saturating_sub(rest.len()) as u64 {
        return Err(Stop::Why(LARGE));
    }
    let mut bytes = Vec::new();
    rows::read(text, range, &mut bytes)?;
    rest.extend(bytes);
    Ok(())
}

fn tag(bytes: &[u8], big: bool) -> Step<(u64, u64)> {
    Ok((
        uint(big, bytes, 0, 4).ok_or(Stop::Why(SIZE))?,
        uint(big, bytes, 4, 4).ok_or(Stop::Why(SIZE))?,
    ))
}
fn tag_bytes(cursor: &mut Cursor, text: &mut impl Text, big: bool) -> Step<(u64, u64)> {
    tag(&cursor.array::<8>(text)?, big)
}

fn dense(
    text: &mut impl Text,
    cursor: &mut Cursor,
    big: bool,
    base: u64,
    n: u64,
    out: &mut Contents,
) -> Step<bool> {
    // A bounded prefix covers flags, dimensions and a variable name.
    let mut prefix = [0; 4608];
    take(&mut cursor.copy()?, text, &mut prefix)?;
    let mut tail = prefix.as_slice();
    let (tag, flags) = check::element(&mut tail, big).map_err(Stop::Why)?;
    if tag != 6 || flags.len() != 8 {
        return Err(Stop::Why(BAD));
    }
    let flags = uint(big, flags, 0, 4).unwrap();
    if !matches!(flags & 255, 6..=15) {
        return Ok(false);
    }
    let (tag, dims) = check::element(&mut tail, big).map_err(Stop::Why)?;
    if !matches!(tag, 5 | 6) || !(8..=256).contains(&dims.len()) || dims.len() % 4 != 0 {
        return Err(Stop::Why(SIZE));
    }
    let shape: Vec<_> = dims
        .as_chunks::<4>()
        .0
        .iter()
        .map(|d| uint(big, d, 0, 4).unwrap())
        .collect();
    let (tag, name) = check::element(&mut tail, big).map_err(Stop::Why)?;
    if !matches!(tag, 1 | 2 | 16) || name.is_empty() {
        return Ok(false);
    }
    let name = str::from_utf8(name).map_err(|_| Stop::Why(BAD))?;
    let mut at = (prefix.len() - tail.len()) as u64;
    cursor.skip(at, text)?;
    for name in names(name, flags & 2048 != 0) {
        let (tag, len) = tag_bytes(cursor, text, big)?;
        let (kind, bytes) = match tag {
            1 => (Type::Signed, 1),
            2 => (Type::Unsigned, 1),
            3 => (Type::Signed, 2),
            4 => (Type::Unsigned, 2),
            5 => (Type::Signed, 4),
            6 => (Type::Unsigned, 4),
            7 => (Type::Float, 4),
            9 => (Type::Float, 8),
            12 => (Type::Signed, 8),
            13 => (Type::Unsigned, 8),
            _ => return Err(Stop::Why(BAD)),
        };
        let kind = if flags & 512 != 0 { Type::Bool } else { kind };
        let grid = Grid {
            kind,
            bytes,
            shape: shape.clone(),
            big,
            first: true,
            packing: Packing::Plain,
            scale: Scale::PLAIN,
        };
        at += 8;
        if grid.size() != Some(len) || at + len > n {
            return Err(Stop::Why(SIZE));
        }
        part(
            out,
            name,
            grid,
            base.checked_add(8 + at).ok_or(Stop::Why(SIZE))?,
        )?;
        let padded = len.next_multiple_of(8);
        cursor.skip(padded, text)?;
        at += padded;
    }
    if at != n {
        return Err(Stop::Why(SIZE));
    }
    Ok(true)
}
