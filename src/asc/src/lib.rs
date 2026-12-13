//! Reads CAN and CAN FD frames from Vector ASCII (`.asc`) log files.
//!
//! An ASC file is text: a few header lines (`date …`, `base hex  timestamps
//! absolute`, `Begin Triggerblock …`), then one event per line, each starting
//! with its time in seconds. This crate reads the CAN events:
//!
//! ```text
//! 0.334048 1  14EF2011x  Rx  d 8 04 7F 7F 7F 7F 00 00 FF   classic data frame
//! 0.334100 2  123        Tx  r 8                           remote request
//! 0.334200 1  ErrorFrame                                   error frame
//! 0.334300 CANFD 1 Rx 1A3 Name 1 0 9 12 00 … 1A 0 0 3000 … CAN FD frame
//! 0.334400 CANFD 1 Rx ErrorFrame …                         CAN FD error frame
//! ```
//!
//! Other events (LIN, FlexRay, chip status, statistics, triggers, …) are
//! counted in [`AscLog::other_events`] and otherwise skipped. A CAN line that
//! can't be read is skipped and reported in [`AscLog::warnings`]. `base dec`
//! files and `timestamps relative` files are handled.

mod date;
mod error;

#[cfg(test)]
mod tests;

pub use error::AscError;

use std::path::Path;

/// Most per-line problems listed in [`AscLog::warnings`]; the rest are counted.
const MAX_LINE_WARNINGS: usize = 20;

/// The largest 29-bit identifier.
const MAX_ID: u32 = 0x1FFF_FFFF;

/// The largest 11-bit identifier.
const MAX_STANDARD_ID: u32 = 0x7FF;

/// CAN FD line flags, as in a BLF `CAN_FD_MESSAGE_64`: remote request,
/// extended data length (an FD frame), bit-rate switch, error-state indicator.
const FD_FLAG_RTR: u32 = 1 << 4;
const FD_FLAG_EDL: u32 = 1 << 12;
const FD_FLAG_BRS: u32 = 1 << 13;
const FD_FLAG_ESI: u32 = 1 << 14;

/// One CAN event.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// Nanoseconds since the start of the measurement.
    pub time_ns: u64,
    /// The CAN channel, as the file numbers it (from 1).
    pub channel: u16,
    /// Sent rather than received. Always false for error frames.
    pub tx: bool,
    pub kind: RecordKind,
}

/// What a record holds.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordKind {
    Data(DataFrame),
    ErrorFrame,
}

/// A CAN or CAN FD frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataFrame {
    /// The 11- or 29-bit identifier.
    pub id: u32,
    /// True for a 29-bit identifier.
    pub extended: bool,
    /// A remote request: `data` is empty and `dlc` is the length asked for.
    pub remote: bool,
    /// A CAN FD frame.
    pub fd: bool,
    /// CAN FD bit-rate switch.
    pub brs: bool,
    /// CAN FD error-state indicator.
    pub esi: bool,
    /// The data length code (0–15).
    pub dlc: u8,
    pub data: Vec<u8>,
}

/// Everything read from an ASC file.
#[derive(Debug, Clone)]
pub struct AscLog {
    /// When the measurement started, in nanoseconds since 1970 on the
    /// logger's local clock read as if it were UTC (as BLF files store their
    /// start). From the `date` line, else `Begin Triggerblock`; `None` if
    /// neither has a date that can be read.
    pub start_ns: Option<i64>,
    /// The CAN events, sorted by time; events with equal times keep file order.
    pub records: Vec<Record>,
    /// Lines with a time stamp that are not CAN events (LIN, status, …).
    pub other_events: usize,
    /// CAN lines that were skipped, and why.
    pub warnings: Vec<String>,
}

/// How the file writes IDs, DLCs and data bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Base {
    Hex,
    Dec,
}

impl Base {
    fn radix(self) -> u32 {
        match self {
            Base::Hex => 16,
            Base::Dec => 10,
        }
    }
}

/// What one event line turned out to be.
enum Event {
    Can(Record),
    Other,
}

