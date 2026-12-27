//! The three entries of a NumPy .npy header. Read only plain scalars
//! and tuples of dimensions. Object arrays can contain Python pickles.
use super::{Answer, BAD, Grid, TYPE, Type, uint};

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
    let at = if head[6] == 1 { 10 } else { 12 };
    let text = str::from_utf8(&head[at..]).map_err(|_| BAD)?;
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
            "descr" if dtype.is_none() => dtype = Some(quoted(&mut text).map_err(|_| TYPE)?),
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
    let (order, kind, bytes) = match dtype.ok_or(BAD)?.as_bytes() {
        [order, kind, n @ (b'1' | b'2' | b'4' | b'8')] => (*order, *kind, usize::from(n - b'0')),
        _ => return Err(TYPE),
    };
    let big = match order {
        b'>' => true,
        b'<' => false,
        b'|' if bytes == 1 => false,
        _ => return Err(TYPE),
    };
    let kind = match kind {
        b'i' => Type::Signed,
        b'u' => Type::Unsigned,
        b'f' if bytes >= 4 => Type::Float,
        b'b' if bytes == 1 => Type::Bool,
        _ => return Err(TYPE),
    };
    Ok(Grid {
        shape: shape.ok_or(BAD)?,
        first: first.ok_or(BAD)?,
        big,
        kind,
        bytes,
        scale: super::Scale::PLAIN,
    })
}
