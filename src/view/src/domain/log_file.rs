//! Opening a log file of any supported format.
//!
//! The app works on `BlfResult`s. A BLF file is read as one directly; an MDF 4
//! (`.mf4`) bus log is read by the `mf4` crate and its CAN frames turned into
//! the same CAN message objects a BLF file holds, so everything after loading
//! treats both formats alike.

use crate::rendering::message::CAN_ID_EXTENDED_FLAG;
use blf::{
    BlfParseError, BlfResult, CanFdMessage64, CanMessage, FileStatistics, LogObject, ObjectHeader,
    ObjectType, SystemTime, read_blf_from_file,
};
use chrono::{DateTime, Datelike, Timelike};
use std::path::Path;

/// Extensions offered in the Open dialogs.
pub const DIALOG_EXTENSIONS: &[&str] = &["blf", "bin", "mf4", "mdf"];

/// Extensions accepted when files or folders are dropped on the window.
pub const DROP_EXTENSIONS: &[&str] = &["blf", "mf4", "mdf"];

/// Extensions read as MDF rather than BLF.
const MDF_EXTENSIONS: &[&str] = &["mf4", "mdf"];

/// CAN FD message flags (BLF `CAN_FD_MESSAGE_64`): EDL, BRS and ESI.
const FD_FLAG_EDL: u32 = 1 << 12;
const FD_FLAG_BRS: u32 = 1 << 13;
const FD_FLAG_ESI: u32 = 1 << 14;

/// Whether the path's extension is one of `extensions`, ignoring case.
pub fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| extensions.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

/// Read a BLF or MDF 4 log file.
pub fn read_log_file(path: &Path) -> anyhow::Result<BlfResult> {
    if has_extension(path, MDF_EXTENSIONS) {
        let bytes_total = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        let log = mf4::read_can_log(path).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(can_log_to_blf_result(log, bytes_total))
    } else {
        read_blf_from_file(path).map_err(|e| anyhow::Error::msg(format!("{e:?}")))
    }
}

/// Turn the frames of an MDF file into the result a BLF file of the same
/// recording would give.
///
/// The start time keeps whole milliseconds, as a BLF header does; the rest of
/// the start is added to every message's time, so absolute times stay exact.
pub fn can_log_to_blf_result(log: mf4::CanLog, bytes_total: u64) -> BlfResult {
    let wall_ns = log.start.wall_clock_ns();
    let (measurement_start_time, sub_ms_ns) = system_time_from_ns(wall_ns);

    let objects: Vec<LogObject> = log
        .frames
        .into_iter()
        .map(|frame| {
            let relative_ns = (frame.time * 1e9).round().max(0.0) as u64;
            frame_to_object(frame, sub_ms_ns + relative_ns)
        })
        .collect();

    let last_ns = objects.iter().map(LogObject::timestamp).max().unwrap_or(0);
    let start_ms_ns = wall_ns - sub_ms_ns as i64;
    let (last_object_time, _) =
        system_time_from_ns(start_ms_ns.saturating_add(i64::try_from(last_ns).unwrap_or(0)));

    BlfResult {
        file_stats: FileStatistics {
            statistics_size: 0,
            api_number: 0,
            application_id: 0,
            compression_level: 0,
            application_major: 0,
            application_minor: 0,
            file_size: bytes_total,
            uncompressed_file_size: bytes_total,
            object_count: u32::try_from(objects.len()).unwrap_or(u32::MAX),
            application_build: 0,
            measurement_start_time,
            last_object_time,
        },
        objects,
        errors: log.warnings.into_iter().map(BlfParseError::Message).collect(),
        bytes_total,
        bytes_consumed: bytes_total,
    }
}

/// A time in ns since 1970 as a BLF `SystemTime` (whole milliseconds) plus
/// the nanoseconds below the millisecond it leaves out.
fn system_time_from_ns(ns: i64) -> (SystemTime, u64) {
    let zero = SystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    let Some(dt) = (ns >= 0)
        .then(|| DateTime::from_timestamp(ns / 1_000_000_000, (ns % 1_000_000_000) as u32))
        .flatten()
    else {
        return (zero, 0);
    };
    let nanos = dt.nanosecond() % 1_000_000_000;
    let time = SystemTime {
        year: u16::try_from(dt.year()).unwrap_or(0),
        month: dt.month() as u16,
        day_of_week: dt.weekday().num_days_from_sunday() as u16,
        day: dt.day() as u16,
        hour: dt.hour() as u16,
        minute: dt.minute() as u16,
        second: dt.second() as u16,
        milliseconds: (nanos / 1_000_000) as u16,
    };
    (time, u64::from(nanos % 1_000_000))
}

