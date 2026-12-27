//! Structured dtypes are lists of (name, dtype, optional shape). The
//! empty name that NumPy inserts for alignment still occupies bytes.
use super::{Answer, BAD, Contents, LARGE, SIZE, TYPE, quoted, scalar, uint};
use crate::table::{array::Packing, layout::date};

pub(super) enum Dtype {
    Scalar(String),
    Record(Vec<Field>),
}
pub(super) struct Field {
    name: String,
    dtype: Dtype,
    dims: Vec<u64>,
}

fn eat(text: &mut &str, ch: char) -> Answer<()> {
    *text = text.strip_prefix(ch).ok_or(BAD)?.trim_start();
    Ok(())
}

pub(super) fn parse(text: &mut &str, depth: usize) -> Answer<Dtype> {
    if depth > 16 {
        return Err(BAD);
    }
    if !text.starts_with('[') {
        return Ok(Dtype::Scalar(quoted(text)?.to_owned()));
    }
    eat(text, '[')?;
    let mut fields = Vec::new();
    while !text.starts_with(']') {
        if fields.len() >= 4096 {
            return Err(LARGE);
        }
        eat(text, '(')?;
        let name = if text.starts_with('(') {
            eat(text, '(')?;
            quoted(text)?;
            eat(text, ',')?;
            let name = quoted(text)?;
            eat(text, ')')?;
            name
        } else {
            quoted(text)?
        };
        eat(text, ',')?;
        let dtype = parse(text, depth + 1)?;
        let mut dims = Vec::new();
        if text.starts_with(',') {
            eat(text, ',')?;
            eat(text, '(')?;
            let (axes, tail) = text.split_once(')').ok_or(BAD)?;
            for n in axes.split_terminator(',') {
                if dims.len() >= 64 {
                    return Err(BAD);
                }
                dims.push(n.trim().parse().map_err(|_| BAD)?);
            }
            *text = tail.trim_start();
        }
        fields.push(Field {
            name: name.into(),
            dtype,
            dims,
        });
        eat(text, ')')?;
        if !text.starts_with(']') {
            eat(text, ',')?;
        }
    }
    eat(text, ']')?;
    Ok(Dtype::Record(fields))
}

impl Field {
    fn width(&self) -> Answer<usize> {
        self.dims
            .iter()
            .try_fold(self.dtype.width()?, |n, &d| {
                n.checked_mul(usize::try_from(d).ok()?)
            })
            .ok_or(SIZE)
    }
}

impl Dtype {
    pub(super) fn width(&self) -> Answer<usize> {
        match self {
            Self::Record(fields) => fields
                .iter()
                .try_fold(0usize, |n, f| n.checked_add(f.width()?).ok_or(SIZE)),
            Self::Scalar(s) => {
                let [b'<' | b'>' | b'|', code, ..] = s.as_bytes() else {
                    return Err(TYPE);
                };
                if *code == b'O' {
                    return Err(TYPE);
                }
                let n = s[2..]
                    .split('[')
                    .next()
                    .ok_or(TYPE)?
                    .parse::<usize>()
                    .map_err(|_| TYPE)?;
                n.checked_mul(if *code == b'U' { 4 } else { 1 }).ok_or(SIZE)
            }
        }
    }

