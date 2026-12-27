//! Passive fallback for classes that the MAT reader cannot interpret.
//! A MATLAB object reference points into the MCOS property table. Keep
//! property names and stored values, without constructing a class.
use super::super::hdf5;
use super::{Answer, BAD, Contents, Data, LARGE, MANY, MatFile, Type, Value, check, variable};
use crate::table::layout::uint;
use hdf5_reader::{Dataset, Hdf5File};
use std::collections::BTreeMap;

enum Cells {
    Matrix(MatFile),
    Hdf(Vec<Option<Dataset>>),
}

struct Store {
    references: BTreeMap<String, Vec<u8>>,
    cells: Cells,
    meta: Vec<u8>,
}

pub(super) fn read(file: &[u8], pending: Vec<String>, out: &mut Contents) -> Answer<()> {
    let store = match file.get(124..128) {
        Some(b"\0\x01IM") => matrix(file, out.room),
        Some(b"\0\x02IM") => hdf(file, out.room),
        _ => Err(BAD),
    };
    for name in pending {
        let before = (out.parts.len(), out.bytes.len());
        let result = store
            .as_ref()
            .map_err(|e| *e)
            .and_then(|s| s.properties(&name, out));
        match result {
            Ok(()) => (),
            Err(LARGE) => return Err(LARGE),
            Err(MANY) => return Err(MANY),
            Err(_) => {
                out.parts.truncate(before.0);
                out.bytes.truncate(before.1);
                out.skip(&name);
            }
        }
    }
    Ok(())
}

fn word(data: &[u8], at: usize) -> Answer<usize> {
    uint(false, data, at, 4).map(|n| n as usize).ok_or(BAD)
}

impl Store {
    fn properties(&self, name: &str, out: &mut Contents) -> Answer<()> {
        let reference = self.references.get(name).ok_or(BAD)?;
        if reference.len() != 24
            || word(reference, 0)? != 0xdd000000
            || word(reference, 4)? != 2
            || word(reference, 8)? != 1
            || word(reference, 12)? != 1
        {
            return Err(BAD);
        }
        let id = word(reference, 16)?;
        let region = |i: usize| -> Answer<&[u8]> {
            let start = word(&self.meta, 4 + 4 * i)?;
            let end = word(&self.meta, 8 + 4 * i)?;
            self.meta.get(start..end).ok_or(BAD)
        };
        let names = self.meta.get(40..word(&self.meta, 8)?).ok_or(BAD)?;
        let field = |id: usize| -> Answer<&str> {
            let bytes = names
                .split(|b| *b == 0)
                .nth(id.checked_sub(1).ok_or(BAD)?)
                .ok_or(BAD)?;
            if bytes.is_empty() || bytes.len() > 4096 {
                return Err(BAD);
            }
            str::from_utf8(bytes).map_err(|_| BAD)
        };
        let object = region(3)?.as_chunks::<24>().0.get(id).ok_or(BAD)?;
        let class = word(object, 0)?;
        if class != word(reference, 20)? {
            return Err(BAD);
        }
        let class_name = field(word(region(1)?, class * 16 + 4)?)?;
        let saved = word(object, 12)?;
        let (mut records, index) = if saved > 0 {
            (region(2)?, saved)
        } else {
            (region(4)?, word(object, 16)?)
        };
        for _ in 0..index {
            let width = (4 + 12 * word(records, 0)?).next_multiple_of(8);
            records = records.get(width..).ok_or(BAD)?;
        }
        let n = word(records, 0)?;
        if n == 0 || n > 4096 {
            return Err(BAD);
        }
        out.strings(format!("{name}.class"), vec![], [Some(class_name)])?;
        for i in 0..n {
            let at = 4 + i * 12;
            let key = field(word(records, at)?)?;
            let path = format!("{name}.{key}");
            let value = word(records, at + 8)?;
            match word(records, at + 4)? {
                0 => out.strings(path, vec![], [Some(field(value)?)])?,
                1 => self.cell(
                    value + 2,
                    path,
                    class_name == "function_handle_workspace" && key == "any",
                    out,
                )?,
                2 => out.add(path, vec![], Type::Bool, 1)?[0] = u8::from(value != 0),
                _ => return Err(BAD),
            }
        }
        Ok(())
    }

