//! Dates and times after the reader has interpreted its own epoch,
//! units and time zone. Keep subsecond ticks integral.

/// Nanoseconds in one day.
pub(super) const DAY: i128 = 86_400_000_000_000;

/// A whole day counted from 1970. Only years 1 through 9999 have a spelling here.
pub(super) fn day_of(day: i128) -> Option<String> {
    // Count from the first of March of year 0, so that a leap day ends its year.
    let day = i64::from(i32::try_from(day).ok()?) + 719_468;
    let era = day.div_euclid(146_097);
    let day = day.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let (day, month) = (day - (153 * month + 2) / 5 + 1, (month + 2) % 12 + 1);
    let year = year + era * 400 + i64::from(month < 3);
    (1..=9999)
        .contains(&year)
        .then(|| format!("{year:04}-{month:02}-{day:02}"))
}

/// Nanoseconds since midnight. A duration may exceed 24 hours.
pub(super) fn clock(time: i128) -> String {
    const SECOND: i128 = 1_000_000_000;
    if time < 0 {
        return format!("{time} ns");
    }
    let (s, part) = (time / SECOND, time % SECOND);
    let text = format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    match part {
        0 => text,
        _ => format!("{text}.{part:09}").trim_end_matches('0').into(),
    }
}

/// Nanoseconds since 1970. A fraction before the epoch belongs to
/// the preceding day even if its whole seconds round to zero.
pub(super) fn timestamp(time: i128, utc: bool) -> Option<String> {
    let day = day_of(time.div_euclid(DAY))?;
    let time = clock(time.rem_euclid(DAY));
    let zone = if utc { "Z" } else { "" };
    Some(format!("{day} {time}{zone}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn either_side_of_midnight() {
        for (ticks, expected) in [
            (-DAY - 1, "1969-12-30 23:59:59.999999999"),
            (-DAY, "1969-12-31 00:00:00"),
            (-1_500_000_000, "1969-12-31 23:59:58.5"),
            (-1, "1969-12-31 23:59:59.999999999"),
            (0, "1970-01-01 00:00:00"),
            (1000, "1970-01-01 00:00:00.000001"),
            (DAY, "1970-01-02 00:00:00"),
        ] {
            assert_eq!(timestamp(ticks, false).unwrap(), expected);
            assert_eq!(timestamp(ticks, true).unwrap(), format!("{expected}Z"));
        }
        assert_eq!(clock(-1), "-1 ns");
        assert_eq!(clock(DAY * 2), "48:00:00");
    }

    #[test]
    fn dates_outside_the_calendar_are_left_to_the_reader() {
        assert_eq!(day_of(-719_162).as_deref(), Some("0001-01-01"));
        assert_eq!(day_of(2_932_896).as_deref(), Some("9999-12-31"));
        for day in [i128::MIN, -719_163, 2_932_897, i128::MAX] {
            assert_eq!(day_of(day), None);
        }
        assert_eq!(timestamp(i128::MIN, false), None);
        assert_eq!(timestamp(i128::MAX, true), None);
    }
}
