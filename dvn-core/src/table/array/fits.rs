//! One primary FITS image. Header records are 80 bytes, and both the
//! header and the image end on a 2880-byte boundary.
use super::{Answer, BAD, Grid, SCALE, TYPE, Type};

fn value(card: &[u8]) -> Answer<&str> {
    let bytes = card[8..].strip_prefix(b"= ").ok_or(BAD)?;
    let text = str::from_utf8(bytes).map_err(|_| BAD)?;
    Ok(text.split('/').next().unwrap().trim())
}

pub(super) fn read(head: &[u8]) -> Answer<Grid> {
    let mut cards = head.as_chunks::<80>().0.iter();
    let mut next = |name: &str| {
        let card = cards.next().ok_or(BAD)?;
        if card[..8].trim_ascii_end() != name.as_bytes() {
            return Err(BAD);
        }
        value(card)
    };
    if next("SIMPLE")? != "T" {
        return Err(BAD);
    }
    let (mut kind, bytes) = match next("BITPIX")? {
        "8" => (Type::Unsigned, 1),
        "16" => (Type::Signed, 2),
        "32" => (Type::Signed, 4),
        "64" => (Type::Signed, 8),
        "-32" => (Type::Float, 4),
        "-64" => (Type::Float, 8),
        _ => return Err(TYPE),
    };
    let axes = next("NAXIS")?.parse::<usize>().map_err(|_| BAD)?;
    if !(1..=999).contains(&axes) {
        return Err("there is no primary FITS image");
    }
    let mut shape = Vec::new();
    for i in 1..=axes {
        let n = next(&format!("NAXIS{i}"))?.parse().map_err(|_| BAD)?;
        if n == 0 {
            return Err("there is no primary FITS image");
        }
        shape.push(n)
    }
    let mut biased = false;
    let mut scale = false;
    let mut zero = false;
    for card in cards.by_ref() {
        match card[..8].trim_ascii_end() {
            b"END" if card[3..].iter().all(|&b| b == b' ') => break,
            b"END" | b"SIMPLE" | b"BITPIX" | b"NAXIS" => return Err(BAD),
            b"BLANK" => return Err("a FITS image with a blank pixel code cannot be read"),
            b"GROUPS" if value(card)? != "F" => return Err("FITS random groups cannot be read"),
            b"BSCALE" if !scale => {
                scale = true;
                if !matches!(value(card)?, "1" | "1.0") {
                    return Err(SCALE);
                }
            }
            b"BZERO" if !zero => {
                zero = true;
                let v = value(card)?;
                if !matches!(v, "0" | "0.0") {
                    if kind != Type::Signed || v.parse::<u64>().ok() != Some(1 << (8 * bytes - 1)) {
                        return Err(SCALE);
                    }
                    biased = true;
                    kind = Type::Unsigned;
                }
            }
            b"BZERO" | b"BSCALE" => return Err(BAD),
            _ => {}
        }
    }
    if cards.flatten().any(|&b| b != b' ') {
        return Err(BAD);
    }
    Ok(Grid {
        shape,
        first: true,
        big: true,
        kind,
        bytes,
        biased,
    })
}
