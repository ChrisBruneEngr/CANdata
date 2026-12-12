//! The header section: `$` keywords and the start time comment.

use crate::FileVersion;
use crate::TrcError;

/// Days from 1899-12-30 (the `$STARTTIME` epoch) to 1970-01-01.
const OLE_EPOCH_TO_UNIX_DAYS: i64 = 25_569;
const NS_PER_DAY: i64 = 86_400_000_000_000;

/// A column of a version 2.0 or later file, by its `$COLUMNS` letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Column {
    /// `N`: message number.
    Number,
    /// `O`: time offset.
    Offset,
    /// `T`: message type.
    Type,
    /// `B`: bus.
    Bus,
    /// `I`: CAN-ID or CAN XL priority ID.
    Id,
    /// `d`: direction.
    Direction,
    /// `R`: J1939 reserved / destination address.
    Reserved,
    /// `V`: CAN XL VCID.
    Vcid,
    /// `S`: CAN XL SDU type.
    Sdt,
    /// `A`: CAN XL acceptance field.
    Af,
    /// `r`: CAN XL remote request substitution.
    Rrs,
    /// `s`: CAN XL simple extended content.
    Sec,
    /// `l`: data length in bytes.
    Length,
    /// `L`: data length code.
    Dlc,
    /// `D`: data bytes, always last.
    Data,
}

impl Column {
    fn from_letter(letter: &str) -> Option<Column> {
        Some(match letter {
            "N" => Column::Number,
            "O" => Column::Offset,
            "T" => Column::Type,
            "B" => Column::Bus,
            "I" => Column::Id,
            "d" => Column::Direction,
            "R" => Column::Reserved,
            "V" => Column::Vcid,
            "S" => Column::Sdt,
            "A" => Column::Af,
            "r" => Column::Rrs,
            "s" => Column::Sec,
            "l" => Column::Length,
            "L" => Column::Dlc,
            "D" => Column::Data,
            _ => return None,
        })
    }
}

/// Read a `$COLUMNS` value such as `N,O,T,B,I,d,R,L,D`.
///
/// The format fixes the order, so the list is checked against it: every
/// mandatory column present, in order, data last, and only columns the file's
/// version defines.
pub(crate) fn parse_columns(value: &str, version: FileVersion) -> Result<Vec<Column>, TrcError> {
    use Column::*;
    let mut columns = Vec::new();
    for letter in value.split(',').map(str::trim) {
        let column = Column::from_letter(letter)
            .ok_or_else(|| TrcError::BadHeader(format!("unknown column '{letter}' in $COLUMNS")))?;
        columns.push(column);
    }

    // The order every version follows; later versions add columns to it.
    let order: &[Column] = if version >= FileVersion::V3_0 {
        &[
            Number, Offset, Type, Bus, Id, Direction, Reserved, Vcid, Sdt, Af, Rrs, Sec, Length,
            Dlc, Data,
        ]
    } else if version >= FileVersion::V2_1 {
        &[
            Number, Offset, Type, Bus, Id, Direction, Reserved, Length, Dlc, Data,
        ]
    } else {
        &[Number, Offset, Type, Id, Direction, Length, Dlc, Data]
    };
    let mut next = 0;
    for column in &columns {
        match order[next..].iter().position(|c| c == column) {
            Some(i) => next += i + 1,
            None => {
                return Err(TrcError::BadHeader(format!(
                    "$COLUMNS={value} is out of order or names a column version {version} does \
                     not have"
                )));
            }
        }
    }
    for required in [Offset, Type, Id, Direction, Data] {
        if !columns.contains(&required) {
            return Err(TrcError::BadHeader(format!(
                "$COLUMNS={value} leaves out a required column"
            )));
        }
    }
    if !columns.contains(&Length) && !columns.contains(&Dlc) {
        return Err(TrcError::BadHeader(format!(
            "$COLUMNS={value} has neither a data length (l) nor a DLC (L) column"
        )));
    }
    Ok(columns)
}

