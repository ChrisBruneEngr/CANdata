//! Reads PEAK PCAN trace (`.trc`) files.
//!
//! A trace file is text: a header of comment lines starting with `;`, some
//! holding `$` keywords, then one record per line with columns separated by
//! blanks. PEAK has changed the layout several times. This crate reads every
//! version in PEAK's "PEAK CAN TRC File Format" document:
//!
//! - 1.0 to 1.3: fixed columns, which each version extends (type, bus, reserved);
//! - 2.0 and 2.1: columns named by `$COLUMNS`; CAN FD, status and error records;
//! - 3.0: CAN XL and further optional columns.
//!
//! A line that can't be read is skipped and reported in [`TrcLog::warnings`];
//! the file fails only when its header is unusable or no line can be read.

mod error;
mod header;
mod line;

#[cfg(test)]
mod tests;

pub use error::TrcError;

use header::Column;
use std::fmt;
use std::path::Path;

/// Most per-line problems listed in [`TrcLog::warnings`]; the rest are counted.
const MAX_LINE_WARNINGS: usize = 20;

/// A trace file format version, as `$FILEVERSION` gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileVersion {
    pub major: u8,
    pub minor: u8,
}

impl FileVersion {
    pub const V1_0: FileVersion = FileVersion { major: 1, minor: 0 };
    pub const V1_1: FileVersion = FileVersion { major: 1, minor: 1 };
    pub const V1_2: FileVersion = FileVersion { major: 1, minor: 2 };
    pub const V1_3: FileVersion = FileVersion { major: 1, minor: 3 };
    pub const V2_0: FileVersion = FileVersion { major: 2, minor: 0 };
    pub const V2_1: FileVersion = FileVersion { major: 2, minor: 1 };
    pub const V3_0: FileVersion = FileVersion { major: 3, minor: 0 };

    /// Every version this crate reads.
    pub const SUPPORTED: [FileVersion; 7] = [
        Self::V1_0,
        Self::V1_1,
        Self::V1_2,
        Self::V1_3,
        Self::V2_0,
        Self::V2_1,
        Self::V3_0,
    ];
}

impl fmt::Display for FileVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)
    }
}

/// One line of the trace.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// Nanoseconds since the start of the trace.
    pub time_ns: u64,
    /// The bus (1–16), when the file has a bus column and the record names one.
    pub bus: Option<u8>,
    /// Sent rather than received. For error, overload and protocol-exception
    /// records: the error occurred while sending.
    pub tx: bool,
    pub kind: RecordKind,
}

/// What a record holds.
#[derive(Debug, Clone, PartialEq)]
pub enum RecordKind {
    /// A classic CAN, CAN FD or J1939 data frame, or a remote request.
    Data(DataFrame),
    /// A CAN XL data frame (version 3.0, type `XL`).
    Xl(XlFrame),
    /// An error frame (`ER`, or `Error` / `ERROR` in version 1.x).
    ErrorFrame(BusError),
    /// An error notification (`EN`, version 3.0).
    ErrorNotification(BusError),
    /// A protocol exception (`PE`, version 3.0). `source` is set.
    ProtocolException(BusError),
    /// An overload frame (`OF`, version 3.0).
    OverloadFrame {
        /// Where in the previous frame the overload was triggered.
        position: u8,
        /// 0: the CAN bus; 1: an error generator.
        source: u8,
    },
    /// A version 1.x error warning: ID `FFFFFFFF`, a bit set of flags such as
    /// `0x04` BUSLIGHT.
    ErrorWarning(u32),
    /// A hardware status change (`ST`): a bit set of flags such as `0x08`
    /// BUSWARNING.
    HardwareStatus(u32),
    /// The controller's error counters went down (`EC`).
    ErrorCounters { rx: u8, tx: u8 },
    /// User-defined text (`EV`).
    Event(String),
}

/// A CAN, CAN FD or J1939 frame.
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
    /// The data length code: the byte count for classic CAN and J1939
    /// (J1939 transport messages reach 1785), 0–15 for CAN FD.
    pub dlc: u16,
    pub data: Vec<u8>,
}

