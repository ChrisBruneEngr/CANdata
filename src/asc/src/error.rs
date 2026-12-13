//! Errors returned while reading an ASC file.

use std::fmt;

/// Why an ASC file could not be read.
#[derive(Debug)]
pub enum AscError {
    /// The file could not be read from disk.
    Io(std::io::Error),
    /// The `base` line names something other than `hex` or `dec`.
    BadBase(String),
    /// The file holds no CAN or CAN FD frame and no error frame.
    NoCanFrames {
        /// Lines with a time stamp that are some other event (LIN, status, …).
        other_events: usize,
        /// Why the first rejected CAN line was rejected, if there was one.
        first_problem: Option<String>,
    },
}

impl fmt::Display for AscError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AscError::Io(e) => write!(f, "could not read the file: {e}"),
            AscError::BadBase(b) => write!(
                f,
                "the header says 'base {b}'; only hex and dec number bases are known"
            ),
            AscError::NoCanFrames {
                first_problem: Some(p),
                ..
            } => write!(f, "no line of the file could be read as a CAN frame ({p})"),
            AscError::NoCanFrames {
                other_events: 0, ..
            } => write!(f, "the ASC file holds no CAN frames"),
            AscError::NoCanFrames { other_events, .. } => write!(
                f,
                "the ASC file holds no CAN frames, only {other_events} other events \
                 (LIN, status or similar), which can't be opened"
            ),
        }
    }
}

impl std::error::Error for AscError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            AscError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for AscError {
    fn from(e: std::io::Error) -> Self {
        AscError::Io(e)
    }
}