    pub(super) fn read(
        &self,
        out: &mut Contents,
        name: &str,
        shape: Vec<u64>,
        raw: &[u8],
    ) -> Answer<()> {
        let width = self.width()?;
        let field = |key: &str| {
            if name.is_empty() {
                key.to_owned()
            } else {
                format!("{name}.{key}")
            }
        };
        if width == 0 || name.len() > 4096 || shape.len() > 64 {
            return Err(TYPE);
        }
        let Self::Scalar(code) = self else {
            let Self::Record(fields) = self else {
                unreachable!()
            };
            let mut offset = 0;
            for f in fields {
                let end = offset + f.width()?;
                if !f.name.is_empty() {
                    let mut dims = shape.clone();
                    dims.extend(&f.dims);
                    let data = raw
                        .chunks_exact(width)
                        .flat_map(|r| r[offset..end].iter().copied())
                        .collect::<Vec<_>>();
                    f.dtype.read(out, &field(&f.name), dims, &data)?;
                }
                offset = end;
            }
            return Ok(());
        };
        if let Ok(grid) = scalar(code, shape.clone(), false) {
            if let Packing::Components(names) = grid.packing {
                for (i, component) in names.iter().enumerate() {
                    let n = grid.bytes;
                    let into = out.add(field(component), shape.clone(), grid.kind, n)?;
                    for (dst, src) in into.chunks_exact_mut(n).zip(raw.chunks_exact(width)) {
                        dst.copy_from_slice(&src[i * n..(i + 1) * n]);
                    }
                    out.parts.last_mut().unwrap().grid.big = grid.big;
                }
            } else {
                out.add(name.into(), shape, grid.kind, width)?
                    .copy_from_slice(raw);
                out.parts.last_mut().unwrap().grid.big = grid.big;
            }
            return Ok(());
        }
        let big = code.starts_with('>');
        let kind = code.as_bytes()[1];
        let name = if name.is_empty() { "value" } else { name };
        let values = raw.chunks_exact(width);
        if values.len() > out.room / 32 {
            return Err(LARGE);
        }
        let binary = kind == b'S' && values.clone().any(|s| str::from_utf8(s).is_err());
        let mut room = out.room - out.bytes.len();
        let strings = values
            .map(|s| match kind {
                b'S' => {
                    let n = s.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
                    let value = match str::from_utf8(&s[..n]) {
                        Ok(v) if binary => format!("\0{v}"),
                        Ok(v) => v.to_owned(),
                        Err(_) => format!("\x01{}", hex(&s[..n])),
                    };
                    room = room.checked_sub(value.len()).ok_or(LARGE)?;
                    Ok(Some(value))
                }
                b'U' => {
                    let mut text = String::new();
                    for c in s.as_chunks::<4>().0 {
                        text.push(
                            char::from_u32(uint(big, c, 0, 4).ok_or(SIZE)? as u32).ok_or(BAD)?,
                        );
                    }
                    Ok(Some(text.trim_end_matches('\0').to_owned()))
                }
                b'M' | b'm' if width == 8 => {
                    let n = uint(big, s, 0, 8).ok_or(SIZE)? as i64;
                    let unit = code
                        .split_once('[')
                        .and_then(|(_, v)| v.strip_suffix(']'))
                        .unwrap_or("");
                    Ok((n != i64::MIN).then(|| time(n, unit, kind == b'M')))
                }
                b'V' => Ok(Some(hex(s))),
                _ => Err(TYPE),
            })
            .collect::<Answer<Vec<_>>>()?;
        out.strings(name.into(), shape, strings)?;
        if binary {
            out.parts.last_mut().unwrap().grid.kind = super::Type::Object;
        }
        Ok(())
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::from("0x");
    for byte in bytes {
        write!(text, "{byte:02x}").unwrap();
    }
    text
}

// Keep subsecond ticks integral. Negative times use the previous day.
fn time(n: i64, unit: &str, instant: bool) -> String {
    let raw = || format!("{n} {unit}");
    if !instant {
        return raw();
    }
    let n = i128::from(n);
    let (seconds, frac) = match unit {
        "Y" => return (1970 + n).to_string(),
        "M" => return format!("{}-{:02}", 1970 + n.div_euclid(12), 1 + n.rem_euclid(12)),
        "W" => (n * 604800, String::new()),
        "D" => (n * 86400, String::new()),
        "h" => (n * 3600, String::new()),
        "m" => (n * 60, String::new()),
        "s" => (n, String::new()),
        "ms" | "us" | "ns" | "ps" | "fs" | "as" => {
            let digits = match unit {
                "ms" => 3,
                "us" => 6,
                "ns" => 9,
                "ps" => 12,
                "fs" => 15,
                _ => 18,
            };
            let div = 10i128.pow(digits as u32);
            (
                n.div_euclid(div),
                format!(".{:0digits$}", n.rem_euclid(div)),
            )
        }
        _ => return raw(),
    };
    let Some(day) = date(seconds.div_euclid(86400) as f64 + 3653.) else {
        return raw();
    };
    if matches!(unit, "D" | "W") {
        return day;
    }
    let s = seconds.rem_euclid(86400);
    format!(
        "{day}T{:02}:{:02}:{:02}{frac}",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}
