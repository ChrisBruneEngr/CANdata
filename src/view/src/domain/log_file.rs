//! Opening a log file of any supported format.
//!
//! The app works on `BlfResult`s. A BLF file is read as one directly. An MDF 4
//! (`.mf4`) bus log is read by the `mf4` crate, a PCAN trace (`.trc`) by the
//! `trc` crate and a Vector ASCII log (`.asc`) by the `asc` crate; their
//! frames are turned into the same CAN message objects a BLF file holds, so
//! everything after loading treats all formats alike.

use crate::rendering::message::CAN_ID_EXTENDED_FLAG;
use blf::{
    BlfParseError, BlfResult, CanErrorFrame, CanFdMessage64, CanMessage, CanOverloadFrame,
    FileStatistics, LogObject, ObjectHeader, ObjectType, SystemTime, read_blf_from_file,
};
use chrono::{DateTime, Datelike, Timelike};
use std::collections::BTreeMap;
use std::path::Path;

/// Extensions offered in the Open dialogs.
pub const DIALOG_EXTENSIONS: &[&str] = &["blf", "bin", "mf4", "mdf", "trc", "asc"];

/// Extensions accepted when files or folders are dropped on the window.
pub const DROP_EXTENSIONS: &[&str] = &["blf", "mf4", "mdf", "trc", "asc"];

/// Extensions read as MDF rather than BLF.
const MDF_EXTENSIONS: &[&str] = &["mf4", "mdf"];

/// Extensions read as PCAN trace files.
const TRC_EXTENSIONS: &[&str] = &["trc"];

/// Extensions read as Vector ASCII logs.
const ASC_EXTENSIONS: &[&str] = &["asc"];

/// The channel given to trace records whose file has no bus column.
const TRC_DEFAULT_CHANNEL: u16 = 1;

/// Bit 7 of a BLF `CAN_MESSAGE`'s flags marks a remote request.
const CAN_FLAG_RTR: u8 = 0x80;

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

/// Read a BLF, MDF 4, PCAN trace or Vector ASCII log file.
pub fn read_log_file(path: &Path) -> anyhow::Result<BlfResult> {
    let bytes_total = || std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if has_extension(path, MDF_EXTENSIONS) {
        let log = mf4::read_can_log(path).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(can_log_to_blf_result(log, bytes_total()))
    } else if has_extension(path, TRC_EXTENSIONS) {
        let log = trc::read_trc(path).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(trc_log_to_blf_result(log, bytes_total()))
    } else if has_extension(path, ASC_EXTENSIONS) {
        let log = asc::read_asc(path).map_err(|e| anyhow::anyhow!("{e}"))?;
        Ok(asc_log_to_blf_result(log, bytes_total()))
    } else {
        read_blf_from_file(path).map_err(|e| anyhow::Error::msg(format!("{e:?}")))
    }
}

/// A CAN or CAN FD frame from a non-BLF log, ready to become a BLF object.
struct RawFrame {
    channel: u16,
    /// The identifier, with `CAN_ID_EXTENDED_FLAG` set for a 29-bit one.
    id: u32,
    tx: bool,
    remote: bool,
    fd: bool,
    brs: bool,
    esi: bool,
    dlc: u8,
    data: Vec<u8>,
}

impl From<mf4::CanFrame> for RawFrame {
    fn from(frame: mf4::CanFrame) -> Self {
        RawFrame {
            channel: frame.bus_channel,
            id: with_extended_flag(frame.id, frame.extended),
            tx: frame.tx,
            remote: false,
            fd: frame.fd,
            brs: frame.brs,
            esi: frame.esi,
            dlc: frame.dlc,
            data: frame.data,
        }
    }
}

fn with_extended_flag(id: u32, extended: bool) -> u32 {
    if extended {
        id | CAN_ID_EXTENDED_FLAG
    } else {
        id
    }
}

