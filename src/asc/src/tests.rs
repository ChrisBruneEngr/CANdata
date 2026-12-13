use super::*;

fn parse(text: &str) -> AscLog {
    parse_asc(text.as_bytes()).unwrap_or_else(|e| panic!("{e}"))
}

fn data(record: &Record) -> &DataFrame {
    match &record.kind {
        RecordKind::Data(frame) => frame,
        other => panic!("expected a data frame, got {other:?}"),
    }
}

/// The start of a real log: classic CAN, 29-bit IDs, error frames with data.
const SAMPLE: &str = "\
date Thu May  1 11:10:43 am 2025
base hex timestamps absolute
// CAN channel: 1
Begin Triggerblock
// ;    time  can ident           attr dlc data ...
      0.329518337 Log Trigger Event (type=0x1, active=0x00, pre-trigger=0, post-trigger=-1)
      0.334048000 1  14EF2011x    Rx   d   8 04 7F 7F 7F 7F 00 00 FF
      0.395548250 1  14E91120x    Rx   d   4 01 05 00 00
     12.286709750 1    ErrorFrame       00 00 00 01
End Triggerblock
";

#[test]
fn reads_a_real_log() {
    let log = parse(SAMPLE);
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    // 2025-05-01 11:10:43
    assert_eq!(log.start_ns, Some(1_746_097_843_000_000_000));
    assert_eq!(log.other_events, 1, "the trigger event");
    assert_eq!(log.records.len(), 3);

    let r = &log.records[0];
    assert_eq!((r.time_ns, r.channel, r.tx), (334_048_000, 1, false));
    let f = data(r);
    assert_eq!(
        (f.id, f.extended, f.dlc, f.fd, f.remote),
        (0x14EF_2011, true, 8, false, false)
    );
    assert_eq!(f.data, vec![0x04, 0x7F, 0x7F, 0x7F, 0x7F, 0x00, 0x00, 0xFF]);

    assert_eq!(data(&log.records[1]).data, vec![1, 5, 0, 0]);
    assert_eq!(log.records[2].kind, RecordKind::ErrorFrame);
    assert_eq!(log.records[2].time_ns, 12_286_709_750);
}

#[test]
fn reads_canoe_classic_lines() {
    let log = parse(
        "\
date Mon Oct 07 10:00:00.123 2024
base hex  timestamps absolute
internal events logged
// version 13.0.0
Begin Triggerblock Mon Oct 07 10:00:00.123 2024
   0.000000 Start of measurement
   0.010000 1  123             Tx   d 3 01 02 03  Length = 228000 BitCount = 117 ID = 291
   0.020000 2  7FF             Rx   r
   0.030000 2  1ABCDEFx        Rx   r 8
   0.040000 1  321             TxRq d 2 00 00
   0.050000 1  Statistic: D 10 R 0 XD 0 XR 0 E 0 O 0 B 0.12%
   0.060000 CAN 1 Status:chip status error active
   0.070000 1  ErrorFrame ECC: 10100010
   0.080000 Li 4A Rx 2 01 02
End TriggerBlock
",
    );
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    assert_eq!(log.start_ns, Some(1_728_295_200_123_000_000));
    assert_eq!(log.other_events, 5, "start, TxRq, statistic, status, LIN");
    assert_eq!(log.records.len(), 4);

    let tx = &log.records[0];
    assert!(tx.tx);
    let f = data(tx);
    assert_eq!((f.id, f.extended, f.dlc), (0x123, false, 3));
    assert_eq!(
        f.data,
        vec![1, 2, 3],
        "the Length/BitCount fields are not data"
    );

    let rr = data(&log.records[1]);
    assert_eq!(
        (rr.id, rr.remote, rr.dlc, rr.data.len()),
        (0x7FF, true, 0, 0)
    );
    assert_eq!(log.records[1].channel, 2);
    let rr = data(&log.records[2]);
    assert_eq!(
        (rr.id, rr.extended, rr.remote, rr.dlc),
        (0x1AB_CDEF, true, true, 8)
    );

    assert_eq!(log.records[3].kind, RecordKind::ErrorFrame);
}

#[test]
fn reads_canoe_fd_lines() {
    let log = parse(
        "\
date Mon Oct 07 10:00:00.000 2024
base hex  timestamps absolute
   0.010000 CANFD   1 Rx        1A3  EngineData                       1 0 9 12 00 01 02 03 04 05 06 07 08 09 0A 0B   130000  230     3000 4a2b 46500250 4b140250 20011736 2001040d
   0.020000 CANFD   2 Tx   18FEF100x                                  0 1 f 64 00 01 02 03 04 05 06 07 08 09 0a 0b 0c 0d 0e 0f 10 11 12 13 14 15 16 17 18 19 1a 1b 1c 1d 1e 1f 20 21 22 23 24 25 26 27 28 29 2a 2b 2c 2d 2e 2f 30 31 32 33 34 35 36 37 38 39 3a 3b 3c 3d 3e 3f   0  0     5000 0 0 0 0 0
   0.030000 CANFD   1 Rx        100                                   0 0 8 8 11 22 33 44 55 66 77 88   0  0     0 0 0 0 0 0
   0.040000 CANFD   1 Rx        101                                   0 0 3 0   0  0     10 0 0 0 0 0
   0.050000 CANFD   1 Rx ErrorFrame                                   0 0 0 0 0 0 0 0
   0.060000 CANFD   1 Rx        102 0 0 2 2 AA BB
",
    );
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    assert_eq!(log.records.len(), 6);

    let f = data(&log.records[0]);
    assert_eq!(
        (f.id, f.fd, f.brs, f.esi, f.dlc, f.data.len()),
        (0x1A3, true, true, false, 9, 12)
    );
    assert_eq!(f.data[11], 0x0B);

    let f = data(&log.records[1]);
    assert!(log.records[1].tx);
    assert_eq!(
        (f.id, f.extended, f.fd, f.esi, f.dlc),
        (0x18FE_F100, true, true, true, 15)
    );
    assert_eq!(f.data, (0..64).collect::<Vec<u8>>());

    // Flags 0: a classic frame on a CAN FD channel.
    let f = data(&log.records[2]);
    assert!(!f.fd);
    assert_eq!(f.data, vec![0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88]);

    // Flags 0x10: a remote request.
    let f = data(&log.records[3]);
    assert!(f.remote && !f.fd);
    assert_eq!(f.dlc, 3);

    assert_eq!(log.records[4].kind, RecordKind::ErrorFrame);

    // No trailing fields, so no flags: taken as CAN FD.
    let f = data(&log.records[5]);
    assert!(f.fd);
    assert_eq!(f.data, vec![0xAA, 0xBB]);
}

