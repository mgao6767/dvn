//! MAT-files. Variables use MATLAB's indices, with the first axis varying
//! fastest. Flatten cells and fields by name so adding a field does not
//! move every following comparison.
use super::{Answer, BAD, Contents, Format, LARGE, MANY, SIZE, Type};
use matio_rs::pure::{Data, MatFile, Value};

mod check;
mod level4;
pub(super) mod pages;
mod stored;
pub(in crate::table::array) use pages::Pages;
pub(super) use stored::chars;

pub(in crate::table::array) fn starts(head: &[u8]) -> bool {
    matches!(
        head.get(124..128),
        Some(b"\0\x01IM" | b"\x01\0MI" | b"\0\x02IM" | b"\x02\0MI")
    ) || level4::header(head).is_some()
}

pub(super) fn read(file: Vec<u8>, out: &mut Contents) -> Answer<Format> {
    if level4::header(&file).is_some() {
        level4::read(&file, out)?;
    } else {
        let file = check::file(file, out.room)?;
        let mat = MatFile::from_bytes(&file).map_err(|_| BAD)?;
        let mut pending = Vec::new();
        for (name, value) in mat.iter() {
            variable(out, name.to_owned(), value, 0, &mut pending)?;
        }
        if !pending.is_empty() {
            drop(mat);
            stored::read(&file, pending, out)?;
        }
    }
    for part in &mut out.parts {
        part.grid.first = true;
    }
    Ok(Format::Mat)
}

fn variable(
    out: &mut Contents,
    name: String,
    v: &Value,
    depth: usize,
    pending: &mut Vec<String>,
) -> Answer<()> {
    if depth > 32 || name.len() > 4096 || v.dims().len() > 64 {
        return Err(MANY);
    }
    let shape: Vec<_> = v.dims().iter().map(|&n| n as u64).collect();
    let count = v
        .dims()
        .iter()
        .try_fold(1usize, |n, d| n.checked_mul(*d))
        .ok_or(SIZE)?;
    let mut nested =
        |out: &mut Contents, path, child| variable(out, path, child, depth + 1, pending);
    match v {
        Value::Numeric(a) => {
            if let Some(im) = a.imag() {
                numeric(out, format!("{name}.real"), shape.clone(), a.real(), false)?;
                numeric(out, format!("{name}.imag"), shape, im, false)?;
            } else {
                numeric(out, name, shape, a.real(), a.is_logical())?;
            }
        }
        Value::Char(a) => {
            if count == 0 {
                out.add(name, shape, Type::Text, 8)?;
            } else if shape.len() == 2 {
                if shape[0] > (out.room / 32) as u64 {
                    return Err(LARGE);
                }
                let rows = a.rows().map_err(|_| SIZE)?;
                out.strings(name, vec![shape[0]], rows.into_iter().map(Some))?;
            } else {
                out.strings(name, shape, a.chars().iter().map(|c| Some(c.to_string())))?;
            }
        }
        Value::String(a) => out.strings(name, shape, a.strings().iter().map(Option::as_ref))?,
        Value::DateTime(a) => {
            doubles(out, format!("{name}.millis"), shape.clone(), a.millis())?;
            if let Some(rest) = a.fraction() {
                doubles(out, format!("{name}.fraction"), shape, rest)?;
            }
            if !a.time_zone().is_empty() {
                out.strings(format!("{name}.TimeZone"), vec![], [Some(a.time_zone())])?;
            }
        }
        Value::Table(a) => {
            for (field, child) in a.names().iter().zip(a.columns()) {
                nested(out, format!("{name}.{field}"), child)?;
            }
            if !a.row_names().is_empty() {
                out.strings(
                    format!("{name}.Properties.RowNames"),
                    vec![a.nrows() as u64],
                    a.row_names().iter().map(Some),
                )?;
            }
            if a.columns().is_empty() {
                out.add(name, shape, Type::Text, 8)?;
            }
        }
        Value::Cell(a) => {
            if count == 0 {
                out.add(name, shape, Type::Text, 8)?;
                return Ok(());
            }
            for (i, child) in a.cells().iter().enumerate() {
                nested(out, format!("{name}{{{}}}", index(i, v.dims())), child)?;
            }
        }
        Value::Struct(a) => {
            if count == 0 || a.fields().is_empty() {
                out.add(name, vec![0], Type::Text, 8)?;
            } else {
                for i in 0..count {
                    let path = if count == 1 {
                        name.clone()
                    } else {
                        format!("{name}({})", index(i, v.dims()))
                    };
                    for field in a.fields() {
                        nested(out, format!("{path}.{field}"), a.get(i, field).ok_or(BAD)?)?;
                    }
                }
            }
        }
        Value::Sparse(a) => {
            let part = |out: &mut Contents, name, data: &[f64]| {
                let values = a.col_ptrs().windows(2).enumerate().flat_map(|(col, p)| {
                    (p[0]..p[1]).map(move |i| (a.row_indices()[i], col, data[i]))
                });
                sparse(out, name, a.nrows(), a.ncols(), a.is_logical(), values)
            };
            if let Some(im) = a.imag() {
                part(out, format!("{name}.real"), a.real())?;
                part(out, format!("{name}.imag"), im)?;
            } else {
                part(out, name, a.real())?;
            }
        }
        Value::Unsupported { .. } => {
            if pending.len() >= 4096 {
                return Err(MANY);
            }
            pending.push(name);
        }
    }
    Ok(())
}

