//! Errors returned while reading an MDF file.

use std::fmt;

/// Why an MDF file could not be read.
#[derive(Debug)]
pub enum Mf4Error {
    /// The file could not be read from disk.
    Io(std::io::Error),
    /// The file does not start with an MDF identification block.
    NotMdf,
    /// The file is MDF, but not version 4 (the number is e.g. 330 for 3.30).
    UnsupportedVersion(u16),
    /// The logger never finalized the file, so its record counts can't be trusted.
    NotFinalized,
    /// The file's structure is damaged or contradicts itself.
    Malformed(String),
    /// The file uses an MDF feature this reader does not handle.
    Unsupported(String),
    /// The file is valid MDF 4 but holds no raw CAN frame groups.
    NoCanFrames,
}

impl fmt::Display for Mf4Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Mf4Error::Io(e) => write!(f, "could not read the file: {e}"),
            Mf4Error::NotMdf => write!(f, "not an MDF file (it does not start with 'MDF')"),
            Mf4Error::UnsupportedVersion(v) => write!(
                f,
                "MDF version {}.{:02} is not supported; only MDF 4 files can be opened",
                v / 100,
                v % 100
            ),
            Mf4Error::NotFinalized => write!(
                f,
                "the logger did not finalize this file; finalize it (for example by saving it \
                 in asammdf) and open it again"
            ),
            Mf4Error::Malformed(m) => write!(f, "damaged or unexpected MDF data: {m}"),
            Mf4Error::Unsupported(m) => write!(f, "unsupported MDF feature: {m}"),
            Mf4Error::NoCanFrames => write!(
                f,
                "the file holds no raw CAN frames (CAN_DataFrame groups); files with only \
                 decoded signals can't be opened"
            ),
        }
    }
}

impl std::error::Error for Mf4Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Mf4Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for Mf4Error {
    fn from(e: std::io::Error) -> Self {
        Mf4Error::Io(e)
    }
}

pub(crate) fn malformed(message: impl Into<String>) -> Mf4Error {
    Mf4Error::Malformed(message.into())
}
