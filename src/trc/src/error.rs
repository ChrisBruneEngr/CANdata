//! Errors returned while reading a trace file.

use std::fmt;

/// Why a trace file could not be read.
#[derive(Debug)]
pub enum TrcError {
    /// The file could not be read from disk.
    Io(std::io::Error),
    /// `$FILEVERSION` names a version this reader does not know.
    UnsupportedVersion(String),
    /// The header contradicts itself or the format, e.g. a bad `$COLUMNS` list.
    BadHeader(String),
    /// Not one line of the file could be read as a trace record.
    NoRecords {
        /// Why the first rejected line was rejected, if any line was tried.
        first_problem: Option<String>,
    },
}

impl fmt::Display for TrcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrcError::Io(e) => write!(f, "could not read the file: {e}"),
            TrcError::UnsupportedVersion(v) => write!(
                f,
                "trace file version {v} is not supported; versions 1.0 to 1.3, 2.0, 2.1 and 3.0 \
                 can be opened"
            ),
            TrcError::BadHeader(m) => write!(f, "damaged or unexpected trace file header: {m}"),
            TrcError::NoRecords {
                first_problem: None,
            } => write!(f, "the trace file holds no messages"),
            TrcError::NoRecords {
                first_problem: Some(p),
            } => write!(
                f,
                "no line of the file could be read as a trace message ({p})"
            ),
        }
    }
}

impl std::error::Error for TrcError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TrcError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for TrcError {
    fn from(e: std::io::Error) -> Self {
        TrcError::Io(e)
    }
}
