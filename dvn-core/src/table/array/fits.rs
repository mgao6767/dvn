//! Each FITS header and data unit ends at a 2880-byte boundary.
//! Follow even the units we cannot display to find the next image.
use super::{
    Answer, Array, BAD, Data, Format, Grid, HEADER, Part, SIZE, Scale, Step, Stop, TYPE, Text,
    Type, rows,
};
use super::{LARGE, container::Contents};
use std::{collections::BTreeSet, io::Read};

mod tables;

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
    random: Option<(u64, u64)>,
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
    let mut random = false;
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
            b"GROUPS" if v == "T" && index == 0 => random = true,
            b"GROUPS" if v != "F" => return Err(BAD),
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
    if random {
        if axes < 2 || shape.remove(0) != 0 || extra > 999 {
            return Err(BAD);
        }
    } else if image && (extra != 0 || groups != 1) {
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
            packing: super::Packing::Plain,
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
        random: random.then_some((extra, groups)),
    })
}

pub(super) fn open<T: Text>(mut size: u64, mut text: T, room: usize) -> Step<Array<T>> {
    let mut extra = Contents::new(room);
    let mut data = if text.after(0, size)?.starts_with(b"\x1f\x8b") {
        if size > extra.room as u64 {
            return Err(Stop::Why(LARGE));
        }
        let mut packed = Vec::new();
        rows::read(&mut text, 0..size, &mut packed)?;
        let mut bytes = Vec::new();
        flate2::read::MultiGzDecoder::new(packed.as_slice())
            .take(extra.room as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Stop::Why("invalid FITS gzip stream"))?;
        if bytes.len() > extra.room {
            return Err(Stop::Why(LARGE));
        }
        size = bytes.len() as u64;
        Data::Held(bytes)
    } else {
        Data::Plain(text)
    };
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
            data.read(at..at + BLOCK, &mut block)?;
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
        if let Some((params, groups)) = unit.random {
            if unit.bytes > extra.room as u64 {
                return Err(Stop::Why(LARGE));
            }
            let mut raw = Vec::new();
            data.read(at..at + unit.bytes, &mut raw)?;
            let grid = unit.grid.ok_or(Stop::Why(BAD))?;
            tables::groups(
                &mut extra,
                &header,
                &raw,
                grid,
                params as usize,
                groups as usize,
            )
            .map_err(Stop::Why)?;
        } else if let Some(grid) = unit.grid {
            if padding > 0 {
                data.read(end - padding..end, &mut block)?;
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
                sparse: None,
                name,
                grid,
                offset: at,
                header,
                rows: 0..0,
            });
        } else if index > 0
            && matches!(
                value(&header[..80]).map_err(Stop::Why)?,
                "TABLE" | "BINTABLE"
            )
            && unit.bytes != 0
        {
            if unit.bytes > extra.room as u64 {
                return Err(Stop::Why(LARGE));
            }
            let mut bytes = Vec::new();
            data.read(at..at + unit.bytes, &mut bytes)?;
            let mut name = unit.name;
            if !names.insert(name.clone()) {
                name.push_str(&format!(" (HDU {index})"));
            }
            crate::table::contained(|| tables::read(&mut extra, &header, &bytes, &name))
                .unwrap_or(Err(BAD))
                .map_err(Stop::Why)?;
        } else if unit.bytes != 0 {
            skipped += 1
        }
        for mut part in extra.parts.drain(..) {
            part.offset = part.offset.checked_add(size).ok_or(Stop::Why(SIZE))?;
            parts.push(part);
            if parts.len() > 4096 {
                return Err(Stop::Why(super::container::MANY));
            }
        }
        at = end;
        index += 1;
    }
    let mut notes = Vec::new();
    if skipped != 0 {
        let suffix = if skipped == 1 { "" } else { "s" };
        notes.push(format!(
            "skipped {skipped} unsupported FITS extension{suffix}"
        ))
    }
    if !extra.bytes.is_empty() {
        data = Data::Appended(Box::new(data), size, extra.bytes);
    }
    let mut seen = BTreeSet::new();
    if parts.iter().any(|p| !seen.insert(&p.name)) {
        return Err(Stop::Why("duplicate FITS names"));
    }
    Array::collect(data, Format::Fits, parts, notes, skipped == 0).map_err(Stop::Why)
}
