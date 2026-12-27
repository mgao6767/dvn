//! Each FITS header and data unit ends at a 2880-byte boundary.
//! Follow even the units we cannot display to find the next image.
use super::{
    Answer, Array, BAD, Data, Format, Grid, HEADER, Part, SIZE, Scale, Step, Stop, TYPE, Text,
    Type, rows,
};
use std::collections::BTreeSet;

const BLOCK: u64 = 2880;

fn value(card: &[u8]) -> Answer<&str> {
    let bytes = card[8..].strip_prefix(b"= ").ok_or(BAD)?;
    let text = str::from_utf8(bytes).map_err(|_| BAD)?.trim();
    if let Some(rest) = text.strip_prefix('\'') {
        return Ok(rest.split_once('\'').ok_or(BAD)?.0.trim_end());
    }
    Ok(text.split('/').next().unwrap().trim())
}
fn real(s: &str) -> Answer<f64> {
    s.replace('D', "E").parse().map_err(|_| BAD)
}

struct Unit {
    name: String,
    grid: Option<Grid>,
    bytes: u64,
}

fn read(head: &[u8], index: usize) -> Answer<Unit> {
    let mut cards = head.as_chunks::<80>().0.iter();
    let mut next = |name: &str| {
        let card = cards.next().ok_or(BAD)?;
        if card[..8].trim_ascii_end() != name.as_bytes() {
            return Err(BAD);
        }
        value(card)
    };
    let image = if index == 0 {
        if next("SIMPLE")? != "T" {
            return Err(BAD);
        }
        true
    } else {
        next("XTENSION")? == "IMAGE"
    };
    let (kind, bytes) = match next("BITPIX")? {
        "8" => (Type::Unsigned, 1),
        "16" => (Type::Signed, 2),
        "32" => (Type::Signed, 4),
        "64" => (Type::Signed, 8),
        "-32" => (Type::Float, 4),
        "-64" => (Type::Float, 8),
        _ => return Err(TYPE),
    };
    let axes = next("NAXIS")?.parse::<usize>().map_err(|_| BAD)?;
    if axes > 999 {
        return Err(BAD);
    }
    let mut shape = Vec::new();
    for i in 1..=axes {
        shape.push(
            next(&format!("NAXIS{i}"))?
                .parse::<u64>()
                .map_err(|_| BAD)?,
        )
    }
    let mut name = if index == 0 {
        "PRIMARY".to_string()
    } else {
        format!("IMAGE {index}")
    };
    let (mut factor, mut zero, mut blank, mut version) = (None, None, None, None);
    let (mut extra, mut groups) = (None, None);
    let mut seen = BTreeSet::new();
    for card in cards.by_ref() {
        let key = card[..8].trim_ascii_end();
        if key == b"END" {
            if card[3..].iter().any(|&b| b != b' ') {
                return Err(BAD);
            }
            break;
        }
        if !matches!(
            key,
            b"SIMPLE"
                | b"BITPIX"
                | b"NAXIS"
                | b"PCOUNT"
                | b"GCOUNT"
                | b"GROUPS"
                | b"EXTNAME"
                | b"EXTVER"
                | b"BLANK"
                | b"BSCALE"
                | b"BZERO"
        ) {
            continue;
        }
        if !seen.insert(key) {
            return Err(BAD);
        }
        let v = value(card)?;
        match key {
            b"SIMPLE" | b"BITPIX" | b"NAXIS" => return Err(BAD),
            b"PCOUNT" => extra = Some(v.parse::<u64>().map_err(|_| BAD)?),
            b"GCOUNT" => groups = Some(v.parse::<u64>().map_err(|_| BAD)?),
            b"GROUPS" if v != "F" => return Err("FITS random groups cannot be read"),
            b"EXTNAME" if !v.is_empty() => name = v.into(),
            b"EXTVER" => version = Some(v.parse::<u64>().map_err(|_| BAD)?),
            b"BLANK" if image => blank = Some(v.parse::<i128>().map_err(|_| BAD)?),
            b"BSCALE" if image => factor = Some(real(v)?),
            b"BZERO" if image => zero = Some(v),
            _ => {}
        }
    }
    if cards.flatten().any(|&b| b != b' ') {
        return Err(BAD);
    }
    if let Some(v) = version {
        name.push_str(&format!("[{v}]"))
    }
    let (extra, groups) = match (index, extra, groups) {
        (0, None, None) => (0, 1),
        (_, Some(x), Some(g)) if g > 0 => (x, g),
        _ => return Err(BAD),
    };
    if image && (extra != 0 || groups != 1) {
        return Err(BAD);
    }
    let samples = if axes == 0 {
        0
    } else {
        shape
            .iter()
            .try_fold(1u64, |n, &x| n.checked_mul(x))
            .ok_or(SIZE)?
    };
    let length = samples
        .checked_add(extra)
        .and_then(|v| v.checked_mul(groups))
        .and_then(|v| v.checked_mul(bytes as u64))
        .ok_or(SIZE)?;
    let grid = if image && samples != 0 {
        let factor = factor.unwrap_or(1.);
        let zero = zero.unwrap_or("0");
        let mut scale = if kind == Type::Signed
            && factor == 1.
            && zero.parse::<u64>().ok() == Some(1 << (bytes * 8 - 1))
        {
            Scale {
                biased: true,
                ..Scale::PLAIN
            }
        } else {
            Scale::new(factor, real(zero)?)?
        };
        if blank.is_some() && kind == Type::Float {
            return Err(BAD);
        }
        scale.blank = blank;
        Some(Grid {
            shape,
            first: true,
            big: true,
            kind,
            bytes,
            scale,
        })
    } else {
        None
    };
    Ok(Unit {
        name,
        grid,
        bytes: length,
    })
}