/// Turn the frames of an MDF file into the result a BLF file of the same
/// recording would give.
pub fn can_log_to_blf_result(log: mf4::CanLog, bytes_total: u64) -> BlfResult {
    let frames = log.frames;
    blf_result(
        log.start.wall_clock_ns(),
        log.warnings,
        bytes_total,
        |sub_ms_ns| {
            frames
                .into_iter()
                .map(|frame| {
                    let relative_ns = (frame.time * 1e9).round().max(0.0) as u64;
                    frame_to_object(frame.into(), sub_ms_ns + relative_ns)
                })
                .collect()
        },
    )
}

/// Turn the records of a PCAN trace into the result a BLF file of the same
/// recording would give.
///
/// CAN, CAN FD and J1939 frames up to 64 bytes become CAN messages; error
/// frames, error notifications and protocol exceptions become CAN error
/// frames; overload frames stay overload frames. Remote requests keep their
/// RTR flag but carry no data, so nothing is decoded from them. Records with
/// no BLF counterpart the app shows (status changes, error counters, events,
/// CAN XL frames, longer J1939 messages) are left out.
///
/// The result's errors are the lines the trace reader skipped. What was left
/// out, and a missing start time, go to the log instead: the app counts a
/// file with errors as failed, and neither makes the file wrong.
pub fn trc_log_to_blf_result(log: trc::TrcLog, bytes_total: u64) -> BlfResult {
    if log.start_ns.is_none() {
        log::info!("trace file has no start time; times are counted from the start of the trace");
    }
    let mut left_out: BTreeMap<&'static str, usize> = BTreeMap::new();
    let records = log.records;

    let result = blf_result(
        log.start_ns.unwrap_or(0),
        log.warnings,
        bytes_total,
        |sub_ms_ns| {
            records
                .into_iter()
                .filter_map(|record| {
                    let timestamp_ns = sub_ms_ns + record.time_ns;
                    let channel = record.bus.map_or(TRC_DEFAULT_CHANNEL, u16::from);
                    let not_shown = match record.kind {
                        trc::RecordKind::Data(f) if f.data.len() <= 64 => {
                            let frame = RawFrame {
                                channel,
                                id: with_extended_flag(f.id, f.extended),
                                tx: record.tx,
                                remote: f.remote,
                                fd: f.fd,
                                brs: f.brs,
                                esi: f.esi,
                                dlc: u8::try_from(f.dlc).unwrap_or(u8::MAX),
                                data: f.data,
                            };
                            return Some(frame_to_object(frame, timestamp_ns));
                        }
                        trc::RecordKind::ErrorFrame(_)
                        | trc::RecordKind::ErrorNotification(_)
                        | trc::RecordKind::ProtocolException(_) => {
                            let mut header = ObjectHeader::new_v1(ObjectType::CanError, 0);
                            header.object_time_stamp = timestamp_ns;
                            return Some(LogObject::CanErrorFrame(CanErrorFrame {
                                header,
                                channel,
                                length: 0,
                            }));
                        }
                        trc::RecordKind::OverloadFrame { .. } => {
                            let mut header = ObjectHeader::new_v1(ObjectType::CanOverload, 0);
                            header.object_time_stamp = timestamp_ns;
                            return Some(LogObject::CanOverloadFrame(CanOverloadFrame {
                                header,
                                channel,
                            }));
                        }
                        trc::RecordKind::Data(_) => "J1939 messages longer than 64 bytes",
                        trc::RecordKind::Xl(_) => "CAN XL frames",
                        trc::RecordKind::ErrorWarning(_) => "error warnings",
                        trc::RecordKind::HardwareStatus(_) => "hardware status changes",
                        trc::RecordKind::ErrorCounters { .. } => "error counter changes",
                        trc::RecordKind::Event(_) => "user events",
                    };
                    *left_out.entry(not_shown).or_default() += 1;
                    None
                })
                .collect()
        },
    );

    if !left_out.is_empty() {
        let counts: Vec<String> = left_out
            .iter()
            .map(|(what, n)| format!("{n} {what}"))
            .collect();
        log::info!("trace records not shown: {}", counts.join(", "));
    }
    result
}

