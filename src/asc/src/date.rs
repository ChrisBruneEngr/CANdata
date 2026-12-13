//! The date on the `date` and `Begin Triggerblock` header lines.

/// Read a header date such as `Thu May  1 11:10:43 am 2025`,
/// `Mon Oct 07 10:00:00.123 2024` or, from a German-language install,
/// `Mo Okt 07 10:00:00.123 2024`.
///
/// Returns nanoseconds since 1970 on the logger's local clock read as if it
/// were UTC, as BLF files store their start.
pub(crate) fn parse_date(text: &str) -> Option<i64> {
    let mut tokens: Vec<&str> = text.split_whitespace().collect();
    // The weekday comes first, in whatever language the writer used.
    if tokens.first().is_some_and(|t| month_number(t).is_none()) {
        tokens.remove(0);
    }
    let [month, day, time, rest @ ..] = tokens.as_slice() else {
        return None;
    };
    let month = month_number(month)?;
    let day: u32 = day.parse().ok()?;
    let (meridiem, year) = match rest {
        [year] => (None, year),
        [meridiem, year] => (Some(meridiem.to_ascii_lowercase()), year),
        _ => return None,
    };
    let year: i64 = year.parse().ok()?;

    let (hms, fraction) = time.split_once('.').unwrap_or((time, ""));
    let mut t = hms.split(':');
    let mut hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next()?.parse().ok()?;
    if t.next().is_some() || minute > 59 || second > 60 || !(1..=31).contains(&day) {
        return None;
    }
    match meridiem.as_deref() {
        None if hour <= 23 => {}
        Some("am") if (1..=12).contains(&hour) => hour %= 12,
        Some("pm") if (1..=12).contains(&hour) => hour = hour % 12 + 12,
        _ => return None,
    }
    let fraction_ns = crate::decimal_ns(fraction, 1_000_000_000)?;

    let seconds = days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second;
    Some(seconds * 1_000_000_000 + fraction_ns as i64)
}

/// A month's number from its English or German abbreviation.
fn month_number(name: &str) -> Option<u32> {
    let lower = name.to_lowercase();
    let n = match lower.as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" | "mär" | "mrz" => 3,
        "apr" => 4,
        "may" | "mai" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" | "okt" => 10,
        "nov" => 11,
        "dec" | "dez" => 12,
        // "Mär" written in a Windows code page, read as UTF-8.
        _ if lower.starts_with('m') && lower.ends_with('r') && lower.chars().count() == 3 => 3,
        _ => return None,
    };
    Some(n)
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
