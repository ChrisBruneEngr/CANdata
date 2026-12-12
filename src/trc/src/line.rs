//! Reading one record line, in the fixed layouts of versions 1.x and in the
//! `$COLUMNS` layouts of versions 2.0 and later.
//!
//! Each function returns why a line was rejected as a sentence fragment
//! rather than an error type: the caller only reports it.

use crate::header::{Column, fraction_ns};
use crate::{BusError, DataFrame, FileVersion, Record, RecordKind, XlFrame};

/// Payload length for each CAN FD DLC value.
const FD_LENGTHS: [u16; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];

/// The largest 29-bit identifier.
const MAX_ID: u32 = 0x1FFF_FFFF;

/// The largest 11-bit identifier.
const MAX_STANDARD_ID: u32 = 0x7FF;

/// The ID version 1.x writes on error warning lines.
const WARNING_ID: u32 = 0xFFFF_FFFF;

type LineResult<T> = Result<T, String>;

/// Blank-separated tokens of a line, keeping the position so the free text
/// of an `EV` record can be taken whole.
struct Tokens<'a> {
    line: &'a str,
    pos: usize,
}

impl<'a> Tokens<'a> {
    fn new(line: &'a str) -> Self {
        Tokens { line, pos: 0 }
    }

    fn next(&mut self) -> Option<&'a str> {
        let rest = &self.line[self.pos..];
        let start = self.pos + (rest.len() - rest.trim_start().len());
        let rest = &self.line[start..];
        if rest.is_empty() {
            self.pos = start;
            return None;
        }
        let len = rest.find(char::is_whitespace).unwrap_or(rest.len());
        self.pos = start + len;
        Some(&self.line[start..start + len])
    }

    fn expect(&mut self, what: &str) -> LineResult<&'a str> {
        self.next()
            .ok_or_else(|| format!("the line ends before the {what}"))
    }

    /// Everything not yet read, without the blanks around it.
    fn remainder(&self) -> &'a str {
        self.line[self.pos..].trim()
    }

    fn rest(mut self) -> Vec<&'a str> {
        std::iter::from_fn(move || self.next()).collect()
    }
}

/// A line of a version 1.0 to 1.3 file:
///
/// ```text
/// 1.0:   1)        1841        0001 8 00 00 00 00 00 00 00 00
/// 1.1:   1)       1059.9 Rx    0300 7 00 00 00 00 04 00 00
/// 1.2:   1)     1059.900 1 Rx  0300 7 00 00 00 00 04 00 00
/// 1.3:   1)     1059.900 1 Rx  0300 - 7 00 00 00 00 04 00 00
/// ```
pub(crate) fn parse_fixed_line(line: &str, version: FileVersion) -> LineResult<Record> {
    let mut t = Tokens::new(line);
    let number = t.expect("message number")?;
    check_number(number.strip_suffix(')').unwrap_or(number))?;
    let time_ns = parse_offset(t.expect("time offset")?)?;
    let bus = if version >= FileVersion::V1_2 {
        parse_bus(t.expect("bus")?)?
    } else {
        None
    };
    let type_token = if version >= FileVersion::V1_1 {
        Some(t.expect("message type")?)
    } else {
        None
    };
    let id_token = t.expect("ID")?;
    if version >= FileVersion::V1_3 {
        t.expect("reserved column")?;
    }
    let dlc = parse_decimal(t.expect("data length code")?, "data length code")?;
    let rest = t.rest();

    let record = |tx: bool, kind: RecordKind| Record {
        time_ns,
        bus,
        tx,
        kind,
    };
    // In 1.0 there is no type column: an error frame's data starts with
    // "ERROR" and a warning has the ID FFFFFFFF.
    let type_token = type_token.unwrap_or_else(|| {
        if rest.first() == Some(&"ERROR") {
            "ERROR"
        } else if parse_hex(id_token, u32::MAX.into()).ok() == Some(u64::from(WARNING_ID)) {
            "Warng"
        } else {
            "Rx"
        }
    });

    match type_token {
        "Rx" | "Tx" => {
            let (id, extended) = parse_id(id_token)?;
            let remote = rest.first() == Some(&"RTR");
            let data = if remote {
                if rest.len() > 1 {
                    return Err(format!("unexpected '{}' after RTR", rest[1]));
                }
                Vec::new()
            } else {
                take_bytes(&rest, usize::from(dlc))?
            };
            Ok(record(
                type_token == "Tx",
                RecordKind::Data(DataFrame {
                    id,
                    extended,
                    remote,
                    fd: false,
                    brs: false,
                    esi: false,
                    dlc,
                    data,
                }),
            ))
        }
        "Error" | "ERROR" => {
            // The ID holds the error type; the data: direction, position, RX
            // and TX error counters.
            let kind = parse_hex(id_token, 0xFFFF)? as u8;
            let data = if type_token == "ERROR" {
                rest.get(1..).unwrap_or_default()
            } else {
                &rest[..]
            };
            let b = leading_bytes(data, 4, "error frame")?;
            Ok(record(
                b[0] == 0,
                RecordKind::ErrorFrame(BusError {
                    kind,
                    position: b[1],
                    rx_errors: b[2],
                    tx_errors: b[3],
                    source: None,
                }),
            ))
        }
        "Warng" => {
            // 2 or 4 code bytes, then "--" fillers and flag names, ignored.
            let bytes: Vec<u8> = rest.iter().map_while(|t| parse_byte(t).ok()).collect();
            if bytes.is_empty() || bytes.len() > 4 {
                return Err("an error warning needs a 2- or 4-byte code".to_string());
            }
            let code = bytes.iter().fold(0u32, |acc, &b| (acc << 8) | u32::from(b));
            Ok(record(false, RecordKind::ErrorWarning(code)))
        }
        other => Err(format!("unknown message type '{other}'")),
    }
}

