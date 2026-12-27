//! NetCDF classic, 64-bit offsets and CDF-5. Let the reader deinterleave
//! the variables of an unlimited dimension. Keep integer data as integers.
use super::{Answer, BAD, Contents, Format, Grid, LARGE, SIZE, Scale, Type};
use crate::table::diff::Number;
use netcdf_reader::{NcAttrValue, NcFile, NcType};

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
            NcType::Char => {
                let mut shape = variable.shape();
                let count = variable.num_elements().map_err(|_| SIZE)?;
                shape.pop();
                if count > out.room as u64
                    || shape
                        .iter()
                        .try_fold(1u64, |n, &d| n.checked_mul(d))
                        .ok_or(SIZE)?
                        > (out.room / 32) as u64
                {
                    return Err(LARGE);
                }
                let rows = file
                    .read_variable_as_strings(variable.name())
                    .map_err(|_| BAD)?;
                out.strings(variable.name().into(), shape, rows.into_iter().map(Some))?;
                continue;
            }
            _ => {
                out.skip(variable.name());
                continue;
            }
        }
        let attr = |name: &str| variable.attribute(name).map(|a| &a.value);
        let number = |name: &str| {
            let a = attr(name)?;
            Some((a.as_f64()?, matches!(a, NcAttrValue::Floats(_))))
        };
        let grid = &mut out.parts.last_mut().unwrap().grid;
        grid.scale = Scale::packed(
            grid.kind,
            grid.bytes,
            number("scale_factor"),
            number("add_offset"),
        )?;
        for name in ["_FillValue", "missing_value"] {
            let Some(a) = attr(name) else { continue };
            macro_rules! codes {
                ($v:expr, $kind:ident) => {
                    markers(
                        grid,
                        $v.iter().map(|&v| Number::$kind(v.into())),
                        &mut out.room,
                        out.bytes.len(),
                    )?
                };
            }
            match a {
                NcAttrValue::Bytes(v) => codes!(v, Whole),
                NcAttrValue::Shorts(v) => codes!(v, Whole),
                NcAttrValue::Ints(v) => codes!(v, Whole),
                NcAttrValue::Int64s(v) => codes!(v, Whole),
                NcAttrValue::UBytes(v) => codes!(v, Whole),
                NcAttrValue::UShorts(v) => codes!(v, Whole),
                NcAttrValue::UInts(v) => codes!(v, Whole),
                NcAttrValue::UInt64s(v) => codes!(v, Whole),
                NcAttrValue::Floats(v) => codes!(v, Real),
                NcAttrValue::Doubles(v) => codes!(v, Real),
                _ => (),
            }
        }
        let unsigned = matches!(
            attr("_Unsigned"),
            Some(NcAttrValue::Chars(s)) if s.eq_ignore_ascii_case("true")
        );
        finish(grid, unsigned);
    }
    Ok(Format::Netcdf)
}

// A variable can have a list of missing codes as well as a fill value.
// Compare them in the stored type, before applying the scale and offset.
pub(super) fn markers(
    grid: &mut Grid,
    values: impl ExactSizeIterator<Item = Number>,
    room: &mut usize,
    used: usize,
) -> Answer<()> {
    if values.len() > (*room - used) / size_of::<i128>() {
        return Err(LARGE);
    }
    *room -= values.len() * size_of::<i128>();
    let missing = &mut grid.scale.missing;
    missing.try_reserve_exact(values.len()).map_err(|_| LARGE)?;
    for value in values {
        missing.push(match (grid.kind, value) {
            (Type::Float, _) if grid.bytes == 4 => Scale::code(value.real() as f32 as f64),
            (Type::Float, _) => Scale::code(value.real()),
            (_, Number::Whole(n)) => n,
            (_, Number::Real(v)) if v.fract() == 0. => v as i128,
            _ => continue,
        });
    }
    Ok(())
}

pub(super) fn finish(grid: &mut Grid, unsigned: bool) {
    if unsigned && grid.kind == Type::Signed {
        grid.kind = Type::Unsigned;
        let mask = (1i128 << (grid.bytes * 8)) - 1;
        for code in &mut grid.scale.missing {
            *code &= mask;
        }
    }
    grid.scale.missing.sort_unstable();
    grid.scale.missing.dedup();
}