/// Turn the CAN events of a Vector ASCII log into the result a BLF file of
/// the same recording would give.
///
/// Frames become CAN messages, error frames CAN error frames. Remote requests
/// keep their RTR flag but carry no data, so nothing is decoded from them.
/// The result's errors are the lines the reader skipped; the count of other
/// events (LIN, status, …) and a missing start time go to the log, as for
/// trace files.
pub fn asc_log_to_blf_result(log: asc::AscLog, bytes_total: u64) -> BlfResult {
    if log.start_ns.is_none() {
        log::info!("ASC file has no readable date; times are counted from the measurement start");
    }
    if log.other_events > 0 {
        log::info!("ASC events not shown (not CAN): {}", log.other_events);
    }
    let records = log.records;
    blf_result(
        log.start_ns.unwrap_or(0),
        log.warnings,
        bytes_total,
        |sub_ms_ns| {
            records
                .into_iter()
                .map(|record| {
                    let timestamp_ns = sub_ms_ns + record.time_ns;
                    match record.kind {
                        asc::RecordKind::Data(f) => {
                            let frame = RawFrame {
                                channel: record.channel,
                                id: with_extended_flag(f.id, f.extended),
                                tx: record.tx,
                                remote: f.remote,
                                fd: f.fd,
                                brs: f.brs,
                                esi: f.esi,
                                dlc: f.dlc,
                                data: f.data,
                            };
                            frame_to_object(frame, timestamp_ns)
                        }
                        asc::RecordKind::ErrorFrame => {
                            let mut header = ObjectHeader::new_v1(ObjectType::CanError, 0);
                            header.object_time_stamp = timestamp_ns;
                            LogObject::CanErrorFrame(CanErrorFrame {
                                header,
                                channel: record.channel,
                                length: 0,
                            })
                        }
                    }
                })
                .collect()
        },
    )
}