/// The fields of a version 2.0+ line before the data column.
#[derive(Default)]
struct Fields<'a> {
    time_ns: u64,
    kind: &'a str,
    bus: Option<u8>,
    id: Option<&'a str>,
    tx: bool,
    vcid: Option<u8>,
    sdt: Option<u8>,
    af: Option<u32>,
    rrs: Option<bool>,
    sec: Option<bool>,
    length: Option<u16>,
    dlc: Option<u16>,
}

/// A line of a version 2.0, 2.1 or 3.0 file, laid out as `columns` says.
pub(crate) fn parse_column_line(
    line: &str,
    columns: &[Column],
    version: FileVersion,
) -> LineResult<Record> {
    let mut t = Tokens::new(line);
    let mut f = Fields::default();

    for &column in columns {
        if column == Column::Data {
            break;
        }
        // An event's text starts right after its bus, or its type if there
        // is no bus column.
        if f.kind == "EV" && column != Column::Bus {
            break;
        }
        // Version 2.0 leaves the ID and length columns empty for these.
        if version == FileVersion::V2_0
            && matches!(f.kind, "ST" | "ER" | "EC")
            && matches!(column, Column::Id | Column::Length | Column::Dlc)
        {
            continue;
        }
        let token = t.expect(column_name(column))?;
        match column {
            Column::Number => check_number(token)?,
            Column::Offset => f.time_ns = parse_offset(token)?,
            Column::Type => f.kind = token,
            Column::Bus => f.bus = parse_bus(token)?,
            Column::Id => f.id = Some(token),
            Column::Direction => f.tx = parse_direction(token)?,
            Column::Reserved => {}
            Column::Vcid => f.vcid = optional(token, parse_byte)?,
            Column::Sdt => f.sdt = optional(token, parse_byte)?,
            Column::Af => f.af = optional(token, |s| Ok(parse_hex(s, u32::MAX.into())? as u32))?,
            Column::Rrs => f.rrs = optional(token, parse_bit)?,
            Column::Sec => f.sec = optional(token, parse_bit)?,
            Column::Length => f.length = optional(token, |s| parse_decimal(s, "data length"))?,
            Column::Dlc => f.dlc = optional(token, |s| parse_decimal(s, "DLC"))?,
            Column::Data => unreachable!(),
        }
    }

    let record = |tx: bool, kind: RecordKind| Record {
        time_ns: f.time_ns,
        bus: f.bus,
        tx,
        kind,
    };
    if f.kind == "EV" {
        return Ok(record(false, RecordKind::Event(t.remainder().to_string())));
    }
    let data = t.rest();

    match f.kind {
        "DT" | "FD" | "FB" | "FE" | "BI" | "RR" => {
            let (id, extended) = parse_id(f.id.ok_or("a data frame needs an ID")?)?;
            let fd = matches!(f.kind, "FD" | "FB" | "FE" | "BI");
            let remote = f.kind == "RR";
            let (length, dlc) = match (f.length, f.dlc) {
                (Some(length), Some(dlc)) => (length, dlc),
                (Some(length), None) if fd => (length, fd_dlc_for(length)?),
                (Some(length), None) => (length, length),
                (None, Some(dlc)) if fd => (fd_length(dlc)?, dlc),
                (None, Some(dlc)) => (dlc, dlc),
                (None, None) => return Err("the data length is missing".to_string()),
            };
            let data = if remote {
                if let Some(extra) = data.first() {
                    return Err(format!("unexpected '{extra}' in a remote request"));
                }
                Vec::new()
            } else {
                take_bytes(&data, usize::from(length))?
            };
            Ok(record(
                f.tx,
                RecordKind::Data(DataFrame {
                    id,
                    extended,
                    remote,
                    fd,
                    brs: matches!(f.kind, "FB" | "BI"),
                    esi: matches!(f.kind, "FE" | "BI"),
                    dlc,
                    data,
                }),
            ))
        }
        "XL" => {
            let id = f.id.ok_or("a CAN XL frame needs a priority ID")?;
            let priority_id = parse_hex(id, MAX_STANDARD_ID.into())? as u16;
            // A CAN XL DLC is the byte count minus one.
            let length = match (f.length, f.dlc) {
                (Some(length), _) => length,
                (None, Some(dlc)) => dlc + 1,
                (None, None) => return Err("the data length is missing".to_string()),
            };
            Ok(record(
                f.tx,
                RecordKind::Xl(XlFrame {
                    priority_id,
                    vcid: f.vcid,
                    sdt: f.sdt,
                    af: f.af,
                    rrs: f.rrs,
                    sec: f.sec,
                    data: take_bytes(&data, usize::from(length))?,
                }),
            ))
        }
        "ER" | "EN" | "PE" => {
            let n = if f.kind == "PE" { 6 } else { 5 };
            let b = leading_bytes(&data, n, "error record")?;
            let error = BusError {
                kind: b[0],
                position: b[2],
                rx_errors: b[3],
                tx_errors: b[4],
                source: (f.kind == "PE").then(|| b[5]),
            };
            let kind = match f.kind {
                "ER" => RecordKind::ErrorFrame(error),
                "EN" => RecordKind::ErrorNotification(error),
                _ => RecordKind::ProtocolException(error),
            };
            Ok(record(b[1] == 0, kind))
        }
        "OF" => {
            let b = leading_bytes(&data, 3, "overload frame")?;
            Ok(record(
                b[0] == 0,
                RecordKind::OverloadFrame {
                    position: b[1],
                    source: b[2],
                },
            ))
        }
        "ST" => {
            let b = leading_bytes(&data, 4, "hardware status")?;
            let code = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
            Ok(record(f.tx, RecordKind::HardwareStatus(code)))
        }
        "EC" => {
            let b = leading_bytes(&data, 2, "error counter change")?;
            Ok(record(
                f.tx,
                RecordKind::ErrorCounters { rx: b[0], tx: b[1] },
            ))
        }
        "" => Err("the message type is missing".to_string()),
        other => Err(format!("unknown message type '{other}'")),
    }
}