/// Read the ASC file at `path`.
pub fn read_asc(path: impl AsRef<Path>) -> Result<AscLog, AscError> {
    let bytes = std::fs::read(path)?;
    parse_asc(&bytes)
}

/// Read an ASC file held in memory.
///
/// Text that is not UTF-8 (a Windows code-page month name, say) is read
/// leniently; events themselves are plain ASCII.
pub fn parse_asc(bytes: &[u8]) -> Result<AscLog, AscError> {
    let text = String::from_utf8_lossy(bytes);
    let mut base = Base::Hex;
    let mut relative = false;
    let mut header_date = None;
    let mut trigger_date = None;
    // With relative time stamps, each event's time counts from the one before.
    let mut previous_ns = 0u64;
    let mut records = Vec::new();
    let mut other_events = 0usize;
    let mut warnings = Vec::new();
    let mut bad_lines = 0usize;
    let mut first_problem = None;

    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let mut tokens = line.split_whitespace();
        let first = tokens.next().unwrap_or_default();

        let Some(stamp_ns) = parse_seconds(first) else {
            match first.to_ascii_lowercase().as_str() {
                "date" => header_date = date::parse_date(&line[first.len()..]),
                "base" => {
                    let rest: Vec<&str> = tokens.collect();
                    base = match rest.first().map(|b| b.to_ascii_lowercase()).as_deref() {
                        Some("hex") => Base::Hex,
                        Some("dec") => Base::Dec,
                        other => return Err(AscError::BadBase(other.unwrap_or("").to_string())),
                    };
                    if let Some(i) = rest
                        .iter()
                        .position(|t| t.eq_ignore_ascii_case("timestamps"))
                    {
                        relative = rest
                            .get(i + 1)
                            .is_some_and(|t| t.eq_ignore_ascii_case("relative"));
                    }
                }
                // Only the first trigger block's date is used.
                "begin" if trigger_date.is_none() => trigger_date = trigger_block_date(tokens),
                // "internal events logged", "End TriggerBlock", and anything
                // else without a time stamp.
                _ => {}
            }
            continue;
        };

        let time_ns = if relative {
            previous_ns.saturating_add(stamp_ns)
        } else {
            stamp_ns
        };
        previous_ns = time_ns;
        let rest: Vec<&str> = tokens.collect();
        match parse_event(time_ns, &rest, base) {
            Ok(Event::Can(record)) => records.push(record),
            Ok(Event::Other) => other_events += 1,
            Err(problem) => {
                bad_lines += 1;
                if bad_lines <= MAX_LINE_WARNINGS {
                    warnings.push(format!("line {} skipped: {problem}", index + 1));
                }
                first_problem.get_or_insert(problem);
            }
        }
    }

    if bad_lines > MAX_LINE_WARNINGS {
        warnings.push(format!(
            "{} more lines skipped",
            bad_lines - MAX_LINE_WARNINGS
        ));
    }
    if records.is_empty() {
        return Err(AscError::NoCanFrames {
            other_events,
            first_problem,
        });
    }
    // Stable, so events with equal times keep their file order.
    records.sort_by_key(|r| r.time_ns);

    Ok(AscLog {
        start_ns: header_date.or(trigger_date),
        records,
        other_events,
        warnings,
    })
}

/// The date on a `Begin Triggerblock Thu May  1 11:10:43.123 am 2025` line,
/// given the tokens after `Begin`.
fn trigger_block_date<'a>(mut tokens: impl Iterator<Item = &'a str>) -> Option<i64> {
    tokens
        .next()
        .filter(|t| t.eq_ignore_ascii_case("triggerblock"))?;
    date::parse_date(&tokens.collect::<Vec<_>>().join(" "))
}