/// A CAN XL frame. The optional fields are `None` where the file leaves the
/// column out or writes `-`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XlFrame {
    /// The 11-bit priority ID.
    pub priority_id: u16,
    /// Virtual CAN network ID.
    pub vcid: Option<u8>,
    /// SDU type.
    pub sdt: Option<u8>,
    /// Acceptance field.
    pub af: Option<u32>,
    /// Remote request substitution.
    pub rrs: Option<bool>,
    /// Simple extended content.
    pub sec: Option<bool>,
    pub data: Vec<u8>,
}

/// The fields shared by error frames, error notifications and protocol
/// exceptions. The direction is in [`Record::tx`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusError {
    /// 1 bit error, 2 form error, 4 stuff error, 8 other error.
    pub kind: u8,
    /// The position in the bit stream, e.g. 10 for the data field.
    pub position: u8,
    pub rx_errors: u8,
    pub tx_errors: u8,
    /// Protocol exceptions only: 0 the CAN bus, 1 an error generator.
    pub source: Option<u8>,
}

/// Everything read from a trace file.
#[derive(Debug, Clone)]
pub struct TrcLog {
    /// The format version: `$FILEVERSION`, or 1.0 when there is none.
    pub version: FileVersion,
    /// When the trace started, in nanoseconds since 1970 on the logger's
    /// local clock read as if it were UTC (as BLF files store their start).
    /// From `$STARTTIME`, else the `Start time:` comment; `None` if neither.
    pub start_ns: Option<i64>,
    /// The records, sorted by time; records with equal times keep file order.
    pub records: Vec<Record>,
    /// Lines that were skipped, and why.
    pub warnings: Vec<String>,
}

/// Read the trace file at `path`.
pub fn read_trc(path: impl AsRef<Path>) -> Result<TrcLog, TrcError> {
    let bytes = std::fs::read(path)?;
    parse_trc(&bytes)
}

/// Read a trace file held in memory.
///
/// Text that is not UTF-8 (a Windows code-page path in a comment, say) is
/// read leniently; records themselves are plain ASCII.
pub fn parse_trc(bytes: &[u8]) -> Result<TrcLog, TrcError> {
    let text = String::from_utf8_lossy(bytes);
    let mut version: Option<FileVersion> = None;
    let mut columns: Option<Vec<Column>> = None;
    let mut start_keyword = None;
    let mut start_comment = None;
    let mut records = Vec::new();
    let mut warnings = Vec::new();
    let mut bad_lines = 0usize;
    let mut first_problem = None;

    for (index, raw) in text.lines().enumerate() {
        let line_no = index + 1;
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(comment) = line.strip_prefix(';') {
            let comment = comment.trim();
            if let Some(keyword) = comment.strip_prefix('$') {
                let (name, value) = keyword.split_once('=').unwrap_or((keyword, ""));
                match name.trim() {
                    "FILEVERSION" => version = Some(header::parse_version(value.trim())?),
                    "STARTTIME" => start_keyword = header::parse_start_time(value.trim()),
                    "COLUMNS" => {
                        let v = version.unwrap_or(FileVersion::V1_0);
                        if v < FileVersion::V2_0 {
                            return Err(TrcError::BadHeader(format!(
                                "$COLUMNS appears in a version {v} file"
                            )));
                        }
                        columns = Some(header::parse_columns(value.trim(), v)?);
                    }
                    _ => {}
                }
            } else if start_comment.is_none() {
                start_comment = header::parse_start_comment(comment);
            }
            continue;
        }

        let v = *version.get_or_insert(FileVersion::V1_0);
        let parsed = if v >= FileVersion::V2_0 {
            let columns = columns.get_or_insert_with(|| {
                warnings.push(format!(
                    "the header has no $COLUMNS line; reading the columns version {v} files \
                     usually have"
                ));
                header::default_columns(v)
            });
            line::parse_column_line(line, columns, v)
        } else {
            line::parse_fixed_line(line, v)
        };
        match parsed {
            Ok(record) => records.push(record),
            Err(problem) => {
                bad_lines += 1;
                if bad_lines <= MAX_LINE_WARNINGS {
                    warnings.push(format!("line {line_no} skipped: {problem}"));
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
        return Err(TrcError::NoRecords { first_problem });
    }
    // Stable, so records with equal times keep their file order.
    records.sort_by_key(|r| r.time_ns);

    Ok(TrcLog {
        version: version.unwrap_or(FileVersion::V1_0),
        start_ns: start_keyword.or(start_comment),
        records,
        warnings,
    })
}
