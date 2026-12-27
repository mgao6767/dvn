//! Single-file NIfTI-1. The first dimension runs fastest. A zero slope
//! switches off scaling, including the intercept.
use super::{Answer, BAD, Grid, Scale, TYPE, Type, uint};

fn float(head: &[u8], big: bool, at: usize) -> f32 {
    f32::from_bits(uint(big, head, at, 4).unwrap() as u32)
}
pub(super) fn offset(head: &[u8]) -> Answer<u64> {
    let big = match head[..4] {
        [92, 1, 0, 0] => false,
        [0, 0, 1, 92] => true,
        _ => return Err(BAD),
    };
    let at = float(head, big, 108);
    if at < 352.0 || at.fract() != 0.0 {
        return Err(BAD);
    }
    Ok(at as u64)
}

pub(super) fn read(head: &[u8]) -> Answer<Grid> {
    let big = head[0] == 0;
    let short = |at| uint(big, head, at, 2).unwrap();
    let axes = short(40) as usize;
    if !(1..=7).contains(&axes) {
        return Err(BAD);
    }
    let shape: Vec<_> = (1..=axes).map(|i| short(40 + i * 2)).collect();
    if shape.iter().any(|&n| !(1..=32767).contains(&n)) {
        return Err(BAD);
    }
    let (kind, bytes) = match short(70) {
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
    if short(72) != bytes as u64 * 8 {
        return Err(BAD);
    }
    let slope = float(head, big, 112);
    let scale = if slope == 0.0 || slope.is_nan() {
        Scale::PLAIN
    } else {
        Scale::new(slope.into(), float(head, big, 116).into())?
    };
    Ok(Grid {
        shape,
        first: true,
        big,
        kind,
        bytes,
        scale,
    })
}
