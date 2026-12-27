//! NetCDF classic, 64-bit offsets and CDF-5. Let the reader deinterleave
//! the variables of an unlimited dimension. Keep integer data as integers.
use super::{Answer, BAD, Contents, Format, LARGE, SIZE, Scale, Type};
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
        let number = |name: &str| attr(name).and_then(NcAttrValue::as_f64);
        let grid = &mut out.parts.last_mut().unwrap().grid;
        let code = |name: &str| match attr(name)? {
            NcAttrValue::Int64s(values) => Some(i128::from(*values.first()?)),
            NcAttrValue::UInt64s(values) => Some(i128::from(*values.first()?)),
            _ => Some(marker(grid.kind, grid.bytes, number(name)?)),
        };
        grid.scale = packing(
            number("scale_factor"),
            number("add_offset"),
            code("_FillValue"),
            code("missing_value"),
        )?;
        if matches!(attr("_Unsigned"),Some(NcAttrValue::Chars(s)) if s.eq_ignore_ascii_case("true"))
        {
            unsigned(grid);
        }
    }
    Ok(Format::Netcdf)
}

pub(super) fn marker(kind: Type, bytes: usize, value: f64) -> i128 {
    if kind != Type::Float {
        return value as i128;
    }
    if value.is_nan() {
        return i128::MAX;
    }
    let value = if bytes == 4 {
        value as f32 as f64
    } else {
        value
    };
    value.to_bits().into()
}

pub(super) fn packing(
    factor: Option<f64>,
    offset: Option<f64>,
    blank: Option<i128>,
    missing: Option<i128>,
) -> Answer<Scale> {
    let mut scale = Scale::new(factor.unwrap_or(1.), offset.unwrap_or(0.))?;
    scale.blank = blank;
    scale.missing = missing;
    Ok(scale)
}

pub(super) fn unsigned(grid: &mut super::Grid) {
    if grid.kind == Type::Signed {
        grid.kind = Type::Unsigned;
        let mask = (1i128 << (grid.bytes * 8)) - 1;
        for code in [&mut grid.scale.blank, &mut grid.scale.missing]
            .into_iter()
            .flatten()
        {
            *code &= mask;
        }
    }
}