#[test]
fn decimal_base() {
    let log = parse(
        "\
base dec  timestamps absolute
   1.5 1  291    Rx d 2 255 16
   2.5 1  4096x  Rx d 1 7
",
    );
    let f = data(&log.records[0]);
    assert_eq!((f.id, f.data.clone()), (291, vec![255, 16]));
    assert_eq!(log.records[0].time_ns, 1_500_000_000);
    let f = data(&log.records[1]);
    assert_eq!((f.id, f.extended), (4096, true));
    assert_eq!(log.start_ns, None);
}

#[test]
fn relative_timestamps_add_up() {
    let log = parse(
        "\
base hex  timestamps relative
   0.100000 1  100 Rx d 1 01
   0.050000 1  Statistic: D 1
   0.025000 1  101 Rx d 1 02
",
    );
    assert_eq!(log.records[0].time_ns, 100_000_000);
    assert_eq!(
        log.records[1].time_ns, 175_000_000,
        "the statistic line counts too"
    );
}

#[test]
fn bad_lines_are_skipped_and_reported() {
    let log = parse(
        "\
   0.1 1  100 Rx d 8 01 02
   0.2 1  100 Rx q 1
   0.3 1  800 Rx d 1 00
   0.4 1  101 Rx d 1 01
",
    );
    assert_eq!(log.records.len(), 1);
    assert_eq!(log.warnings.len(), 3, "{:?}", log.warnings);
    assert!(log.warnings[0].contains("line 1 skipped: expected 8 data bytes, found 2"));
    assert!(log.warnings[1].contains("neither 'd' (data) nor 'r'"));
    assert!(log.warnings[2].contains("'800' is out of range"));
}

#[test]
fn too_many_bad_lines_are_counted() {
    let text = format!(
        "{}   9.0 1 100 Rx d 1 01\n",
        "   0.1 1 100 Rx d 8 00\n".repeat(25)
    );
    let log = parse(&text);
    assert_eq!(log.warnings.len(), MAX_LINE_WARNINGS + 1);
    assert_eq!(log.warnings.last().unwrap(), "5 more lines skipped");
}

#[test]
fn rejects_files_without_can_frames() {
    let err = parse_asc(b"date Thu May  1 11:10:43 am 2025\nbase hex\n").unwrap_err();
    assert_eq!(err.to_string(), "the ASC file holds no CAN frames");

    let err = parse_asc(b"   0.1 Li 4A Rx 2 01 02\n").unwrap_err();
    assert!(err.to_string().contains("only 1 other events"), "{err}");

    let err = parse_asc(b"   0.1 1 100 Rx d 8 01\n").unwrap_err();
    assert!(err.to_string().contains("expected 8 data bytes"), "{err}");

    let err = parse_asc(b"base oct timestamps absolute\n").unwrap_err();
    assert!(
        matches!(err, AscError::BadBase(ref b) if b == "oct"),
        "{err}"
    );
}

#[test]
fn header_dates() {
    let at = |text| date::parse_date(text);
    let noon_2025 = 1_746_100_800_000_000_000; // 2025-05-01 12:00:00
    assert_eq!(at("Thu May  1 12:00:00 pm 2025"), Some(noon_2025));
    assert_eq!(
        at("Thu May  1 12:00:00.000 am 2025"),
        Some(noon_2025 - 43_200_000_000_000)
    );
    assert_eq!(
        at("Thu May  1 01:30:00 pm 2025"),
        Some(noon_2025 + 5_400_000_000_000)
    );
    assert_eq!(
        at("Thu May 1 12:00:00.250 2025"),
        Some(noon_2025 + 250_000_000)
    );
    // German weekday and month names.
    assert_eq!(at("Do Mai 1 12:00:00 2025"), Some(noon_2025));
    assert_eq!(
        at("Mo Okt 07 10:00:00.123 2024"),
        Some(1_728_295_200_123_000_000)
    );
    assert_eq!(
        at("Di Dez 31 23:59:59 2024"),
        Some(1_735_689_599_000_000_000)
    );
    assert_eq!(
        at("Mi M\u{fffd}r 5 08:00:00 2025"),
        Some(1_741_161_600_000_000_000)
    );
    // Unreadable.
    assert_eq!(at("Thu May 1 13:00:00 pm 2025"), None);
    assert_eq!(at("yesterday"), None);
}

#[test]
fn trigger_block_date_is_a_fallback() {
    let log = parse(
        "\
base hex  timestamps absolute
Begin Triggerblock Thu May 1 11:10:43.500 am 2025
   0.1 1  100 Rx d 1 01
",
    );
    assert_eq!(log.start_ns, Some(1_746_097_843_500_000_000));
}
