//! A FITS table contributes one named array per column. Read the row
//! descriptors before following variable-length cells into the heap.
use super::{Answer, BAD, Contents, LARGE, SIZE, Scale, TYPE, Type, real, value};
use crate::table::layout::uint;
use fitsio_pure::{
    hdu::{Hdu, HduInfo},
    header::parse_header_blocks,
    image::ImageData,
    tiled::read_tiled_image,
};
use std::collections::BTreeMap;

type Cards<'a> = BTreeMap<&'a str, &'a str>;

fn number(cards: &Cards<'_>, key: &str) -> Answer<usize> {
    cards.get(key).ok_or(BAD)?.parse().map_err(|_| BAD)
}

fn cards(head: &[u8]) -> Answer<Cards<'_>> {
    let mut cards = Cards::new();
    for card in head.as_chunks::<80>().0 {
        if &card[..8] == b"END     " {
            break;
        }
        if &card[8..10] == b"= " {
            let key = std::str::from_utf8(&card[..8]).map_err(|_| BAD)?.trim_end();
            cards.insert(key, value(card)?);
        }
    }
    Ok(cards)
}

/// A random-groups primary HDU stores a parameter vector before every
/// image. Keep each parameter on its own scale, indexed by group.
pub(super) fn groups(
    out: &mut Contents,
    head: &[u8],
    raw: &[u8],
    mut grid: super::Grid,
    params: usize,
    count: usize,
) -> Answer<()> {
    let cards = cards(head)?;
    let width = grid.bytes;
    let block = grid.size().ok_or(SIZE)? as usize;
    let stride = block + params * width;
    if block == 0 || stride.checked_mul(count) != Some(raw.len()) {
        return Err(SIZE);
    }
    for i in 1..=params {
        let get = |key: &str| cards.get(format!("{key}{i}").as_str()).copied();
        let name = get("PTYPE").unwrap_or("parameter");
        let scale = Scale::new(
            real(get("PSCAL").unwrap_or("1"))?,
            real(get("PZERO").unwrap_or("0"))?,
        )?;
        let into = out.add(
            format!("PRIMARY.{name}[{i}]"),
            vec![count as u64],
            grid.kind,
            width,
        )?;
        for (src, dst) in raw.chunks_exact(stride).zip(into.chunks_exact_mut(width)) {
            dst.copy_from_slice(&src[(i - 1) * width..i * width]);
        }
        let param = &mut out.parts.last_mut().unwrap().grid;
        param.big = true;
        param.scale = scale;
    }
    grid.shape.push(count as u64);
    let into = out.add("PRIMARY.data".into(), grid.shape.clone(), grid.kind, width)?;
    for (src, dst) in raw.chunks_exact(stride).zip(into.chunks_exact_mut(block)) {
        dst.copy_from_slice(&src[params * width..]);
    }
    let image = out.parts.last_mut().unwrap();
    image.grid = grid;
    image.header = head.to_vec();
    Ok(())
}