fn column_name(column: Column) -> &'static str {
    match column {
        Column::Number => "message number",
        Column::Offset => "time offset",
        Column::Type => "message type",
        Column::Bus => "bus",
        Column::Id => "ID",
        Column::Direction => "direction",
        Column::Reserved => "reserved column",
        Column::Vcid => "VCID",
        Column::Sdt => "SDT",
        Column::Af => "AF",
        Column::Rrs => "RRS",
        Column::Sec => "SEC",
        Column::Length => "data length",
        Column::Dlc => "DLC",
        Column::Data => "data",
    }
}

fn check_number(token: &str) -> LineResult<()> {
    if !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
        Ok(())
    } else {
        Err(format!("'{token}' is not a message number"))
    }
}

/// A time offset in milliseconds, e.g. `1841`, `1059.9` or `1059.900`.
fn parse_offset(token: &str) -> LineResult<u64> {
    let bad = || format!("'{token}' is not a time offset");
    let (ms, fraction) = token.split_once('.').unwrap_or((token, ""));
    if ms.is_empty() || !ms.bytes().all(|b| b.is_ascii_digit()) {
        return Err(bad());
    }
    let ms: u64 = ms.parse().map_err(|_| bad())?;
    let below_ms = fraction_ns(fraction, 1_000_000).ok_or_else(bad)? as u64;
    ms.checked_mul(1_000_000)
        .and_then(|ns| ns.checked_add(below_ms))
        .ok_or_else(bad)
}

