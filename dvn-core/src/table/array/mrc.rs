//! MRC2014 maps. The three axes on disk are columns, rows and sections.
//! Their directions in space are given separately by MAPC, MAPR and MAPS.
use super::{Answer, BAD, Grid, TYPE, Type, uint};

pub(super) fn starts(head: &[u8]) -> bool {
    head.get(208..212) == Some(b"MAP ") && head.get(214..216) == Some(b"\0\0")
}

fn order(head: &[u8]) -> Answer<bool> {
    match head[212..214] {
        [0x44, 0x44 | 0x41] => Ok(false),
        [0x11, 0x11] => Ok(true),
        _ => Err("unknown MRC machine stamp"),
    }
}
pub(super) fn offset(head: &[u8]) -> Answer<u64> {
    let extra = uint(order(head)?, head, 92, 4).ok_or(BAD)?;
    Ok(1024 + extra)
}

pub(super) fn axes(head: &[u8]) -> Answer<[u64; 3]> {
    let big = order(head)?;
    let axes = [64, 68, 72].map(|at| uint(big, head, at, 4).unwrap());
    let mut sorted = axes;
    sorted.sort_unstable();
    if sorted != [1, 2, 3] {
        return Err("unknown MRC axis order");
    }
    Ok(axes)
}

pub(super) fn read(head: &[u8]) -> Answer<Grid> {
    let big = order(head)?;
    axes(head)?;
    let word = |at| uint(big, head, at, 4).unwrap();
    let shape = [0, 4, 8].map(word);
    if shape.iter().any(|&n| n == 0 || n > i32::MAX as u64) {
        return Err(BAD);
    }
    let (kind, bytes) = match word(12) {
        0 => (Type::Signed, 1),
        1 => (Type::Signed, 2),
        2 => (Type::Float, 4),
        3 => (Type::Signed, 2),
        4 => (Type::Float, 4),
        6 => (Type::Unsigned, 2),
        12 => (Type::Float, 2),
        101 => (Type::Unsigned, 1),
        _ => return Err(TYPE),
    };
    Ok(Grid {
        packing: match word(12) {
            3 | 4 => super::COMPLEX,
            101 => super::Packing::Bits(4),
            _ => super::Packing::Plain,
        },
        shape: shape.into(),
        first: true,
        big,
        kind,
        bytes,
        scale: super::Scale::PLAIN,
    })
}
