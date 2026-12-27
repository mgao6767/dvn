//! Level 4 has no signature. Require a plausible MOPT word, dimensions,
//! imaginary flag and terminated variable name before claiming the file.
use super::{Answer, BAD, Contents, SIZE, Type, sparse};
use crate::table::{array::Scale, layout::uint};

pub(super) struct Header<'a> {
    pub(super) big: bool,
    pub(super) kind: Type,
    pub(super) width: usize,
    pub(super) class: u64,
    pub(super) rows: usize,
    pub(super) cols: usize,
    pub(super) complex: bool,
    pub(super) name: &'a str,
}

pub(super) fn header(file: &[u8]) -> Option<Header<'_>> {
    let big = uint(false, file, 0, 4)? > 52;
    let word = |at| uint(big, file, at, 4);
    let code = word(0)?.checked_sub(if big { 1000 } else { 0 })?;
    let (kind, width) = match code / 10 {
        0 => (Type::Float, 8),
        1 => (Type::Float, 4),
        2 => (Type::Signed, 4),
        3 => (Type::Signed, 2),
        4 => (Type::Unsigned, 2),
        5 => (Type::Unsigned, 1),
        _ => return None,
    };
    let class = code % 10;
    let rows = word(4)?;
    let cols = word(8)?;
    let imag = word(12)?;
    let len = word(16)?;
    if class > 2
        || imag > 1
        || rows > i32::MAX as u64
        || cols > i32::MAX as u64
        || !(2..=256).contains(&len)
        || (class != 0 && imag != 0)
        || (class == 2 && (rows == 0 || !matches!(cols, 3 | 4)))
    {
        return None;
    }
    let name = file.get(20..20 + len as usize)?.strip_suffix(&[0])?;
    let name = std::str::from_utf8(name).ok()?;
    if name.chars().any(char::is_control) {
        return None;
    }
    Some(Header {
        big,
        kind,
        width,
        class,
        rows: rows as usize,
        cols: cols as usize,
        complex: imag == 1,
        name,
    })
}

pub(super) fn read(mut file: &[u8], out: &mut Contents) -> Answer<()> {
    while !file.is_empty() {
        let h = header(file).ok_or(BAD)?;
        let name = h.name.to_string();
        let shape = vec![h.rows as u64, h.cols as u64];
        let len = h
            .rows
            .checked_mul(h.cols)
            .and_then(|n| n.checked_mul(h.width))
            .ok_or(SIZE)?;
        file = &file[21 + h.name.len()..];
        if h.class == 0 {
            let names = if h.complex {
                vec![format!("{name}.real"), format!("{name}.imag")]
            } else {
                vec![name]
            };
            for part in names {
                let (raw, next) = file.split_at_checked(len).ok_or(SIZE)?;
                out.add(part, shape.clone(), h.kind, h.width)?
                    .copy_from_slice(raw);
                out.parts.last_mut().unwrap().grid.big = h.big;
                file = next;
            }
            continue;
        }
        let (raw, next) = file.split_at_checked(len).ok_or(SIZE)?;
        file = next;
        let at = |r, c| {
            let i = (c * h.rows + r) * h.width;
            Scale::PLAIN
                .number(h.kind, h.big, &raw[i..i + h.width])
                .unwrap()
                .real()
        };
        if h.class == 1 {
            if len == 0 {
                out.add(name, shape, Type::Text, 8)?;
            } else {
                let rows = (0..h.rows).map(|r| {
                    Some(
                        (0..h.cols)
                            .map(|c| char::from(at(r, c) as u8))
                            .collect::<String>(),
                    )
                });
                out.strings(name, vec![h.rows as u64], rows)?;
            }
        } else {
            // Sparse triplets are one-based. The final row gives the shape.
            let last = h.rows - 1;
            let dimension = |n: f64| {
                if n.fract() != 0. || n < 0. || n > i32::MAX as f64 {
                    Err(SIZE)
                } else {
                    Ok(n as usize)
                }
            };
            let rows = dimension(at(last, 0))?;
            let cols = dimension(at(last, 1))?;
            for i in 0..last {
                if !(1..=rows).contains(&dimension(at(i, 0))?)
                    || !(1..=cols).contains(&dimension(at(i, 1))?)
                {
                    return Err(SIZE);
                }
            }
            for c in 2..h.cols {
                let part = if h.cols == 3 {
                    name.clone()
                } else if c == 2 {
                    format!("{name}.real")
                } else {
                    format!("{name}.imag")
                };
                let values =
                    (0..last).map(|i| (at(i, 0) as usize - 1, at(i, 1) as usize - 1, at(i, c)));
                sparse(out, part, rows, cols, false, values)?;
            }
        }
    }
    Ok(())
}