/// One frame as the BLF object for its kind: `CanMessage` for classic CAN,
/// `CanFdMessage64` for CAN FD.
fn frame_to_object(frame: mf4::CanFrame, timestamp_ns: u64) -> LogObject {
    let id = if frame.extended {
        frame.id | CAN_ID_EXTENDED_FLAG
    } else {
        frame.id
    };
    let len = frame.data.len();

    if !frame.fd && len <= 8 {
        let mut header = ObjectHeader::new_v1(ObjectType::CanMessage, 0);
        header.object_time_stamp = timestamp_ns;
        let mut data = [0u8; 8];
        data[..len].copy_from_slice(&frame.data);
        LogObject::CanMessage(CanMessage {
            header,
            channel: frame.bus_channel,
            // Bit 0 of a CAN_MESSAGE's flags marks a transmitted frame.
            flags: u8::from(frame.tx),
            dlc: len as u8,
            id,
            data,
        })
    } else {
        let mut header = ObjectHeader::new_v1(ObjectType::CanFdMessage64, 0);
        header.object_time_stamp = timestamp_ns;
        let mut flags = 0;
        if frame.fd {
            flags |= FD_FLAG_EDL;
        }
        if frame.brs {
            flags |= FD_FLAG_BRS;
        }
        if frame.esi {
            flags |= FD_FLAG_ESI;
        }
        LogObject::CanFdMessage64(CanFdMessage64 {
            header,
            channel: u8::try_from(frame.bus_channel).unwrap_or(u8::MAX),
            dlc: frame.dlc,
            valid_data_bytes: len as u8,
            id,
            flags,
            dir: u8::from(frame.tx),
            data: frame.data,
            ..CanFdMessage64::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::multi_file::FileSegment;
    use std::path::PathBuf;

    /// 2026-11-27 11:52:37.479880 as the sample recordings store it.
    const START_NS: u64 = 1_795_780_357_479_880_192;

    fn frame(time: f64, id: u32, extended: bool, data: &[u8]) -> mf4::CanFrame {
        mf4::CanFrame {
            time,
            bus_channel: 5,
            id,
            extended,
            dlc: data.len() as u8,
            data: data.to_vec(),
            fd: false,
            brs: false,
            esi: false,
            tx: false,
        }
    }

    fn log(frames: Vec<mf4::CanFrame>) -> mf4::CanLog {
        mf4::CanLog {
            start: mf4::StartTime {
                ns: START_NS,
                flags: 0x1,
                ..Default::default()
            },
            frames,
            warnings: vec!["CAN4: the last record is cut short".to_string()],
        }
    }

    #[test]
    fn classic_frames_become_can_messages() {
        let mut tx = frame(0.5, 0xCF2_4064, true, &[1, 2, 3]);
        tx.tx = true;
        let result = can_log_to_blf_result(log(vec![frame(0.25, 0xB0, false, &[9; 8]), tx]), 1234);

        let LogObject::CanMessage(rx) = &result.objects[0] else {
            panic!("expected a CanMessage");
        };
        assert_eq!((rx.id, rx.channel, rx.dlc, rx.flags), (0xB0, 5, 8, 0));
        assert_eq!(rx.data, [9; 8]);

        let LogObject::CanMessage(tx) = &result.objects[1] else {
            panic!("expected a CanMessage");
        };
        assert_eq!(tx.id, 0xCF2_4064 | CAN_ID_EXTENDED_FLAG);
        assert_eq!(tx.flags, 1, "Tx");
        assert_eq!(tx.dlc, 3);
        assert_eq!(&tx.data[..3], &[1, 2, 3]);

        assert_eq!(result.bytes_total, 1234);
        assert_eq!(result.bytes_consumed, 1234);
        assert_eq!(result.file_stats.object_count, 2);
        assert_eq!(result.errors.len(), 1);
        assert_eq!(result.errors[0].to_string(), "CAN4: the last record is cut short");
    }

    #[test]
    fn fd_frames_become_can_fd_messages() {
        let mut fd = frame(1.0, 0x123, false, &[7; 32]);
        fd.fd = true;
        fd.brs = true;
        fd.tx = true;
        fd.dlc = 13;
        let result = can_log_to_blf_result(log(vec![fd]), 0);
        let LogObject::CanFdMessage64(m) = &result.objects[0] else {
            panic!("expected a CanFdMessage64");
        };
        assert_eq!((m.id, m.channel, m.dlc, m.valid_data_bytes), (0x123, 5, 13, 32));
        assert_eq!(m.flags, FD_FLAG_EDL | FD_FLAG_BRS);
        assert_eq!(m.dir, 1);
        assert_eq!(m.data, vec![7; 32]);
    }

    #[test]
    fn absolute_times_keep_the_sub_millisecond_start() {
        let result = can_log_to_blf_result(log(vec![frame(0.038488149, 0xC1, false, &[0; 8])]), 0);
        let start = &result.file_stats.measurement_start_time;
        assert_eq!(
            (start.year, start.month, start.day, start.hour, start.minute, start.second),
            (2026, 11, 27, 11, 52, 37)
        );
        assert_eq!(start.milliseconds, 479);
        assert_eq!(start.day_of_week, 5, "a Friday");

        let segment = FileSegment::from_blf_result(result, 1, PathBuf::from("run.mf4"));
        let absolute = segment.start_ns + segment.messages[0].timestamp_nanos() as i64;
        assert_eq!(absolute, START_NS as i64 + 38_488_149);
    }

    #[test]
    fn reports_mdf_errors_in_words() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("signals.MF4");
        std::fs::write(&path, b"not an mdf file at all").unwrap();
        let error = read_log_file(&path).unwrap_err().to_string();
        assert!(error.contains("not an MDF file"), "{error}");
    }

    #[test]
    fn matches_extensions_ignoring_case() {
        assert!(has_extension(Path::new("a/Run04.MF4"), DROP_EXTENSIONS));
        assert!(has_extension(Path::new("log.blf"), DROP_EXTENSIONS));
        assert!(!has_extension(Path::new("log.bin"), DROP_EXTENSIONS));
        assert!(has_extension(Path::new("log.bin"), DIALOG_EXTENSIONS));
        assert!(!has_extension(Path::new("notes.txt"), DIALOG_EXTENSIONS));
    }
}