    fn cell(&self, at: usize, mut path: String, workspace: bool, out: &mut Contents) -> Answer<()> {
        match &self.cells {
            Cells::Matrix(mat) => {
                let Value::Cell(cells) = mat.get("M").ok_or(BAD)? else {
                    return Err(BAD);
                };
                let mut value = cells.cells().get(at).ok_or(BAD)?;
                if workspace
                    && let Value::Cell(pair) = value
                    && let [_, fields @ Value::Struct(_)] = pair.cells()
                {
                    value = fields;
                    path.truncate(path.len() - 4);
                }
                let mut pending = Vec::new();
                variable(out, path, value, 0, &mut pending)?;
                for missing in pending {
                    out.skip(&missing);
                }
            }
            Cells::Hdf(cells) => {
                let d = cells.get(at).and_then(Option::as_ref).ok_or(BAD)?;
                let (kind, width, _) = hdf5::numeric(d.dtype()).ok_or(BAD)?;
                let class = d
                    .attribute("MATLAB_class")
                    .and_then(|a| a.read_string())
                    .map_err(|_| BAD)?;
                let shape: Vec<_> = d.shape().iter().rev().copied().collect();
                if d.attribute("MATLAB_object_decode").is_ok()
                    || d.attribute("MATLAB_empty").is_ok()
                {
                    return Err(BAD);
                }
                if class == "char" {
                    chars(d, path, out)?;
                } else {
                    let kind = if class == "logical" { Type::Bool } else { kind };
                    d.read_native_bytes_into(out.add(path, shape, kind, width)?)
                        .map_err(|_| BAD)?;
                }
            }
        }
        Ok(())
    }
}

fn hdf(file: &[u8], room: usize) -> Answer<Store> {
    let f = Hdf5File::from_bytes_with_options(file, hdf5::options(room)).map_err(|_| BAD)?;
    let root = f.root_group().map_err(|_| BAD)?;
    let mut pending = vec![(String::new(), root)];
    let mut datasets = BTreeMap::new();
    let mut references = BTreeMap::new();
    let mut keys = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    while let Some((path, g)) = pending.pop() {
        if !seen.insert(g.address()) {
            continue;
        }
        if path.len() > 4096 {
            return Err(MANY);
        }
        let (groups, arrays) = g.members().map_err(|_| BAD)?;
        for child in groups {
            pending.push((format!("{path}{}.", child.name()), child));
        }
        for d in arrays {
            let name = format!("{path}{}", d.name());
            if name == "#subsystem#.MCOS" {
                let width = d.raw_element_size().map_err(|_| BAD)?;
                if !(1..=8).contains(&width) || d.raw_byte_len().map_err(|_| BAD)? / width > 16384 {
                    return Err(BAD);
                }
                for key in d.read_raw_bytes().map_err(|_| BAD)?.chunks_exact(width) {
                    keys.push(uint(false, key, 0, width).ok_or(BAD)?);
                }
            } else if d.attribute("MATLAB_object_decode").is_ok()
                && d.raw_byte_len().map_err(|_| BAD)? == 24
            {
                references.insert(name, d.read_raw_bytes().map_err(|_| BAD)?);
            }
            datasets.insert(d.address(), d);
        }
    }
    let meta = datasets
        .get(keys.first().ok_or(BAD)?)
        .ok_or(BAD)?
        .read_raw_bytes()
        .map_err(|_| BAD)?;
    let cells = Cells::Hdf(keys.iter().map(|k| datasets.get(k).cloned()).collect());
    Ok(Store {
        references,
        meta,
        cells,
    })
}

fn nth(mut data: &[u8], index: usize) -> Answer<&[u8]> {
    for _ in 0..index {
        check::element(&mut data, false)?;
    }
    Ok(check::element(&mut data, false)?.1)
}

