//! The three entries of a NumPy .npy header. Parse a small grammar of
//! literals. Never evaluate the header or deserialize Python objects.
use super::{
    Answer, BAD, Format, Grid, HEADER, LARGE, SIZE, TYPE, Type, container::Contents, uint,
};
use std::{
    borrow::Cow,
    io::{Cursor, Read},
};
mod fields;
mod objects;
const OBJECT: &str = "the NumPy object array has an unsupported value type";
use fields::Dtype;

pub(super) fn offset(head: &[u8]) -> Answer<u64> {
    match head[6..8] {
        [1, 0] => Ok(10 + uint(false, head, 8, 2).unwrap()),
        [2 | 3, 0] => Ok(12 + uint(false, head, 8, 4).unwrap()),
        _ => Err("unknown NumPy file version"),
    }
}

fn quoted<'a>(text: &mut &'a str) -> Answer<&'a str> {
    let quote = match text.as_bytes().first() {
        Some(b'\'' | b'"') => text.as_bytes()[0] as char,
        _ => return Err(BAD),
    };
    let (word, rest) = text[1..].split_once(quote).ok_or(BAD)?;
    *text = rest.trim_start();
    Ok(word)
}

pub(super) fn read(head: &[u8]) -> Answer<Grid> {
    let (dtype, shape, first) = header(head)?;
    match dtype {
        Dtype::Scalar(s) => scalar(&s, shape, first),
        _ => Err(TYPE),
    }
}

fn header(head: &[u8]) -> Answer<(Dtype, Vec<u64>, bool)> {
    let at = if head[6] == 1 { 10 } else { 12 };
    let text: Cow<'_, str> = if head[6] < 3 && !head[at..].is_ascii() {
        Cow::Owned(head[at..].iter().copied().map(char::from).collect())
    } else {
        Cow::Borrowed(str::from_utf8(&head[at..]).map_err(|_| BAD)?)
    };
    let mut text = text
        .strip_suffix('\n')
        .ok_or(BAD)?
        .trim()
        .strip_prefix('{')
        .and_then(|s| s.strip_suffix('}'))
        .ok_or(BAD)?
        .trim();
    let (mut dtype, mut first, mut shape) = (None, None, None);
    while !text.is_empty() {
        let key = quoted(&mut text)?;
        text = text.strip_prefix(':').ok_or(BAD)?.trim_start();
        match key {
            "descr" if dtype.is_none() => dtype = Some(fields::parse(&mut text, 0)?),
            "fortran_order" if first.is_none() => {
                if let Some(rest) = text.strip_prefix("True") {
                    first = Some(true);
                    text = rest;
                } else {
                    text = text.strip_prefix("False").ok_or(BAD)?;
                    first = Some(false);
                }
            }
            "shape" if shape.is_none() => {
                let (dims, rest) = text
                    .strip_prefix('(')
                    .and_then(|s| s.split_once(')'))
                    .ok_or(BAD)?;
                let mut axes = Vec::new();
                for dim in dims.trim().split_terminator(',') {
                    if axes.len() >= 64 {
                        return Err(BAD);
                    }
                    axes.push(dim.trim().parse().map_err(|_| BAD)?);
                }
                if axes.len() == 1 && !dims.trim().ends_with(',') {
                    return Err(BAD);
                }
                shape = Some(axes);
                text = rest;
            }
            _ => return Err(BAD),
        }
        text = text.trim_start();
        if !text.is_empty() {
            text = text.strip_prefix(',').ok_or(BAD)?.trim_start();
        }
    }
    Ok((dtype.ok_or(BAD)?, shape.ok_or(BAD)?, first.ok_or(BAD)?))
}

