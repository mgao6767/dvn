//! NetCDF-4 uses an HDF5 container. Its dimension-only datasets are
//! bookkeeping, not measurements.
use super::{Answer, BAD, Contents, Format, MANY, Type};
use hdf5_reader::{Datatype, Hdf5File, OpenOptions};
use std::collections::BTreeSet;

pub(super) fn options(room: usize) -> OpenOptions {
    OpenOptions::default()
        .with_chunk_cache_bytes(room / 8)
        .with_max_chunk_bytes(room / 2)
        .with_max_read_bytes(room)
        .with_max_object_header_bytes(room.min(8 << 20))
}

pub(super) fn read(file: Vec<u8>, out: &mut Contents) -> Answer<Format> {
    let options = options(out.room);
    let file = Hdf5File::from_vec_with_options(file, options).map_err(|_| BAD)?;
    let root = file.root_group().map_err(|_| BAD)?;
    let nc = root
        .raw_attributes()
        .map_err(|_| BAD)?
        .iter()
        .any(|a| a.name() == "_NCProperties");
    let mut pending = vec![(String::new(), root)];
    let mut seen = BTreeSet::new();
    while let Some((path, group)) = pending.pop() {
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
            pending.push((format!("{path}{}/", child.name()), child))
        }
        for dataset in datasets {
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
            let (kind, bytes) = match dataset.dtype() {
                Datatype::FixedPoint {
                    size: size @ (1 | 2 | 4 | 8),
                    signed,
                    ..
                } => (
                    if *signed {
                        Type::Signed
                    } else {
                        Type::Unsigned
                    },
                    *size,
                ),
                Datatype::FloatingPoint {
                    size: size @ (4 | 8),
                    ..
                } => (Type::Float, *size),
                _ => {
                    out.skipped += 1;
                    continue;
                }
            };
            let prefix = if nc { "" } else { "/" };
            let name = format!("{prefix}{path}{}", dataset.name());
            let into = out.add(name, dataset.shape().to_vec(), kind, bytes as usize)?;
            dataset.read_native_bytes_into(into).map_err(|_| BAD)?;
        }
    }
    Ok(if nc { Format::Netcdf } else { Format::Hdf5 })
}