// Follow the same paths as variable() for structs and cells.
fn collect(
    mut data: &[u8],
    path: String,
    refs: &mut BTreeMap<String, Vec<u8>>,
    depth: usize,
) -> Answer<()> {
    if data.is_empty() {
        return Ok(());
    }
    if depth > 24 || path.len() > 4096 {
        return Err(MANY);
    }
    let flags = check::element(&mut data, false)?.1;
    let class = word(flags, 0)? & 255;
    if class == 17 {
        let name = nth(data, 0)?;
        if nth(data, 1)? == b"MCOS" {
            let path = if path.is_empty() {
                str::from_utf8(name).map_err(|_| BAD)?.to_owned()
            } else {
                path
            };
            refs.insert(path, nth(nth(data, 3)?, 3)?.to_vec());
        }
        return Ok(());
    }
    if !matches!(class, 1 | 2) {
        return Ok(());
    }
    let dims = check::element(&mut data, false)?.1;
    let dims = dims
        .as_chunks::<4>()
        .0
        .iter()
        .map(|v| u32::from_le_bytes(*v) as usize)
        .collect::<Vec<_>>();
    let count = dims
        .iter()
        .try_fold(1usize, |n, d| n.checked_mul(*d))
        .ok_or(BAD)?;
    let name = check::element(&mut data, false)?.1;
    let path = if path.is_empty() {
        str::from_utf8(name).map_err(|_| BAD)?.to_owned()
    } else {
        path
    };
    if count > 16384 {
        return Err(MANY);
    }
    if class == 1 {
        for i in 0..count {
            let child = check::element(&mut data, false)?.1;
            collect(
                child,
                format!("{path}{{{}}}", super::index(i, &dims)),
                refs,
                depth + 1,
            )?;
        }
    } else {
        let len = word(check::element(&mut data, false)?.1, 0)?;
        if len == 0 {
            return Err(BAD);
        }
        let keys = check::element(&mut data, false)?.1;
        for i in 0..count {
            let parent = if count > 1 {
                format!("{path}({})", super::index(i, &dims))
            } else {
                path.clone()
            };
            for key in keys.chunks_exact(len) {
                let key = str::from_utf8(key).map_err(|_| BAD)?.trim_end_matches('\0');
                let child = check::element(&mut data, false)?.1;
                collect(child, format!("{parent}.{key}"), refs, depth + 1)?;
            }
        }
    }
    Ok(())
}

fn matrix(file: &[u8], room: usize) -> Answer<Store> {
    let offset = uint(false, file, 116, 8).ok_or(BAD)? as usize;
    let mut data = file.get(128..offset).ok_or(BAD)?;
    let mut references = BTreeMap::new();
    while !data.is_empty() {
        collect(
            check::element(&mut data, false)?.1,
            String::new(),
            &mut references,
            0,
        )?;
    }
    // The subsystem is itself a short MAT stream. Give its FileWrapper
    // cell a name and run it through the same bounded matrix reader.
    let stream = nth(nth(&file[offset..], 0)?, 3)?;
    let root = nth(stream.get(8..).ok_or(BAD)?, 0)?;
    let wrapper = nth(root, 5)?;
    if nth(wrapper, 3)? != b"FileWrapper__" {
        return Err(BAD);
    }
    let cell = nth(wrapper, 4)?;
    if cell.get(32..40) != Some(&[1, 0, 0, 0, 0, 0, 0, 0]) {
        return Err(BAD);
    }
    let mut raw = file[..128].to_vec();
    raw[116..124].fill(0);
    raw.extend(14u32.to_le_bytes());
    raw.extend((cell.len() as u32).to_le_bytes());
    raw.extend(cell);
    raw[168..176].copy_from_slice(b"\x01\0\x01\0M\0\0\0");
    let mat = MatFile::from_bytes(&check::file(raw, room)?).map_err(|_| BAD)?;
    let Value::Cell(cells) = mat.get("M").ok_or(BAD)? else {
        return Err(BAD);
    };
    let Some(Value::Numeric(a)) = cells.cells().first() else {
        return Err(BAD);
    };
    let Data::UInt8(meta) = a.real() else {
        return Err(BAD);
    };
    Ok(Store {
        references,
        meta: meta.clone(),
        cells: Cells::Matrix(mat),
    })
}

pub(in crate::table::array::container) fn chars(
    d: &Dataset,
    path: String,
    out: &mut Contents,
) -> Answer<()> {
    let [cols, rows] = d.shape() else {
        return Err(BAD);
    };
    let (_, width, big) = hdf5::numeric(d.dtype()).ok_or(BAD)?;
    if !matches!(width, 1 | 2 | 4) || *rows > (out.room / 32) as u64 {
        return Err(BAD);
    }
    let bytes = d.read_raw_bytes().map_err(|_| BAD)?;
    let mut text = Vec::new();
    for row in 0..*rows {
        let mut units = Vec::new();
        for col in 0..*cols {
            let unit = uint(big, &bytes, (col * rows + row) as usize * width, width).ok_or(BAD)?;
            if width == 4 {
                let ch = char::from_u32(unit as u32).ok_or(BAD)?;
                units.extend_from_slice(ch.encode_utf16(&mut [0; 2]));
            } else {
                units.push(unit as u16);
            }
        }
        text.push(Some(String::from_utf16(&units).map_err(|_| BAD)?));
    }
    out.strings(path, vec![*rows], text)
}