pub(super) fn open<T: Text>(size: u64, mut text: T) -> Step<Array<T>> {
    let mut parts = Vec::new();
    let mut names = BTreeSet::new();
    let mut at = 0u64;
    let mut total = 0;
    let mut index = 0;
    let mut skipped = 0;
    let mut block = Vec::new();
    while at < size {
        crate::watch::check()?;
        let mut header = Vec::new();
        loop {
            total += BLOCK;
            if total > HEADER {
                return Err(Stop::Why("the FITS headers exceed 8 MiB"));
            }
            if size - at < BLOCK {
                return Err(Stop::Why(SIZE));
            }
            rows::read(&mut text, at..at + BLOCK, &mut block)?;
            header.extend_from_slice(&block);
            at += BLOCK;
            if block
                .as_chunks::<80>()
                .0
                .iter()
                .any(|card| &card[..8] == b"END     ")
            {
                break;
            }
        }
        let unit = read(&header, index).map_err(Stop::Why)?;
        let padding = (BLOCK - unit.bytes % BLOCK) % BLOCK;
        let end = at
            .checked_add(unit.bytes)
            .and_then(|v| v.checked_add(padding))
            .filter(|&v| v <= size)
            .ok_or(Stop::Why(SIZE))?;
        if let Some(grid) = unit.grid {
            if padding > 0 {
                rows::read(&mut text, end - padding..end, &mut block)?;
                if block.iter().any(|&b| b != 0) {
                    return Err(Stop::Why("unexpected data after the FITS image"));
                }
            }
            let mut name = unit.name;
            if !names.insert(name.clone()) {
                name.push_str(&format!(" (HDU {index})"));
                if !names.insert(name.clone()) {
                    return Err(Stop::Why("duplicate FITS image names"));
                }
            }
            parts.push(Part {
                name,
                grid,
                offset: at,
                header,
                rows: 0..0,
            });
        } else if unit.bytes != 0 {
            skipped += 1
        }
        at = end;
        index += 1;
    }
    let mut notes = Vec::new();
    if skipped != 0 {
        notes.push(format!("skipped {skipped} non-image FITS extensions"))
    }
    Array::collect(Data::Plain(text), Format::Fits, parts, notes, skipped == 0).map_err(Stop::Why)
}