fn index(mut i: usize, dims: &[usize]) -> String {
    dims.iter()
        .map(|n| {
            let axis = i % n + 1;
            i /= n;
            axis.to_string()
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn numeric(
    out: &mut Contents,
    name: String,
    shape: Vec<u64>,
    data: &Data,
    logical: bool,
) -> Answer<()> {
    macro_rules! take {
        ($kind:ident, $v:ident) => {{
            fn width<T>(_: &[T]) -> usize {
                size_of::<T>()
            }
            let n = width($v);
            let kind = if logical { Type::Bool } else { Type::$kind };
            let into = out.add(name, shape, kind, n)?;
            if into.len() / n != $v.len() {
                return Err(SIZE);
            }
            for (dst, value) in into.chunks_exact_mut(n).zip($v) {
                dst.copy_from_slice(&value.to_ne_bytes());
            }
        }};
    }
    match data {
        Data::Double(v) => take!(Float, v),
        Data::Single(v) => take!(Float, v),
        Data::Int8(v) => take!(Signed, v),
        Data::Int16(v) => take!(Signed, v),
        Data::Int32(v) => take!(Signed, v),
        Data::Int64(v) => take!(Signed, v),
        Data::UInt8(v) => take!(Unsigned, v),
        Data::UInt16(v) => take!(Unsigned, v),
        Data::UInt32(v) => take!(Unsigned, v),
        Data::UInt64(v) => take!(Unsigned, v),
    }
    Ok(())
}

fn doubles(out: &mut Contents, name: String, shape: Vec<u64>, data: &[f64]) -> Answer<()> {
    let into = out.add(name, shape, Type::Float, 8)?;
    if into.len() / 8 != data.len() {
        return Err(SIZE);
    }
    for (dst, v) in into.as_chunks_mut::<8>().0.iter_mut().zip(data) {
        dst.copy_from_slice(&v.to_ne_bytes());
    }
    Ok(())
}

fn sparse(
    out: &mut Contents,
    name: String,
    rows: usize,
    cols: usize,
    logical: bool,
    values: impl Iterator<Item = (usize, usize, f64)>,
) -> Answer<()> {
    let shape = vec![rows as u64, cols as u64];
    let (kind, width) = if logical {
        (Type::Bool, 1)
    } else {
        (Type::Float, 8)
    };
    let mut entries = Vec::new();
    for (row, col, value) in values {
        if row >= rows || col >= cols {
            return Err(SIZE);
        }
        if entries.len() >= (out.room - out.bytes.len()) / (8 + width) {
            return Err(LARGE);
        }
        let index = (col as u64)
            .checked_mul(rows as u64)
            .and_then(|n| n.checked_add(row as u64))
            .ok_or(SIZE)?;
        entries.push((index, value));
    }
    entries.sort_unstable_by_key(|e| e.0);
    if entries.windows(2).any(|w| w[0].0 == w[1].0) {
        return Err(BAD);
    }
    let count = entries.len();
    let into = out.add(name, vec![count as u64], kind, width + 8)?;
    let (keys, values) = into.split_at_mut(count * 8);
    for ((key, dst), (index, value)) in keys
        .as_chunks_mut::<8>()
        .0
        .iter_mut()
        .zip(values.chunks_exact_mut(width))
        .zip(entries)
    {
        *key = index.to_le_bytes();
        if logical {
            dst[0] = (value != 0.) as u8;
        } else {
            dst.copy_from_slice(&value.to_ne_bytes());
        }
    }
    let part = out.parts.last_mut().unwrap();
    part.sparse = Some(count);
    part.grid.bytes = width;
    part.grid.shape = shape;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use matio_rs::pure::{DateTime, Numeric, StringArray, Table, Version};

    #[test]
    fn class_properties_are_data_even_when_the_class_is_unknown() {
        for version in [Version::V7, Version::V73] {
            let mut file = MatFile::new()
                .version(version)
                .compression(matio_rs::pure::Compression::None);
            let values = DateTime::new(vec![1, 2], vec![5., 13.]).unwrap();
            file.insert("sample", Value::DateTime(values)).unwrap();
            let mut bytes = file.to_bytes().unwrap();
            // Change the saved class name while keeping the MCOS property layout.
            let at = bytes
                .windows(13)
                .position(|s| s == b"data\0datetime")
                .unwrap()
                + 5;
            bytes[at..at + 8].copy_from_slice(b"testdata");
            let mut out = Contents::new(16 << 20);
            read(bytes, &mut out).unwrap();
            assert_eq!(out.skipped, 0, "{version:?}");
            let part = out.parts.iter().find(|p| p.name == "sample.data").unwrap();
            assert_eq!(part.grid.shape, [1, 2]);
            let at = part.offset as usize + 8;
            assert_eq!(&out.bytes[at..at + 8], &13f64.to_ne_bytes());
        }
    }

    #[test]
    fn matlab_tables_expose_their_columns_and_row_names() {
        for version in [Version::V7, Version::V73] {
            let mut file = MatFile::new().version(version);
            let labels =
                StringArray::new(vec![2, 1], vec![Some("green".to_owned()), None]).unwrap();
            let times = DateTime::new(vec![2, 1], vec![-1., 1.25])
                .unwrap()
                .with_time_zone("UTC");
            let counts = Numeric::new(vec![2, 1], vec![7u64, 9]).unwrap();
            let table = Table::new([
                ("label", Value::String(labels)),
                ("time", Value::DateTime(times)),
                ("n", Value::Numeric(counts)),
            ])
            .unwrap()
            .with_row_names(["first", "second"])
            .unwrap();
            file.insert("events", Value::Table(table)).unwrap();
            let mut out = Contents::new(16 << 20);
            read(file.to_bytes().unwrap(), &mut out).unwrap();
            assert_eq!(out.skipped, 0);
            for name in [
                "events.label",
                "events.time.millis",
                "events.n",
                "events.Properties.RowNames",
                "events.time.TimeZone",
            ] {
                assert!(
                    out.parts.iter().any(|p| p.name == name),
                    "{name} in {version:?}"
                );
            }
        }
    }
}