fn scalar(dtype: &str, shape: Vec<u64>, first: bool) -> Answer<Grid> {
    let (order, kind, bytes) = match dtype.as_bytes() {
        [order, b'c', b'1', b'6'] => (*order, b'c', 16),
        [order, kind, n @ (b'1' | b'2' | b'4' | b'8')] => (*order, *kind, usize::from(n - b'0')),
        _ => return Err(TYPE),
    };
    let big = match order {
        b'>' => true,
        b'<' => false,
        b'|' if bytes == 1 => false,
        _ => return Err(TYPE),
    };
    let mut packing = super::Packing::Plain;
    let mut bytes = bytes;
    let kind = match kind {
        b'i' => Type::Signed,
        b'u' => Type::Unsigned,
        b'f' if bytes >= 2 => Type::Float,
        b'c' if bytes >= 8 => {
            bytes /= 2;
            packing = super::COMPLEX;
            Type::Float
        }
        b'b' if bytes == 1 => Type::Bool,
        _ => return Err(TYPE),
    };
    Ok(Grid {
        packing,
        shape,
        first,
        big,
        kind,
        bytes,
        scale: super::Scale::PLAIN,
    })
}

pub(super) fn arrays(format: Format, file: &[u8], out: &mut Contents) -> Answer<Format> {
    if format == Format::Npy {
        member("", file, out)?;
        return Ok(format);
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(file)).map_err(|_| BAD)?;
    if archive.len() > 4096 {
        return Err(super::container::MANY);
    }
    let mut left = out.room;
    for i in 0..archive.len() {
        let mut item = archive.by_index(i).map_err(|_| BAD)?;
        if item.is_dir() {
            continue;
        }
        let Some(name) = item
            .name()
            .map_err(|_| BAD)?
            .strip_suffix(".npy")
            .map(str::to_owned)
        else {
            out.skip(&item.name().map_err(|_| BAD)?);
            continue;
        };
        if item.size() > left as u64 {
            return Err(LARGE);
        }
        let mut bytes = Vec::new();
        let limit = item.size() + 1;
        (&mut item)
            .take(limit)
            .read_to_end(&mut bytes)
            .map_err(|_| BAD)?;
        if bytes.len() as u64 != item.size() {
            return Err(SIZE);
        }
        left -= bytes.len();
        let before = (out.parts.len(), out.bytes.len());
        match member(&name, &bytes, out) {
            Err(TYPE | OBJECT) => {
                out.parts.truncate(before.0);
                out.bytes.truncate(before.1);
                out.skip(&name);
            }
            other => other?,
        }
    }
    Ok(format)
}

fn member(name: &str, file: &[u8], out: &mut Contents) -> Answer<()> {
    if file.len() < 12 || !file.starts_with(b"\x93NUMPY") {
        return Err(BAD);
    }
    let end = offset(file)?;
    if end > HEADER {
        return Err(LARGE);
    }
    let (head, raw) = file.split_at_checked(end as usize).ok_or(SIZE)?;
    let (dtype, shape, first) = header(head)?;
    if matches!(&dtype, Dtype::Scalar(s) if matches!(s.as_str(), "|O" | "|O4" | "|O8")) {
        return objects::read(out, name, shape, first, raw)
            .map_err(|why| if why == TYPE { OBJECT } else { why });
    }
    let width = dtype.width()?;
    let size = shape
        .iter()
        .try_fold(width as u64, |n, &d| n.checked_mul(d))
        .ok_or(SIZE)?;
    if size != raw.len() as u64 {
        return Err(SIZE);
    }
    // Records in an archive may have subarrays with their own C order.
    // Normalize the outer grid once, leaving each record intact.
    if first && shape.len() > 1 && !raw.is_empty() {
        let mut ordered = vec![0; raw.len()];
        for (i, src) in raw.chunks_exact(width).enumerate() {
            let (mut ix, mut pos) = (i, 0usize);
            for &d in &shape {
                pos = pos * d as usize + ix % d as usize;
                ix /= d as usize;
            }
            ordered[pos * width..(pos + 1) * width].copy_from_slice(src);
        }
        dtype.read(out, name, shape, &ordered)
    } else {
        dtype.read(out, name, shape, raw)
    }
}
