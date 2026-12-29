use super::Number;

impl Number {
    pub fn real(self) -> f64 {
        match self {
            Self::Whole(v) => v as f64,
            Self::Real(v) => v,
        }
    }
    /// How far apart two numbers are, and whether that is no more than `most`.
    pub(super) fn apart(self, other: Self, most: f64) -> (f64, bool) {
        let integer = |number| match number {
            Self::Whole(v) => Some(v),
            Self::Real(v) if v.fract() == 0.0 && v >= i128::MIN as f64 && v < i128::MAX as f64 => {
                Some(v as i128)
            }
            _ => None,
        };
        if let (Some(a), Some(b)) = (integer(self), integer(other)) {
            let far = a.abs_diff(b);
            return (far as f64, far <= most as u128);
        }
        let (a, b) = (self.real(), other.real());
        let far = (a - b).abs();
        if !far.is_finite() {
            return (far, false);
        }
        // At the boundary, subtraction can put 1.01 just outside 0.01
        // of 1. Check the decimals there instead of widening the tolerance.
        let rounding = 2.0 * f64::EPSILON * a.abs().max(b.abs());
        if most > 0.0 && (far - most).abs() <= rounding {
            let written = |n| match n {
                Self::Whole(v) => v.to_string(),
                Self::Real(v) => v.to_string(),
            };
            if let Some(result) =
                decimals(written(self).as_bytes(), written(other).as_bytes(), most)
            {
                return result;
            }
        }
        (far, far <= most)
    }
}

/// Compare the written numbers before rounding the distance for display. In
/// particular, converting the two readings to doubles first can erase a change.
pub(super) fn decimals(a: &[u8], b: &[u8], most: f64) -> Option<(f64, bool)> {
    use num_bigint::BigInt;
    let whole = |s: &[u8]| str::from_utf8(s).ok()?.parse::<i128>().ok();
    if let (Some(a), Some(b)) = (whole(a), whole(b)) {
        return Some(Number::Whole(a).apart(Number::Whole(b), most));
    }
    let read = |text: &[u8]| {
        let (negative, digits, power) = parts(text)?;
        if digits.is_empty() {
            return Some((BigInt::from(0), 0));
        }
        // An exponent in the input must not decide how much memory we use.
        if !(-1024..=1024).contains(&power) {
            return None;
        }
        let n = BigInt::parse_bytes(&digits, 10)?;
        Some((if negative { -n } else { n }, power))
    };
    let (a, x) = read(a)?;
    let (b, y) = read(b)?;
    let (limit, z) = read(most.to_string().as_bytes())?;
    let base = x.min(y).min(z);
    let scale = |n: BigInt, power| n * BigInt::from(10).pow((power - base) as u32);
    let (a, b) = (scale(a, x), scale(b, y));
    let distance = if a < b { b - a } else { a - b };
    let near = distance <= scale(limit, z);
    Some((format!("{distance}e{base}").parse().ok()?, near))
}

/// The parts of a written decimal: whether it is below zero, its digits without zeros at
/// either end, and the power of ten of the last digit. Zero has no digits.
pub(super) fn parts(text: &[u8]) -> Option<(bool, Vec<u8>, i64)> {
    let text = text.trim_ascii();
    let (minus, text) = match text.split_first()? {
        (b'-', rest) => (true, rest),
        (b'+', rest) => (false, rest),
        _ => (false, text),
    };
    let end = text.iter().position(|b| matches!(b, b'e' | b'E'));
    let (mantissa, power) = match end {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let mut power: i64 = match power {
        Some(power) => str::from_utf8(power).ok()?.parse().ok()?,
        None => 0,
    };
    let point = mantissa.iter().position(|&b| b == b'.');
    let (whole, part) = match point {
        Some(at) => (&mantissa[..at], &mantissa[at + 1..]),
        None => (mantissa, &[][..]),
    };
    let digits = || whole.iter().chain(part);
    if digits().count() == 0 || !digits().all(u8::is_ascii_digit) {
        return None;
    }
    power = power.checked_sub(part.len() as i64)?;
    let mut digits: Vec<u8> = digits().copied().skip_while(|&b| b == b'0').collect();
    while digits.last() == Some(&b'0') {
        digits.pop();
        power = power.checked_add(1)?
    }
    let minus = minus && !digits.is_empty();
    Some((minus, digits, power))
}