/// The tokens of an event line after its time stamp.
fn parse_event(time_ns: u64, tokens: &[&str], base: Base) -> Result<Event, String> {
    match tokens {
        [channel, rest @ ..] if is_number(channel) => {
            let channel = parse_channel(channel)?;
            match rest {
                [error, ..] if error.eq_ignore_ascii_case("errorframe") => Ok(Event::Can(Record {
                    time_ns,
                    channel,
                    tx: false,
                    kind: RecordKind::ErrorFrame,
                })),
                // A frame: an ID, then the direction. Anything else on a
                // numbered channel ("Statistic:", …) is some other event.
                [id, dir, rest @ ..] if is_id(id, base) && is_direction(dir) => {
                    if *dir == "TxRq" {
                        return Ok(Event::Other);
                    }
                    let frame = parse_classic(id, rest, base)?;
                    Ok(Event::Can(Record {
                        time_ns,
                        channel,
                        tx: *dir == "Tx",
                        kind: RecordKind::Data(frame),
                    }))
                }
                _ => Ok(Event::Other),
            }
        }
        [canfd, channel, dir, rest @ ..] if *canfd == "CANFD" && is_number(channel) => {
            let channel = parse_channel(channel)?;
            if !is_direction(dir) {
                return Err(format!("'{dir}' is not a direction (Rx or Tx)"));
            }
            if *dir == "TxRq" {
                return Ok(Event::Other);
            }
            if rest
                .first()
                .is_some_and(|t| t.eq_ignore_ascii_case("errorframe"))
            {
                return Ok(Event::Can(Record {
                    time_ns,
                    channel,
                    tx: false,
                    kind: RecordKind::ErrorFrame,
                }));
            }
            let frame = parse_fd(rest, base)?;
            Ok(Event::Can(Record {
                time_ns,
                channel,
                tx: *dir == "Tx",
                kind: RecordKind::Data(frame),
            }))
        }
        _ => Ok(Event::Other),
    }
}

/// A classic CAN line after the direction:
/// `d <dlc> <bytes…> [Length = … BitCount = … ID = …]` or `r [<dlc>]`.
fn parse_classic(id: &str, tokens: &[&str], base: Base) -> Result<DataFrame, String> {
    let (id, extended) = parse_id(id, base)?;
    let frame = |remote, dlc, data| DataFrame {
        id,
        extended,
        remote,
        fd: false,
        brs: false,
        esi: false,
        dlc,
        data,
    };
    match tokens {
        [kind, rest @ ..] if kind.eq_ignore_ascii_case("r") => {
            let dlc = match rest.first() {
                Some(t) => parse_dlc(t, base).unwrap_or(0),
                None => 0,
            };
            Ok(frame(true, dlc, Vec::new()))
        }
        [kind, dlc, rest @ ..] if kind.eq_ignore_ascii_case("d") => {
            let dlc = parse_dlc(dlc, base)?;
            // A classic frame carries at most 8 bytes, whatever the DLC says.
            let data = take_bytes(rest, usize::from(dlc).min(8), base)?;
            Ok(frame(false, dlc, data))
        }
        [kind] if kind.eq_ignore_ascii_case("d") => Err("the line ends before the DLC".to_string()),
        [kind, ..] => Err(format!("'{kind}' is neither 'd' (data) nor 'r' (remote)")),
        [] => Err("the line ends after the direction".to_string()),
    }
}

/// A CAN FD line after the direction:
/// `<id> [<name>] <brs> <esi> <dlc> <length> <bytes…> <duration> <bits> <flags> …`.
fn parse_fd(tokens: &[&str], base: Base) -> Result<DataFrame, String> {
    let (id_token, rest) = tokens
        .split_first()
        .ok_or("the line ends after the direction")?;
    let (id, extended) = parse_id(id_token, base)?;
    // The symbolic name is left out when the writer had no database.
    let rest = match rest.first() {
        Some(&("0" | "1")) => rest,
        Some(_) => &rest[1..],
        None => rest,
    };
    let [brs, esi, dlc, length, rest @ ..] = rest else {
        return Err("the line ends before the data length".to_string());
    };
    let brs = parse_bit(brs)?;
    let esi = parse_bit(esi)?;
    let dlc = parse_dlc(dlc, base)?;
    let length: usize = length
        .parse()
        .map_err(|_| format!("'{length}' is not a data length"))?;
    if length > 64 {
        return Err(format!("{length} bytes is too long for a CAN FD frame"));
    }
    let data = take_bytes(rest, length, base)?;

    // After the data: duration, bit count, then flags. The flags say whether
    // the frame really is CAN FD (CANoe writes classic frames on a CAN FD
    // channel the same way) and whether it is a remote request.
    let flags = rest
        .get(length + 2)
        .and_then(|f| u32::from_str_radix(f, 16).ok());
    let (fd, remote) = match flags {
        Some(flags) => (flags & FD_FLAG_EDL != 0, flags & FD_FLAG_RTR != 0),
        None => (true, false),
    };
    let fd_bit = |bit: bool, flag: u32| bit || flags.is_some_and(|f| f & flag != 0);
    Ok(DataFrame {
        id,
        extended,
        remote,
        fd,
        brs: fd && fd_bit(brs, FD_FLAG_BRS),
        esi: fd && fd_bit(esi, FD_FLAG_ESI),
        dlc,
        data: if remote { Vec::new() } else { data },
    })
}

