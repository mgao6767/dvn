use calamine::{DataRef, ExcelDateTime};

/// Write a value as a field of delimited text.
pub(super) fn field(text: &[u8], out: &mut Vec<u8>) {
    let quoted = text.starts_with(b"\xef\xbb\xbf")
        || text
            .iter()
            .any(|b| matches!(b, b',' | b';' | b'|' | b'\t' | b'"'));
    if !quoted {
        return out.extend_from_slice(text);
    }
    out.push(b'"');
    for &b in text {
        if b == b'"' {
            out.push(b'"')
        }
        out.push(b)
    }
    out.push(b'"')
}

/// Write what a cell holds, in one line. Nothing for a cell that holds nothing.
pub(super) fn write(value: &DataRef<'_>, into: &mut Vec<u8>) {
    match value {
        DataRef::Empty => {}
        DataRef::Int(n) => into.extend_from_slice(n.to_string().as_bytes()),
        DataRef::Float(v) => number(*v, into),
        DataRef::Bool(true) => into.extend_from_slice(b"TRUE"),
        DataRef::Bool(false) => into.extend_from_slice(b"FALSE"),
        DataRef::Error(error) => line(&error.to_string(), into),
        DataRef::String(s) => text(s, into),
        DataRef::SharedString(s) => text(s, into),
        DataRef::DateTime(when) => date(when, into),
        // A workbook may say that anything is a date. What a text is never written as is
        // kept, and the rest is written so that no text reads the same.
        DataRef::DateTimeIso(s) | DataRef::DurationIso(s) => match other(s) {
            true if !s.starts_with('\'') => line(s, into),
            _ => {
                into.extend_from_slice(b"#DATE:");
                for b in s.bytes() {
                    into.extend_from_slice(format!("{b:02X}").as_bytes())
                }
            }
        },
    }
}

/// A number with all of its digits and no more.
fn number(v: f64, into: &mut Vec<u8>) {
    // Not -0.
    let v = if v == 0.0 { 0.0 } else { v };
    let digits = format!("{v:?}");
    into.extend_from_slice(digits.strip_suffix(".0").unwrap_or(&digits).as_bytes())
}

/// A day, a time of day, both, or a length of time.
fn date(when: &ExcelDateTime, into: &mut Vec<u8>) {
    const DAY: f64 = 86_400_000.0;
    let v = when.as_f64();
    let clock = |sign: &str, hours: u64, rest: u64| {
        let (minutes, seconds, parts) = (rest / 60_000, rest / 1000 % 60, rest % 1000);
        let mut text = format!("{sign}{hours:02}:{minutes:02}:{seconds:02}");
        if parts != 0 {
            text.push_str(&format!(".{parts:03}"))
        }
        text
    };
    if when.is_duration() {
        let all = (v * DAY).round();
        if !all.is_finite() || all.abs() >= 9e15 {
            return number(v, into);
        }
        let sign = if all < 0.0 { "-" } else { "" };
        let all = all.abs() as u64;
        into.extend_from_slice(clock(sign, all / 3_600_000, all % 3_600_000).as_bytes())
    } else if (0.0..2_958_466.0).contains(&v) {
        let (year, month, day, hour, minute, second, parts) = when.to_ymd_hms_milli();
        let rest = u64::from(minute) * 60_000 + u64::from(second) * 1000 + u64::from(parts);
        match (v >= 1.0, hour != 0 || rest != 0) {
            (false, _) => into.extend_from_slice(clock("", hour.into(), rest).as_bytes()),
            (true, time) => {
                let day = format!("{year:04}-{month:02}-{day:02}");
                into.extend_from_slice(day.as_bytes());
                if time {
                    into.push(b' ');
                    into.extend_from_slice(clock("", hour.into(), rest).as_bytes())
                }
            }
        }
    } else {
        number(v, into)
    }
}

/// A text. One that reads like a value of another kind is marked.
pub(super) fn text(text: &str, into: &mut Vec<u8>) {
    if other(text) {
        into.push(b'\'')
    }
    line(text, into)
}

/// Whether a number, a date, a truth value or an error may be written like this, or a text
/// with a mark. Too many texts are harmless, and too few would make two values one.
pub(super) fn other(text: &str) -> bool {
    let Some(first) = text.bytes().next() else {
        return false;
    };
    let within = |all: &[u8]| text.bytes().all(|b| all.contains(&b));
    match first {
        b'\'' => true,
        b'#' => !text.bytes().any(|b| b == b' ' || b.is_ascii_lowercase()),
        b'0'..=b'9' | b'-' | b'+' | b'.' if within(b"0123456789-+:., TZPYMWDHSeE") => true,
        b'P' => within(b"0123456789-+:.,TZPYMWDHS") && text.bytes().any(|b| b.is_ascii_digit()),
        _ => matches!(text, "TRUE" | "FALSE") || text.parse::<f64>().is_ok(),
    }
}

/// Text in one line, without bytes that a file of text does not have.
pub(super) fn line(text: &str, into: &mut Vec<u8>) {
    for b in text.bytes() {
        match b {
            b'\\' => into.extend_from_slice(b"\\\\"),
            b'\n' => into.extend_from_slice(b"\\n"),
            b'\r' => into.extend_from_slice(b"\\r"),
            0 => into.extend_from_slice(b"\\0"),
            _ => into.push(b),
        }
    }
}
