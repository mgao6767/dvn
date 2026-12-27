//! NetCDF-4 uses an HDF5 container. Its dimension-only datasets are
//! bookkeeping, not measurements.
use super::{Answer, BAD, Contents, Format, Grid, LARGE, MANY, SIZE, Scale, Type, netcdf};
use hdf5_reader::{
    ByteOrder, Dataset, Datatype, Hdf5File, OpenOptions, messages::datatype::StringSize,
};
use std::collections::{BTreeMap, BTreeSet};

mod fields;
mod filters;
pub(in crate::table::array) mod pages;

pub(super) fn options(room: usize) -> OpenOptions {
    OpenOptions::default()
        .with_filter_registry(filters::registry(room / 2))
        .with_chunk_cache_bytes(room / 8)
        .with_max_chunk_bytes(room / 2)
        .with_max_read_bytes(room)
        .with_max_object_header_bytes(room.min(8 << 20))
}

pub(super) fn read(file: Vec<u8>, out: &mut Contents) -> Answer<Format> {
    let options = options(out.room);
    let file = Hdf5File::from_vec_with_options(file, options).map_err(|_| BAD)?;
    datasets(file, out, false, None)
}

fn datasets(
    file: Hdf5File,
    out: &mut Contents,
    mat: bool,
    mut pages: Option<&mut pages::Index>,
) -> Answer<Format> {
    let root = file.root_group().map_err(|_| BAD)?;
    let nc = root
        .raw_attributes()
        .map_err(|_| BAD)?
        .iter()
        .any(|a| a.name() == "_NCProperties");
    let mut pending = vec![(String::new(), root)];
    let mut seen = BTreeSet::new();
    let mut objects = BTreeMap::new();
    let mut arrays = Vec::new();
    while let Some((path, group)) = pending.pop() {
        objects.insert(group.address(), format!("/{path}"));
        if !seen.insert(group.address()) {
            continue;
        }
        if seen.len() > 4096 || path.len() > 4096 {
            return Err(MANY);
        }
        let (groups, datasets) = group.members().map_err(|_| BAD)?;
        if groups.len() + pending.len() > 4096 || datasets.len() > 4096 {
            return Err(MANY);
        }
        for child in groups {
            if mat {
                if !child.name().starts_with('#') {
                    out.skip(child.name());
                }
                continue;
            }
            pending.push((format!("{path}{}/", child.name()), child))
        }
        for dataset in datasets {
            if mat && dataset.name().starts_with('#') {
                continue;
            }
            if nc
                && dataset
                    .attribute("NAME")
                    .and_then(|a| a.read_string())
                    .is_ok_and(|s| {
                        s.starts_with("This is a netCDF dimension but not a netCDF variable")
                    })
            {
                continue;
            }
            let prefix = if nc || mat { "" } else { "/" };
            let name = format!("{prefix}{path}{}", dataset.name());
            objects.insert(dataset.address(), name.clone());
            arrays.push((name, dataset));
            if arrays.len() > 4096 {
                return Err(MANY);
            }
        }
    }
    for (name, d) in arrays {
        let mut shape = d.shape().to_vec();
        // Null and scalar dataspaces both have no axes. Only a scalar
        // supplies a sample. Keep the empty dataset in the inventory.
        if shape.is_empty() && d.num_elements().map_err(|_| BAD)? == 0 {
            let (kind, width, _) = numeric(d.dtype()).unwrap_or((Type::Text, 8, false));
            out.add(name, vec![0], kind, width)?;
            continue;
        }
        if let Some(index) = pages.as_mut() {
            if let Some((kind, width, _)) = numeric(d.dtype())
                && !(kind == Type::Float && width == 2)
                && !shape.is_empty()
                && !shape.contains(&0)
            {
                index.add(name, d, out, mat, nc)?;
                continue;
            }
            if mat || d.raw_byte_len().map_err(|_| BAD)? > out.room - out.bytes.len() {
                out.skip(&name);
                continue;
            }
        }
        if d.raw_byte_len().map_err(|_| BAD)? > out.room {
            return Err(LARGE);
        }
        if let Some((kind, width, _)) = numeric(d.dtype()) {
            let into = out.add(name, shape, kind, width)?;
            d.read_native_bytes_into(into).map_err(|_| BAD)?;
            if nc {
                packing(
                    &d,
                    &mut out.parts.last_mut().unwrap().grid,
                    &mut out.room,
                    out.bytes.len(),
                )?
            }
        } else if nc
            && matches!(
                d.dtype(),
                Datatype::String {
                    size: StringSize::Fixed(1),
                    ..
                }
            )
        {
            let width = shape.pop().unwrap_or(1) as usize;
            if width == 0 {
                out.add(name, d.shape().to_vec(), Type::Text, 8)?;
            } else {
                let raw = d.read_raw_bytes().map_err(|_| BAD)?;
                if !raw
                    .chunks_exact(width)
                    .all(|s| std::str::from_utf8(s).is_ok())
                {
                    return Err(BAD);
                }
                let rows = raw
                    .chunks_exact(width)
                    .map(|s| Some(std::str::from_utf8(s).unwrap().trim_end_matches('\0')));
                out.strings(name, shape, rows)?;
            }
        } else {
            let raw = d.read_raw_bytes().map_err(|_| BAD)?;
            let mut reader = fields::Fields {
                dataset: &d,
                objects: &objects,
                out,
            };
            reader.read(name, shape, d.dtype(), &raw, 0)?;
        }
    }
    Ok(if mat {
        Format::Mat
    } else if nc {
        Format::Netcdf
    } else {
        Format::Hdf5
    })
}

