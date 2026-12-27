//! NetCDF classic, 64-bit offsets and CDF-5. Let the reader deinterleave
//! the variables of an unlimited dimension. Keep integer data as integers.
use super::{Answer, BAD, Contents, Format, Type};
use netcdf_reader::{NcFile, NcType};

pub(super) fn read(file: &[u8], out: &mut Contents) -> Answer<Format> {
    let file = NcFile::from_bytes(file).map_err(|_| BAD)?;
    for variable in file.variables().map_err(|_| BAD)? {
        macro_rules! take {
            ($kind:ident,$ty:ty) => {{
                let n = size_of::<$ty>();
                let name = variable.name();
                let into = out.add(name.to_string(), variable.shape(), Type::$kind, n)?;
                let mut values = vec![0 as $ty; into.len() / n];
                file.read_variable_into(name, &mut values)
                    .map_err(|_| BAD)?;
                for (dst, v) in into.chunks_exact_mut(n).zip(values) {
                    dst.copy_from_slice(&v.to_ne_bytes());
                }
            }};
        }
        match variable.dtype() {
            NcType::Byte => take!(Signed, i8),
            NcType::Short => take!(Signed, i16),
            NcType::Int => take!(Signed, i32),
            NcType::Int64 => take!(Signed, i64),
            NcType::UByte => take!(Unsigned, u8),
            NcType::UShort => take!(Unsigned, u16),
            NcType::UInt => take!(Unsigned, u32),
            NcType::UInt64 => take!(Unsigned, u64),
            NcType::Float => take!(Float, f32),
            NcType::Double => take!(Float, f64),
            _ => out.skipped += 1,
        }
    }
    Ok(Format::Netcdf)
}