/// A bus number, or `-` for none.
fn parse_bus(token: &str) -> LineResult<Option<u8>> {
    optional(token, |s| {
        s.parse::<u8>()
            .map_err(|_| format!("'{s}' is not a bus number"))
    })
}

fn parse_direction(token: &str) -> LineResult<bool> {
    match token {
        "Rx" => Ok(false),
        "Tx" => Ok(true),
        _ => Err(format!("'{token}' is not a direction (Rx or Tx)")),
    }
}

fn parse_bit(token: &str) -> LineResult<bool> {
    match token {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(format!("'{token}' is not 0 or 1")),
    }
}

/// `-` as `None`, anything else through `parse`.
fn optional<T>(token: &str, parse: impl Fn(&str) -> LineResult<T>) -> LineResult<Option<T>> {
    if token == "-" {
        Ok(None)
    } else {
        parse(token).map(Some)
    }
}

fn parse_decimal(token: &str, what: &str) -> LineResult<u16> {
    if !token.is_empty() && token.bytes().all(|b| b.is_ascii_digit()) {
        token
            .parse()
            .map_err(|_| format!("{what} '{token}' is too large"))
    } else {
        Err(format!("'{token}' is not a {what}"))
    }
}

/// Hex digits, no larger than `max`.
fn parse_hex(token: &str, max: u64) -> LineResult<u64> {
    let bad = || format!("'{token}' is not a hex number");
    if token.is_empty() || token.len() > 16 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad());
    }
    let value = u64::from_str_radix(token, 16).map_err(|_| bad())?;
    if value > max {
        return Err(format!("'{token}' is out of range"));
    }
    Ok(value)
}

/// A CAN ID. Files write 11-bit IDs with 3 or 4 digits and 29-bit IDs with 8,
/// so the digit count marks an extended ID even when its value is small.
fn parse_id(token: &str) -> LineResult<(u32, bool)> {
    if token == "-" {
        return Err("a data frame needs an ID".to_string());
    }
    let id = parse_hex(token, MAX_ID.into())? as u32;
    Ok((id, token.len() > 4 || id > MAX_STANDARD_ID))
}

/// One data byte: one or two hex digits.
fn parse_byte(token: &str) -> LineResult<u8> {
    if (1..=2).contains(&token.len())
        && let Ok(b) = u8::from_str_radix(token, 16)
    {
        return Ok(b);
    }
    Err(format!("'{token}' is not a data byte"))
}

/// Exactly `count` data bytes, and nothing after them.
fn take_bytes(tokens: &[&str], count: usize) -> LineResult<Vec<u8>> {
    if tokens.len() < count {
        return Err(format!(
            "expected {count} data bytes, found {}",
            tokens.len()
        ));
    }
    if let Some(extra) = tokens.get(count) {
        return Err(format!("unexpected '{extra}' after {count} data bytes"));
    }
    tokens.iter().map(|t| parse_byte(t)).collect()
}

/// The first `count` data bytes; anything after them is left alone.
fn leading_bytes(tokens: &[&str], count: usize, what: &str) -> LineResult<Vec<u8>> {
    if tokens.len() < count {
        return Err(format!(
            "a {what} needs {count} data bytes, found {}",
            tokens.len()
        ));
    }
    tokens[..count].iter().map(|t| parse_byte(t)).collect()
}

fn fd_length(dlc: u16) -> LineResult<u16> {
    FD_LENGTHS
        .get(usize::from(dlc))
        .copied()
        .ok_or_else(|| format!("CAN FD DLC {dlc} is out of range (0-15)"))
}

/// The DLC of a CAN FD payload of `length` bytes.
fn fd_dlc_for(length: u16) -> LineResult<u16> {
    FD_LENGTHS
        .iter()
        .position(|&l| l == length)
        .map(|dlc| dlc as u16)
        .ok_or_else(|| format!("{length} bytes is not a CAN FD frame length"))
}
