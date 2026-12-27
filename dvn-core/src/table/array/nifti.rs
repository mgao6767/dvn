//! Single-file NIfTI-1 and NIfTI-2. The first dimension runs fastest.
//! A zero slope switches off scaling, including the intercept.
use super::{Answer, BAD, COMPLEX, Grid, Packing, Scale, TYPE, Type, uint};

pub(super) fn starts(head: &[u8]) -> bool {
    head.get(344..348) == Some(b"n+1\0") || head.get(4..12) == Some(b"n+2\0\r\n\x1a\n")
}

fn version(head: &[u8]) -> Answer<(bool, bool)> {
    match head.get(..4) {
        Some([92, 1, 0, 0]) => Ok((false, false)),
        Some([0, 0, 1, 92]) => Ok((false, true)),
        Some([28, 2, 0, 0]) => Ok((true, false)),
        Some([0, 0, 2, 28]) => Ok((true, true)),
        _ => Err(BAD),
    }
}
pub(super) fn offset(head: &[u8]) -> Answer<u64> {
    let (two, big) = version(head)?;
    if two {
        if head.get(4..12) != Some(b"n+2\0\r\n\x1a\n") {
            return Err(BAD);
        }
        return uint(big, head, 168, 8)
            .filter(|n| (544..=i64::MAX as u64).contains(n))
            .ok_or(BAD);
    }
    let at = f32::from_bits(uint(big, head, 108, 4).ok_or(BAD)? as u32);
    if head.get(344..348) != Some(b"n+1\0") || at < 352.0 || at.fract() != 0.0 {
        return Err(BAD);
    }
    Ok(at as u64)
}

pub(super) fn read(head: &[u8]) -> Answer<Grid> {
    let (two, big) = version(head)?;
    let dim = |i: usize| {
        if two {
            uint(big, head, 16 + 8 * i, 8)
        } else {
            uint(big, head, 40 + 2 * i, 2)
        }
    };
    let axes = dim(0).ok_or(BAD)? as usize;
    if !(1..=7).contains(&axes) {
        return Err(BAD);
    }
    let shape = (1..=axes).map(dim).collect::<Option<Vec<_>>>().ok_or(BAD)?;
    let max = if two { i64::MAX as u64 } else { 32767 };
    if shape.iter().any(|&n| !(1..=max).contains(&n)) {
        return Err(BAD);
    }
    let at = if two { 12 } else { 70 };
    let code = uint(big, head, at, 2).ok_or(BAD)?;
    let mut packing = Packing::Plain;
    let (kind, bytes) = match code {
        1 => {
            packing = Packing::Bits(1);
            (Type::Bool, 1)
        }
        32 | 1792 => {
            packing = COMPLEX;
            (Type::Float, if code == 32 { 4 } else { 8 })
        }
        128 | 2304 => {
            packing = Packing::Components(if code == 128 {
                &["red", "green", "blue"]
            } else {
                &["red", "green", "blue", "alpha"]
            });
            (Type::Unsigned, 1)
        }
        2 => (Type::Unsigned, 1),
        4 => (Type::Signed, 2),
        8 => (Type::Signed, 4),
        16 => (Type::Float, 4),
        64 => (Type::Float, 8),
        256 => (Type::Signed, 1),
        512 => (Type::Unsigned, 2),
        768 => (Type::Unsigned, 4),
        1024 => (Type::Signed, 8),
        1280 => (Type::Unsigned, 8),
        _ => return Err(TYPE),
    };

    let bits = match packing {
        Packing::Bits(n) => n as usize,
        Packing::Components(names) => bytes * names.len() * 8,
        Packing::Plain => bytes * 8,
    };
    if uint(big, head, at + 2, 2) != Some(bits as u64) {
        return Err(BAD);
    }
    let real = |i: usize| {
        if two {
            uint(big, head, 176 + 8 * i, 8).map(f64::from_bits)
        } else {
            uint(big, head, 112 + 4 * i, 4).map(|n| f32::from_bits(n as u32) as f64)
        }
    };
    let slope = real(0).ok_or(BAD)?;
    let scale = if slope == 0. || slope.is_nan() || matches!(code, 128 | 2304) {
        Scale::PLAIN
    } else {
        Scale::new(slope, real(1).ok_or(BAD)?)?
    };
    Ok(Grid {
        packing,
        shape,
        first: true,
        big,
        kind,
        bytes,
        scale,
    })
}