/// The columns of the example in the format document, for a file whose
/// header has no `$COLUMNS` line.
pub(crate) fn default_columns(version: FileVersion) -> Vec<Column> {
    let letters = if version >= FileVersion::V3_0 {
        "N,O,T,B,I,d,R,V,S,A,r,s,L,D"
    } else if version >= FileVersion::V2_1 {
        "N,O,T,B,I,d,R,L,D"
    } else {
        "N,O,T,I,d,l,D"
    };
    parse_columns(letters, version).expect("the default columns are valid")
}

/// Read a `$FILEVERSION` value.
pub(crate) fn parse_version(value: &str) -> Result<FileVersion, TrcError> {
    let unsupported = || TrcError::UnsupportedVersion(value.to_string());
    let (major, minor) = value.split_once('.').ok_or_else(unsupported)?;
    let version = FileVersion {
        major: major.trim().parse().map_err(|_| unsupported())?,
        minor: minor.trim().parse().map_err(|_| unsupported())?,
    };
    if FileVersion::SUPPORTED.contains(&version) {
        Ok(version)
    } else {
        Err(unsupported())
    }
}

/// Read a `$STARTTIME` value: days since 1899-12-30, local time, as a
/// decimal. Returns nanoseconds since 1970 on the logger's local clock read
/// as if it were UTC, rounded to the microsecond.
pub(crate) fn parse_start_time(value: &str) -> Option<i64> {
    // Some writers leave a stray ';' or blank after the number.
    let value = value.trim_end_matches(|c: char| !c.is_ascii_digit());
    let (days, fraction) = value.split_once('.').unwrap_or((value, "0"));
    let days: i64 = days.parse().ok()?;
    if !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let fraction_ns = format!("0.{fraction}").parse::<f64>().ok()? * NS_PER_DAY as f64;
    // Round to what the digits can hold: a day in ten decimal places is only
    // good to 8.64 µs, so 37704.5364870833 is 12:52:32.484 rather than
    // 12:52:32.483997. The step is a power of ten from 1 µs to 1 ms.
    let resolution_ns = NS_PER_DAY as f64 / 10f64.powi(fraction.len() as i32);
    let mut step = 1_000i64;
    while (step as f64) < resolution_ns && step < 1_000_000 {
        step *= 10;
    }
    let fraction_ns = (fraction_ns / step as f64).round() as i64 * step;
    Some((days - OLE_EPOCH_TO_UNIX_DAYS) * NS_PER_DAY + fraction_ns)
}

/// Read the start time from a header comment such as
/// `; Start time: 24.03.2003 12:52:32.484` (also with sub-millisecond digits
/// after a further point, e.g. `12:35:20.701.0` or `15:15:43.913.821`).
/// Version 1.0 files have no `$STARTTIME`, only this.
pub(crate) fn parse_start_comment(comment: &str) -> Option<i64> {
    let rest = comment.trim().strip_prefix("Start time:")?.trim();
    let (date, time) = rest.split_once(char::is_whitespace)?;

    let mut d = date.split('.');
    let day: u32 = d.next()?.parse().ok()?;
    let month: u32 = d.next()?.parse().ok()?;
    let year: i64 = d.next()?.parse().ok()?;
    if d.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    let time = time.split_whitespace().next()?;
    let (hms, sub_second) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = hms.split(':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: i64 = t.next()?.parse().ok()?;
    if t.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // "484" is milliseconds; "701.0" and "913.821" add digits below the millisecond.
    let (ms, below_ms) = sub_second.split_once('.').unwrap_or((sub_second, ""));
    let ms: i64 = ms.parse().ok()?;
    let below_ms_ns = fraction_ns(below_ms, 1_000_000)?;

    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    Some(seconds * 1_000_000_000 + ms * 1_000_000 + below_ms_ns)
}

/// Decimal digits after a point, as a fraction of `unit_ns`, truncated to
/// whole nanoseconds. `""` is 0.
pub(crate) fn fraction_ns(digits: &str, unit_ns: i64) -> Option<i64> {
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut ns = 0;
    let mut scale = unit_ns;
    for b in digits.bytes() {
        scale /= 10;
        if scale == 0 {
            break;
        }
        ns += i64::from(b - b'0') * scale;
    }
    Some(ns)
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