pub(super) fn numeric(dtype: &Datatype) -> Option<(Type, usize, bool)> {
    let (kind, n, order) = match dtype {
        Datatype::FixedPoint {
            size: size @ (1 | 2 | 4 | 8),
            signed,
            byte_order,
        } => (
            if *signed {
                Type::Signed
            } else {
                Type::Unsigned
            },
            size,
            byte_order,
        ),
        Datatype::Bitfield {
            size: size @ (1 | 2 | 4 | 8),
            byte_order,
        } => (Type::Unsigned, size, byte_order),
        Datatype::FloatingPoint {
            size: size @ (2 | 4 | 8),
            byte_order,
        } => (Type::Float, size, byte_order),
        _ => return None,
    };
    Some((kind, *n as usize, *order == ByteOrder::BigEndian))
}

fn packing(d: &Dataset, grid: &mut Grid, room: &mut usize, used: usize) -> Answer<()> {
    let number = |name: &str| {
        let a = d.attribute(name).ok()?;
        let single = matches!(numeric(&a.datatype), Some((Type::Float, 4, _)));
        Some((a.read_as_f64().ok()?, single))
    };
    grid.scale = Scale::packed(
        grid.kind,
        grid.bytes,
        number("scale_factor"),
        number("add_offset"),
    )?;
    for name in ["_FillValue", "missing_value"] {
        let Ok(a) = d.attribute(name) else { continue };
        let Some((kind, width, big)) = numeric(&a.datatype) else {
            continue;
        };
        let raw = a.raw_data.chunks_exact(width);
        if !raw.remainder().is_empty() || raw.len() as u64 != a.num_elements().map_err(|_| BAD)? {
            return Err(BAD);
        }
        let codes = raw.map(|cell| Scale::PLAIN.number(kind, big, cell).unwrap());
        netcdf::markers(grid, codes, room, used)?;
    }
    let unsigned = d
        .attribute("_Unsigned")
        .and_then(|a| a.read_string())
        .is_ok_and(|s| s.eq_ignore_ascii_case("true"));
    netcdf::finish(grid, unsigned);
    Ok(())
}