/// The result a BLF file holding `objects` would give.
///
/// `wall_ns` is the recording start. The start time keeps whole
/// milliseconds, as a BLF header does; `objects` gets the nanoseconds below
/// the millisecond to add to every message's time, so absolute times stay
/// exact.
fn blf_result(
    wall_ns: i64,
    warnings: Vec<String>,
    bytes_total: u64,
    objects: impl FnOnce(u64) -> Vec<LogObject>,
) -> BlfResult {
    let (measurement_start_time, sub_ms_ns) = system_time_from_ns(wall_ns);
    let objects = objects(sub_ms_ns);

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
        errors: warnings.into_iter().map(BlfParseError::Message).collect(),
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
/// `CanFdMessage64` for CAN FD and longer frames.
///
/// A remote request becomes a `CanMessage` with the RTR flag and a DLC of 0:
/// the app decodes signals from any CAN message, and a remote request has no
/// data to decode.
fn frame_to_object(frame: RawFrame, timestamp_ns: u64) -> LogObject {
    let id = frame.id;
    let len = frame.data.len();

    if !frame.fd && len <= 8 {
        let mut header = ObjectHeader::new_v1(ObjectType::CanMessage, 0);
        header.object_time_stamp = timestamp_ns;
        let mut data = [0u8; 8];
        data[..len].copy_from_slice(&frame.data);
        // Bit 0 of a CAN_MESSAGE's flags marks a transmitted frame.
        let mut flags = u8::from(frame.tx);
        if frame.remote {
            flags |= CAN_FLAG_RTR;
        }
        LogObject::CanMessage(CanMessage {
            header,
            channel: frame.channel,
            flags,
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
            channel: u8::try_from(frame.channel).unwrap_or(u8::MAX),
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
            (
                start.year,
                start.month,
                start.day,
                start.hour,
                start.minute,
                start.second
            ),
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
        assert!(has_extension(Path::new("run.TRC"), DROP_EXTENSIONS));
        assert!(has_extension(Path::new("run.trc"), DIALOG_EXTENSIONS));
        assert!(has_extension(Path::new("run.ASC"), DROP_EXTENSIONS));
        assert!(has_extension(Path::new("run.asc"), DIALOG_EXTENSIONS));
    }

    /// A version 3.0 trace with one record of most kinds.
    const TRC_3_0: &str = "\
;$FILEVERSION=3.0
;$STARTTIME=45400.635924928486
;$COLUMNS=N,O,T,B,I,d,R,V,S,A,r,s,L,D
    1    1059.900 DT 2          300 Rx - - - -       - - 7 00 00 00 00 04 00 00
    2    1100.000 DT 2     18EFC034 Tx - - - -       - - 2 AA BB
    3    1200.000 FB 2          500 Tx - - - -       - - 9 01 02 03 04 05 06 07 08 09 0A 0B 0C
    4    1300.000 RR 2          100 Rx - - - -       - - 3
    5    1400.000 ER 2            - Rx - - - -       - - 5 04 00 02 00 00
    6    1500.000 OF 2            - Rx - - - -       - - 3 01 02 00
    7    1600.000 ST 2            - Rx - - - -       - - 4 00 00 00 08
    8    1700.000 EV - User-defined event
    9    1800.000 XL 2          100 Tx - 00 03 00000456 0 0 3 03 11 22 33
";

    fn trc_result(text: &str) -> BlfResult {
        trc_log_to_blf_result(trc::parse_trc(text.as_bytes()).unwrap(), text.len() as u64)
    }

    #[test]
    fn trace_records_become_blf_objects() {
        let result = trc_result(TRC_3_0);
        assert_eq!(result.objects.len(), 6, "ST, EV and XL are left out");

        let LogObject::CanMessage(m) = &result.objects[0] else {
            panic!("expected a CanMessage");
        };
        assert_eq!((m.id, m.channel, m.dlc, m.flags), (0x300, 2, 7, 0));
        assert_eq!(m.data, [0, 0, 0, 0, 4, 0, 0, 0]);

        let LogObject::CanMessage(m) = &result.objects[1] else {
            panic!("expected a CanMessage");
        };
        assert_eq!(m.id, 0x18EF_C034 | CAN_ID_EXTENDED_FLAG);
        assert_eq!((m.flags, m.dlc), (1, 2), "Tx");

        let LogObject::CanFdMessage64(m) = &result.objects[2] else {
            panic!("expected a CanFdMessage64");
        };
        assert_eq!((m.dlc, m.valid_data_bytes), (9, 12));
        assert_eq!(m.flags, FD_FLAG_EDL | FD_FLAG_BRS);

        let LogObject::CanMessage(m) = &result.objects[3] else {
            panic!("expected a CanMessage");
        };
        assert_eq!(
            (m.id, m.flags, m.dlc),
            (0x100, CAN_FLAG_RTR, 0),
            "RTR without data"
        );

        let LogObject::CanErrorFrame(e) = &result.objects[4] else {
            panic!("expected a CanErrorFrame");
        };
        assert_eq!(e.channel, 2);
        assert!(matches!(&result.objects[5], LogObject::CanOverloadFrame(o) if o.channel == 2));

        assert!(result.errors.is_empty(), "left-out records are not errors");
    }

    #[test]
    fn skipped_trace_lines_are_errors() {
        let result = trc_result(&format!(
            "{TRC_3_0}   10  1900.000 DT 2 300 Rx - - - - - - 8 00\n"
        ));
        assert_eq!(result.errors.len(), 1);
        assert!(
            result.errors[0].to_string().contains("line 13 skipped"),
            "{}",
            result.errors[0]
        );
    }

    #[test]
    fn trace_times_are_absolute() {
        let result = trc_result(TRC_3_0);
        let start = &result.file_stats.measurement_start_time;
        assert_eq!(
            (
                start.year,
                start.month,
                start.day,
                start.hour,
                start.minute,
                start.second
            ),
            (2024, 4, 18, 15, 15, 43)
        );
        assert_eq!(start.milliseconds, 913);

        let segment = FileSegment::from_blf_result(result, 1, PathBuf::from("run.trc"));
        let absolute = segment.start_ns + segment.messages[0].timestamp_nanos() as i64;
        // 15:15:43.913821 plus 1059.900 ms.
        assert_eq!(absolute, 1_713_453_343_913_821_000 + 1_059_900_000);
    }

    #[test]
    fn trace_without_start_or_bus_uses_defaults() {
        // Version 1.0: no $FILEVERSION, no $STARTTIME, no type or bus column.
        let result = trc_result("   1)  12 0123 1 FF\n");
        let LogObject::CanMessage(m) = &result.objects[0] else {
            panic!("expected a CanMessage");
        };
        assert_eq!(
            (m.channel, m.header.object_time_stamp),
            (TRC_DEFAULT_CHANNEL, 12_000_000)
        );
        assert!(result.errors.is_empty());
    }

    #[test]
    fn reports_trace_errors_in_words() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.trc");
        std::fs::write(&path, ";$FILEVERSION=9.9\n").unwrap();
        let error = read_log_file(&path).unwrap_err().to_string();
        assert!(error.contains("version 9.9 is not supported"), "{error}");
    }

    const ASC_LOG: &str = "\
date Thu May  1 11:10:43.250 am 2025
base hex  timestamps absolute
Begin Triggerblock
   0.334048000 1  14EF2011x    Rx   d 8 04 7F 7F 7F 7F 00 00 FF
   0.400000000 2  123          Tx   d 2 AA BB
   0.500000000 2  100          Rx   r 4
   0.600000000 CANFD 3 Rx 1A3 1 0 9 12 00 01 02 03 04 05 06 07 08 09 0A 0B 0 0 3000 0 0 0 0 0
   0.700000000 1  ErrorFrame
   0.800000000 1  Statistic: D 10 R 0
   0.900000000 1  100          Rx   d 8 01
End Triggerblock
";

    #[test]
    fn asc_events_become_blf_objects() {
        let log = asc::parse_asc(ASC_LOG.as_bytes()).unwrap();
        let result = asc_log_to_blf_result(log, 1000);
        assert_eq!(result.objects.len(), 5);

        let LogObject::CanMessage(m) = &result.objects[0] else {
            panic!("expected a CanMessage");
        };
        assert_eq!(
            (m.id, m.channel, m.dlc, m.flags),
            (0x14EF_2011 | CAN_ID_EXTENDED_FLAG, 1, 8, 0)
        );
        let LogObject::CanMessage(m) = &result.objects[1] else {
            panic!("expected a CanMessage");
        };
        assert_eq!((m.id, m.channel, m.flags, m.dlc), (0x123, 2, 1, 2), "Tx");
        let LogObject::CanMessage(m) = &result.objects[2] else {
            panic!("expected a CanMessage");
        };
        assert_eq!((m.flags, m.dlc), (CAN_FLAG_RTR, 0), "RTR without data");
        let LogObject::CanFdMessage64(m) = &result.objects[3] else {
            panic!("expected a CanFdMessage64");
        };
        assert_eq!((m.channel, m.dlc, m.valid_data_bytes), (3, 9, 12));
        assert_eq!(m.flags, FD_FLAG_EDL | FD_FLAG_BRS);
        assert!(matches!(&result.objects[4], LogObject::CanErrorFrame(e) if e.channel == 1));

        // The short frame on the last line is skipped and reported; the
        // statistic line is not an error.
        assert_eq!(result.errors.len(), 1);
        assert!(
            result.errors[0].to_string().contains("line 10 skipped"),
            "{}",
            result.errors[0]
        );
    }

    #[test]
    fn asc_times_are_absolute() {
        let log = asc::parse_asc(ASC_LOG.as_bytes()).unwrap();
        let result = asc_log_to_blf_result(log, 0);
        let start = &result.file_stats.measurement_start_time;
        assert_eq!(
            (start.hour, start.minute, start.second, start.milliseconds),
            (11, 10, 43, 250)
        );
        let segment = FileSegment::from_blf_result(result, 1, PathBuf::from("run.asc"));
        let absolute = segment.start_ns + segment.messages[0].timestamp_nanos() as i64;
        // 2025-05-01 11:10:43.250 plus 0.334048 s.
        assert_eq!(absolute, 1_746_097_843_250_000_000 + 334_048_000);
    }

    #[test]
    fn reports_asc_errors_in_words() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty.asc");
        std::fs::write(&path, "date Thu May  1 11:10:43 am 2025\nbase hex\n").unwrap();
        let error = read_log_file(&path).unwrap_err().to_string();
        assert_eq!(error, "the ASC file holds no CAN frames");
    }
}