pub(super) fn read(out: &mut Contents, head: &[u8], raw: &[u8], name: &str) -> Answer<()> {
    let cards = cards(head)?;
    let width = number(&cards, "NAXIS1")?;
    let rows = number(&cards, "NAXIS2")?;
    let fields = number(&cards, "TFIELDS")?;
    if width == 0 || fields > 999 || fields == 0 || width.checked_mul(rows).ok_or(SIZE)? > raw.len()
    {
        return Err(SIZE);
    }
    if cards.get("ZIMAGE") == Some(&"T") {
        return tiles(out, head, raw, name, &cards);
    }
    let ascii = cards.get("XTENSION") == Some(&"TABLE");
    let (body, _) = raw.split_at(width * rows);
    let at = if cards.contains_key("THEAP") {
        number(&cards, "THEAP")?
    } else {
        body.len()
    };
    if at < body.len() {
        return Err(SIZE);
    }
    let heap = raw.get(at..).ok_or(SIZE)?;
    let mut start = 0usize;
    for i in 1..=fields {
        let get = |key: &str| cards.get(format!("{key}{i}").as_str()).copied();
        let column = get("TTYPE")
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| i.to_string());
        let path = format!("{name}.{column}");
        let fmt = get("TFORM").ok_or(BAD)?;
        let factor = get("TSCAL").map(real).transpose()?.unwrap_or(1.);
        let zero = get("TZERO").unwrap_or("0");
        let mut scale = Scale::new(factor, real(zero)?)?;
        let null = get("TNULL");
        if ascii {
            let start = number(&cards, &format!("TBCOL{i}"))?
                .checked_sub(1)
                .ok_or(SIZE)?;
            let kind = fmt.as_bytes().first().ok_or(BAD)?;
            let n = fmt[1..]
                .split('.')
                .next()
                .ok_or(BAD)?
                .parse::<usize>()
                .map_err(|_| BAD)?;
            let end = start.checked_add(n).filter(|&j| j <= width).ok_or(SIZE)?;
            let fields = body
                .chunks_exact(width)
                .map(|r| std::str::from_utf8(&r[start..end]).map_err(|_| BAD));
            if *kind == b'A' {
                if rows > out.room / 32 {
                    return Err(LARGE);
                }
                let values = fields
                    .map(|f| f.map(|v| (Some(v.trim_end()) != null).then_some(v)))
                    .collect::<Answer<Vec<_>>>()?;
                out.strings(path, vec![rows as u64], values)?;
            } else {
                let int = *kind == b'I';
                let into = out.add(
                    path,
                    vec![rows as u64],
                    if int { Type::Signed } else { Type::Float },
                    8,
                )?;
                for (field, dst) in fields.zip(into.as_chunks_mut::<8>().0) {
                    let field = field?.trim();
                    let missing = Some(field) == null || field.is_empty();
                    if int {
                        let v = if missing {
                            scale.blank = Some(i64::MIN.into());
                            i64::MIN
                        } else {
                            field.parse().map_err(|_| BAD)?
                        };
                        *dst = v.to_ne_bytes();
                    } else {
                        let v = if missing {
                            scale.blank = Some(i128::MAX);
                            f64::NAN
                        } else {
                            real(field)?
                        };
                        *dst = v.to_ne_bytes();
                    }
                }
                out.parts.last_mut().unwrap().grid.scale = scale;
            }
            continue;
        }
        let at = fmt.find(|c: char| !c.is_ascii_digit()).ok_or(BAD)?;
        let repeat = if at == 0 {
            1
        } else {
            fmt[..at].parse().map_err(|_| BAD)?
        };
        let mut code = fmt.as_bytes()[at];
        let descriptor = match code {
            b'P' => 4,
            b'Q' => 8,
            _ => 0,
        };
        if descriptor > 0 {
            code = *fmt.as_bytes().get(at + 1).ok_or(BAD)?;
        }
        let field = Field::new(code, scale, zero, null)?;
        let n = if descriptor == 0 {
            field.size(repeat)?
        } else if repeat == 1 {
            descriptor * 2
        } else {
            return Err(TYPE);
        };
        let end = start.checked_add(n).filter(|&j| j <= width).ok_or(SIZE)?;
        let cells = body.chunks_exact(width).map(|r| &r[start..end]);
        if descriptor == 0 {
            if n > 0 {
                field.read(out, path, rows, repeat, cells, None)?;
            }
        } else {
            for (j, p) in cells.enumerate() {
                let count =
                    usize::try_from(uint(true, p, 0, descriptor).ok_or(SIZE)?).map_err(|_| SIZE)?;
                let offset = usize::try_from(uint(true, p, descriptor, descriptor).ok_or(SIZE)?)
                    .map_err(|_| SIZE)?;
                let stop = offset.checked_add(field.size(count)?).ok_or(SIZE)?;
                let bytes = heap.get(offset..stop).ok_or(SIZE)?;
                field.read(
                    out,
                    format!("{path}[{}]", j + 1),
                    1,
                    count,
                    std::iter::once(bytes),
                    Some(count),
                )?;
            }
        }
        start = end;
    }
    if !ascii && start != width {
        return Err(SIZE);
    }
    Ok(())
}

struct Field {
    code: u8,
    kind: Type,
    width: usize,
    scale: Scale,
    complex: bool,
}

