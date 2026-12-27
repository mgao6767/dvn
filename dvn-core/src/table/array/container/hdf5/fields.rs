//! Decode fields from the raw record. Each field retains its own byte
//! order. Reference cells are compared by target path, never by address.
use super::{
    Answer, BAD, BTreeMap, Contents, Dataset, Datatype, LARGE, MANY, SIZE, StringSize, Type,
    numeric,
};
use crate::table::layout::uint;
use hdf5_reader::{
    datatype_api::dtype_element_size,
    messages::datatype::{ReferenceType, StringPadding, VarLenKind},
};

pub(super) struct Fields<'a> {
    pub dataset: &'a Dataset,
    pub objects: &'a BTreeMap<u64, String>,
    pub out: &'a mut Contents,
}

fn width(dtype: &Datatype) -> Answer<usize> {
    dtype_element_size(dtype)
        .map_err(|_| BAD)
        .and_then(|n| if n == 0 { Err(SIZE) } else { Ok(n) })
}

impl Fields<'_> {
    pub(super) fn read(
        &mut self,
        name: String,
        mut shape: Vec<u64>,
        dtype: &Datatype,
        raw: &[u8],
        depth: usize,
    ) -> Answer<()> {
        if depth > 16 || shape.len() > 64 || name.len() > 4096 {
            return Err(MANY);
        }
        let n = width(dtype)?;
        if shape.iter().try_fold(n as u64, |n, &d| n.checked_mul(d)) != Some(raw.len() as u64) {
            return Err(SIZE);
        }
        let out = &mut *self.out;
        if let Some((kind, n, big)) = numeric(dtype) {
            out.add(name, shape, kind, n)?.copy_from_slice(raw);
            out.parts.last_mut().unwrap().grid.big = big;
            return Ok(());
        }
        let chunks = raw.chunks_exact(n);
        match dtype {
            Datatype::Compound { fields, .. } => {
                let complex = fields.len() == 2
                    && fields[0].name == "r"
                    && fields[1].name == "i"
                    && fields[0].datatype == fields[1].datatype;
                for field in fields {
                    let field_name = if complex {
                        if field.name == "r" { "real" } else { "imag" }
                    } else {
                        &field.name
                    };
                    let start = field.byte_offset as usize;
                    let end = start
                        .checked_add(width(&field.datatype)?)
                        .filter(|&i| i <= n)
                        .ok_or(SIZE)?;
                    let bytes = chunks
                        .clone()
                        .flat_map(|record| record[start..end].iter().copied())
                        .collect::<Vec<_>>();
                    self.read(
                        format!("{name}.{field_name}"),
                        shape.clone(),
                        &field.datatype,
                        &bytes,
                        depth + 1,
                    )?;
                }
            }
            Datatype::Array { base, dims } => {
                shape.extend(dims);
                self.read(name, shape, base, raw, depth + 1)?;
            }
            Datatype::Enum { members, base } => {
                let values: BTreeMap<_, _> = members
                    .iter()
                    .map(|m| (m.value.as_slice(), m.name.as_str()))
                    .collect();
                if n == 1
                    && values.len() == 2
                    && values.get(&[0][..]) == Some(&"FALSE")
                    && values.get(&[1][..]) == Some(&"TRUE")
                    && raw.iter().all(|b| *b < 2)
                {
                    out.add(name, shape, Type::Bool, 1)?.copy_from_slice(raw);
                } else if chunks.clone().all(|v| values.contains_key(v)) {
                    out.strings(name, shape, chunks.map(|v| Some(values[v])))?;
                } else {
                    self.read(name, shape, base, raw, depth + 1)?;
                }
            }
            Datatype::String {
                size: StringSize::Fixed(_),
                padding,
                ..
            } => {
                let text = |s: &[u8]| {
                    let s = match padding {
                        StringPadding::NullTerminate => {
                            s.split(|&b| b == 0).next().unwrap_or_default()
                        }
                        _ => s,
                    };
                    std::str::from_utf8(s).ok().map(|s| match padding {
                        StringPadding::SpacePad => s.trim_end_matches(' ').to_string(),
                        _ => s.trim_end_matches('\0').to_string(),
                    })
                };
                if chunks.clone().all(|s| text(s).is_some()) {
                    out.strings(name, shape, chunks.map(text))?;
                } else {
                    hex(out, name, shape, chunks)?;
                }
            }
            Datatype::String { .. }
            | Datatype::VarLen {
                kind: VarLenKind::String,
                ..
            } => {
                let mut left = out.room;
                let values = chunks
                    .map(|r| {
                        let data = self
                            .dataset
                            .resolve_vlen_reference_bytes(r, 1)
                            .map_err(|_| BAD)?;
                        left = left.checked_sub(data.len() + 32).ok_or(LARGE)?;
                        Ok(Some(String::from_utf8(data).map_err(|_| BAD)?))
                    })
                    .collect::<Answer<Vec<_>>>()?;
                out.strings(name, shape, values)?;
            }
            Datatype::VarLen {
                kind: VarLenKind::Sequence,
                base,
                ..
            } => {
                let size = width(base)?;
                if chunks.len() > 4096 {
                    return Err(MANY);
                }
                for (i, r) in chunks.enumerate() {
                    let data = self
                        .dataset
                        .resolve_vlen_reference_bytes(r, size)
                        .map_err(|_| BAD)?;
                    self.read(
                        format!("{name}[{}]", i + 1),
                        vec![(data.len() / size) as u64],
                        base,
                        &data,
                        depth + 1,
                    )?;
                }
            }
            Datatype::Reference {
                ref_type: ReferenceType::Object,
                ..
            } if n <= 8 => {
                let mut missing = false;
                out.strings(
                    name.clone(),
                    shape,
                    chunks.map(|s| {
                        let addr = uint(false, s, 0, n)?;
                        let value = self.objects.get(&addr);
                        missing |= addr != 0 && value.is_none();
                        value
                    }),
                )?;
                if missing {
                    out.skip(&name);
                }
            }
            Datatype::Opaque { .. } | Datatype::Bitfield { .. } => hex(out, name, shape, chunks)?,
            _ => out.skip(&name),
        }
        Ok(())
    }
}

fn hex<'a>(
    out: &mut Contents,
    name: String,
    shape: Vec<u64>,
    chunks: impl Iterator<Item = &'a [u8]>,
) -> Answer<()> {
    use std::fmt::Write;
    out.strings(
        name,
        shape,
        chunks.map(|bytes| {
            let mut s = String::from("0x");
            for byte in bytes {
                write!(s, "{byte:02x}").unwrap();
            }
            Some(s)
        }),
    )
}
