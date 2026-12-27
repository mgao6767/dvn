//! Containers hold named arrays. Only local bytes are
//! supplied to the libraries. No path or external file resolver is set.
use super::{
    Answer, Array, Data, Format, Grid, LARGE, Part, SIZE, Scale, Step, Stop, Text, Type, rows,
};
use crate::table::contained;

mod hdf5;
mod legacy;
pub(super) mod matlab;
mod netcdf;

const BAD: &str = "the container cannot be read or uses an unsupported encoding";
pub(super) const MANY: &str = "the file contains too many groups or datasets";

/// All arrays share a budget. Check the product of the dimensions before
/// the library allocates or decodes the contents of a dataset.
pub(super) struct Contents {
    pub(super) parts: Vec<Part>,
    pub(super) bytes: Vec<u8>,
    pub(super) room: usize,
    skipped: usize,
    examples: Vec<String>,
}

impl Contents {
    pub(super) fn new(memory: usize) -> Self {
        Self {
            parts: Vec::new(),
            bytes: Vec::new(),
            room: (memory / 8).min(1 << 30),
            skipped: 0,
            examples: Vec::new(),
        }
    }
    pub(super) fn skip(&mut self, name: &str) {
        self.skipped += 1;
        if self.examples.len() < 5 {
            self.examples.push(crate::visible(name));
        }
    }
    // Store UTF-8 alongside the grids. A pair of offsets fits in a sample.
    // Both offsets out of bounds denote a missing string.
    pub(super) fn strings<S: AsRef<str>>(
        &mut self,
        name: String,
        shape: Vec<u64>,
        values: impl IntoIterator<Item = Option<S>>,
    ) -> Answer<()> {
        let mut at = self.bytes.len();
        let end = at + self.add(name, shape, Type::Text, 8)?.len();
        for value in values {
            if at == end {
                return Err(SIZE);
            }
            if let Some(value) = value {
                let data = value.as_ref().as_bytes();
                let start = self.bytes.len();
                if data.len() > self.room - start {
                    return Err(LARGE);
                }
                self.bytes.extend(data);
                let stop = self.bytes.len();
                self.bytes[at..at + 4].copy_from_slice(&(start as u32).to_le_bytes());
                self.bytes[at + 4..at + 8].copy_from_slice(&(stop as u32).to_le_bytes());
            } else {
                self.bytes[at..at + 8].fill(255);
            }
            at += 8;
        }
        if at != end {
            return Err(SIZE);
        }
        Ok(())
    }

    pub(super) fn add(
        &mut self,
        name: String,
        shape: Vec<u64>,
        kind: Type,
        bytes: usize,
    ) -> Answer<&mut [u8]> {
        if self.parts.len() >= 4096 || shape.len() > 64 || name.len() > 4096 {
            return Err(MANY);
        }
        let grid = Grid {
            packing: super::Packing::Plain,
            shape,
            kind,
            bytes,
            big: cfg!(target_endian = "big"),
            first: false,
            scale: Scale::PLAIN,
        };
        let offset = self.bytes.len();
        let n = grid.size().ok_or(SIZE)?;
        if n > (self.room - offset) as u64 {
            return Err(LARGE);
        }
        self.bytes
            .try_reserve_exact(n as usize)
            .map_err(|_| LARGE)?;
        self.bytes.resize(offset + n as usize, 0);
        self.parts.push(Part {
            sparse: None,
            name,
            grid,
            offset: offset as u64,
            header: Vec::new(),
            rows: 0..0,
        });
        Ok(&mut self.bytes[offset..])
    }
}

pub(super) fn open<T: Text>(
    format: Format,
    size: u64,
    mut text: T,
    memory: usize,
) -> Step<Array<T>> {
    let mut out = Contents::new(memory);
    if size > out.room as u64 {
        return Err(Stop::Why(LARGE));
    }
    let mut file = Vec::with_capacity(size as usize);
    rows::read(&mut text, 0..size, &mut file)?;
    drop(text);
    let format = contained(|| match format {
        Format::Hdf5 => hdf5::read(file, &mut out),
        Format::Netcdf if file.starts_with(b"\x89HDF\r\n\x1a\n") => hdf5::read(file, &mut out),
        Format::Mat => matlab::read(file, &mut out),
        Format::Npz | Format::Npy => super::numpy::arrays(format, &file, &mut out),
        _ => netcdf::read(&file, &mut out),
    })
    .unwrap_or(Err(BAD))
    .map_err(Stop::Why)?;
    out.parts.sort_by(|a, b| a.name.cmp(&b.name));
    if out.parts.windows(2).any(|w| w[0].name == w[1].name) {
        return Err(Stop::Why("duplicate dataset names"));
    }
    let mut notes = Vec::new();
    if format == Format::Hdf5 {
        notes.push("stored values only, without attributes or unit conversions".into());
    } else if format == Format::Netcdf {
        notes.push("explicit fill and missing codes excluded, no unit conversions".into());
    }
    if out.skipped > 0 {
        let suffix = if out.skipped == 1 { "" } else { "s" };
        let more = if out.skipped > out.examples.len() {
            ", ..."
        } else {
            ""
        };
        notes.push(format!(
            "skipped {} unsupported item{suffix} ({}{more})",
            out.skipped,
            out.examples.join(", ")
        ))
    }
    Array::collect(
        Data::Held(out.bytes),
        format,
        out.parts,
        notes,
        out.skipped == 0,
    )
    .map_err(Stop::Why)
}