impl Field {
    fn new(code: u8, mut scale: Scale, zero: &str, null: Option<&str>) -> Answer<Self> {
        let (kind, width) = match code {
            b'L' | b'X' => (Type::Bool, 1),
            b'B' => (Type::Unsigned, 1),
            b'I' => (Type::Signed, 2),
            b'J' => (Type::Signed, 4),
            b'K' => (Type::Signed, 8),
            b'E' | b'C' => (Type::Float, 4),
            b'D' | b'M' => (Type::Float, 8),
            b'A' => (Type::Text, 1),
            _ => return Err(TYPE),
        };
        if kind == Type::Signed
            && scale.factor == 1.
            && zero.parse::<u64>().ok() == Some(1u64 << (width * 8 - 1))
        {
            scale = Scale {
                biased: true,
                ..Scale::PLAIN
            };
        }
        scale.blank = null.map(|n| n.parse().map_err(|_| BAD)).transpose()?;
        Ok(Self {
            code,
            kind,
            width,
            scale,
            complex: matches!(code, b'C' | b'M'),
        })
    }
    fn size(&self, n: usize) -> Answer<usize> {
        if self.code == b'X' {
            return Ok(n.div_ceil(8));
        }
        n.checked_mul(self.width * if self.complex { 2 } else { 1 })
            .ok_or(SIZE)
    }
    fn read<'a>(
        &self,
        out: &mut Contents,
        name: String,
        rows: usize,
        repeat: usize,
        cells: impl Iterator<Item = &'a [u8]> + Clone,
        variable: Option<usize>,
    ) -> Answer<()> {
        let mut shape = vec![rows as u64];
        if self.kind == Type::Text {
            if rows > out.room / 32 {
                return Err(LARGE);
            }
            let text = cells
                .map(|b| {
                    std::str::from_utf8(b)
                        .map(|s| Some(s.trim_end_matches([' ', '\0'])))
                        .map_err(|_| BAD)
                })
                .collect::<Answer<Vec<_>>>()?;
            return out.strings(name, shape, text);
        }
        if let Some(n) = variable {
            shape[0] = n as u64
        } else if repeat != 1 {
            shape.push(repeat as u64)
        }
        let names = if self.complex {
            vec![format!("{name}.real"), format!("{name}.imag")]
        } else {
            vec![name]
        };
        let stride = self.width * names.len();
        for (i, name) in names.into_iter().enumerate() {
            let into = out.add(name, shape.clone(), self.kind, self.width)?;
            let mut scale = self.scale.clone();
            if i == 1 {
                scale.offset = 0.
            }
            if repeat > 0 {
                for (src, dst) in cells
                    .clone()
                    .zip(into.chunks_exact_mut(self.width * repeat))
                {
                    match self.code {
                        b'X' => {
                            for (bit, byte) in dst.iter_mut().enumerate() {
                                *byte = src[bit / 8] >> (7 - bit % 8) & 1;
                            }
                        }
                        b'L' => {
                            for (byte, &v) in dst.iter_mut().zip(src) {
                                *byte = match v {
                                    b'T' => 1,
                                    b'F' => 0,
                                    0 | b' ' => {
                                        scale.blank = Some(2);
                                        2
                                    }
                                    _ => return Err(BAD),
                                };
                            }
                        }
                        _ if self.complex => {
                            for (pair, v) in src
                                .chunks_exact(stride)
                                .zip(dst.chunks_exact_mut(self.width))
                            {
                                v.copy_from_slice(&pair[i * self.width..(i + 1) * self.width]);
                            }
                        }
                        _ => dst.copy_from_slice(src),
                    }
                }
            }
            let grid = &mut out.parts.last_mut().unwrap().grid;
            grid.big = true;
            grid.scale = scale;
        }
        Ok(())
    }
}

fn tiles(out: &mut Contents, head: &[u8], raw: &[u8], name: &str, cards: &Cards<'_>) -> Answer<()> {
    if number(cards, "ZNAXIS")? > 64 {
        return Err(SIZE);
    }
    let parsed = parse_header_blocks(head).map_err(|_| BAD)?;
    let hdu = Hdu::from_cards(parsed, 0, 0).map_err(|_| BAD)?;
    let HduInfo::CompressedImage {
        znaxes,
        zbitpix,
        ztile,
        ..
    } = &hdu.info
    else {
        return Err(BAD);
    };
    let width = match *zbitpix {
        8 => 1,
        16 => 2,
        32 | -32 => 4,
        64 | -64 => 8,
        _ => return Err(TYPE),
    };
    for axes in [znaxes, ztile] {
        if axes.contains(&0)
            || axes
                .iter()
                .try_fold(width, |n: usize, &d| n.checked_mul(d))
                .ok_or(SIZE)?
                > out.room
        {
            return Err(LARGE);
        }
    }
    let shape = znaxes.iter().map(|&n| n as u64).collect();
    macro_rules! take {
        ($kind:ident,$v:ident) => {{
            let into = out.add(name.into(), shape, Type::$kind, width)?;
            if $v.len() != into.len() / width {
                return Err(SIZE);
            }
            for (dst, v) in into.chunks_exact_mut(width).zip($v) {
                dst.copy_from_slice(&v.to_ne_bytes());
            }
        }};
    }
    match read_tiled_image(raw, &hdu).map_err(|_| "the compressed FITS image cannot be decoded")? {
        ImageData::U8(v) => take!(Unsigned, v),
        ImageData::I16(v) => take!(Signed, v),
        ImageData::I32(v) => take!(Signed, v),
        ImageData::I64(v) => take!(Signed, v),
        ImageData::F32(v) => take!(Float, v),
        ImageData::F64(v) => take!(Float, v),
    }
    let part = out.parts.last_mut().unwrap();
    part.grid.first = true;
    let factor = real(cards.get("BSCALE").unwrap_or(&"1"))?;
    let zero = cards.get("BZERO").copied().unwrap_or("0");
    let mut scale = Scale::new(factor, real(zero)?)?;
    if factor == 1.
        && part.grid.kind == Type::Signed
        && zero.parse::<u64>().ok() == Some(1u64 << (width * 8 - 1))
    {
        scale = Scale {
            biased: true,
            ..Scale::PLAIN
        };
    }
    scale.blank = cards
        .get("ZBLANK")
        .or(cards.get("BLANK"))
        .map(|s| s.parse().map_err(|_| BAD))
        .transpose()?;
    part.grid.scale = scale;
    part.header = head.to_vec();
    Ok(())
}