/// A time stamp in seconds, e.g. `0.334048000` or `12.5`, as nanoseconds.
fn parse_seconds(token: &str) -> Option<u64> {
    let (seconds, fraction) = token.split_once('.')?;
    if seconds.is_empty() || !seconds.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let seconds: u64 = seconds.parse().ok()?;
    let below = decimal_ns(fraction, 1_000_000_000)?;
    seconds.checked_mul(1_000_000_000)?.checked_add(below)
}

/// Decimal digits after a point, as a fraction of `unit_ns`, truncated to
/// whole nanoseconds. `""` is 0.
pub(crate) fn decimal_ns(digits: &str, unit_ns: u64) -> Option<u64> {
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
        ns += u64::from(b - b'0') * scale;
    }
    Some(ns)
}

fn is_number(token: &str) -> bool {
    !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit())
}

fn is_direction(token: &str) -> bool {
    matches!(token, "Rx" | "Tx" | "TxRq")
}

/// Whether `token` looks like a CAN ID: digits of the base, maybe with `x`.
fn is_id(token: &str, base: Base) -> bool {
    let digits = token.strip_suffix(['x', 'X']).unwrap_or(token);
    !digits.is_empty() && digits.chars().all(|c| c.is_digit(base.radix()))
}

fn parse_channel(token: &str) -> Result<u16, String> {
    token
        .parse()
        .map_err(|_| format!("channel '{token}' is out of range"))
}

/// A CAN ID; a trailing `x` marks a 29-bit one.
fn parse_id(token: &str, base: Base) -> Result<(u32, bool), String> {
    let (digits, extended) = match token.strip_suffix(['x', 'X']) {
        Some(digits) => (digits, true),
        None => (token, false),
    };
    let id = u32::from_str_radix(digits, base.radix())
        .map_err(|_| format!("'{token}' is not a CAN ID"))?;
    let max = if extended { MAX_ID } else { MAX_STANDARD_ID };
    if id > max {
        return Err(format!("CAN ID '{token}' is out of range"));
    }
    Ok((id, extended))
}

fn parse_dlc(token: &str, base: Base) -> Result<u8, String> {
    match u8::from_str_radix(token, base.radix()) {
        Ok(dlc) if dlc <= 15 => Ok(dlc),
        _ => Err(format!("'{token}' is not a DLC (0-15)")),
    }
}

fn parse_bit(token: &str) -> Result<bool, String> {
    match token {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(format!("'{token}' is not 0 or 1")),
    }
}

fn parse_byte(token: &str, base: Base) -> Result<u8, String> {
    let max_len = if base == Base::Hex { 2 } else { 3 };
    if (1..=max_len).contains(&token.len())
        && let Ok(b) = u8::from_str_radix(token, base.radix())
    {
        return Ok(b);
    }
    Err(format!("'{token}' is not a data byte"))
}

/// The first `count` tokens as data bytes; what follows them is other fields.
fn take_bytes(tokens: &[&str], count: usize, base: Base) -> Result<Vec<u8>, String> {
    if tokens.len() < count {
        return Err(format!(
            "expected {count} data bytes, found {}",
            tokens.len()
        ));
    }
    tokens[..count]
        .iter()
        .map(|t| parse_byte(t, base))
        .collect()
}
