//! An image stores samples. Its header gives the scale and offset of
//! the measurements. A FITS blank code belongs to the stored samples.
use super::{Answer, Number, Type, uint};

#[derive(Clone, PartialEq)]
pub(super) struct Scale {
    pub factor: f64,
    pub offset: f64,
    pub blank: Option<i128>,
    pub missing: Vec<i128>,
    // The unsigned FITS convention works even for all 64 bits.
    pub biased: bool,
}
impl Scale {
    pub const PLAIN: Self = Self {
        factor: 1.,
        offset: 0.,
        blank: None,
        missing: Vec::new(),
        biased: false,
    };

    pub fn new(factor: f64, offset: f64) -> Answer<Self> {
        if !factor.is_finite() || !offset.is_finite() {
            return Err("the image scale or offset is invalid");
        }
        Ok(Self {
            factor,
            offset,
            ..Self::PLAIN
        })
    }

    pub fn scaled(&self) -> bool {
        (self.factor, self.offset) != (1., 0.)
    }

    pub fn number(&self, kind: Type, big: bool, cell: &[u8]) -> Option<Number> {
        let n = uint(big, cell, 0, cell.len())?;
        let shift = 64 - 8 * cell.len();
        let stored = match kind {
            Type::Text | Type::Object => return None,
            Type::Signed => Number::Whole(((n << shift) as i64 >> shift).into()),
            Type::Unsigned | Type::Bool => Number::Whole(n.into()),
            Type::Float if cell.len() == 2 => Number::Real(half::f16::from_bits(n as u16).to_f64()),
            Type::Float if cell.len() == 4 => Number::Real(f32::from_bits(n as u32).into()),
            Type::Float => Number::Real(f64::from_bits(n)),
        };
        let code = match stored {
            Number::Whole(n) => n,
            Number::Real(v) => Self::code(v),
        };
        if Some(code) == self.blank || self.missing.binary_search(&code).is_ok() {
            return None;
        }
        if let Number::Whole(v) = stored {
            if self.biased {
                return Some(Number::Whole(v + (1i128 << (63 - shift))));
            }
            // Converting a detector count to f64 before multiplying can
            // discard its low bits. Stay integral where the header permits.
            if self.scaled()
                && self.factor.fract() == 0.
                && self.offset.fract() == 0.
                && self.factor.abs() < i128::MAX as f64
                && self.offset.abs() < i128::MAX as f64
                && let Some(value) = v
                    .checked_mul(self.factor as i128)
                    .and_then(|n| n.checked_add(self.offset as i128))
            {
                return Some(Number::Whole(value));
            }
        }
        if self.scaled() {
            Some(Number::Real(stored.real() * self.factor + self.offset))
        } else {
            Some(stored)
        }
    }

    // Either sign of zero matches a zero marker. All NaNs match a NaN marker.
    pub fn code(value: f64) -> i128 {
        if value.is_nan() {
            i128::MAX
        } else if value == 0. {
            0
        } else {
            value.to_bits().into()
        }
    }
}
