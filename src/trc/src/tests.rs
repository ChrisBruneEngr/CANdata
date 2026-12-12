//! Each format version is tested with the example in PEAK's format document,
//! plus the start of a real PCAN-View 1.1 trace.

use super::*;

fn parse(text: &str) -> TrcLog {
    parse_trc(text.as_bytes()).unwrap_or_else(|e| panic!("{e}"))
}

fn data(record: &Record) -> &DataFrame {
    match &record.kind {
        RecordKind::Data(frame) => frame,
        other => panic!("expected a data frame, got {other:?}"),
    }
}

fn ms(ms: u64, us: u64) -> u64 {
    ms * 1_000_000 + us * 1_000
}

/// 2003-03-24 12:52:32.484 as ns since 1970.
const START_2003: i64 = 1_048_510_352_484_000_000;

const V1_0: &str = "\
;##########################################################################
; C:\\TraceFile.trc
;
; CAN activities recorded by PCAN Explorer
; Start time: 11.09.2002 16:00:20.682
; PCAN-Net: PCI1
;
; Columns description:
;----+- ---+--- ----+--- + -+ -- ...
   1)        1841   0001 8 00 00 00 00 00 00 00 00
   2)        1842   0008 4 ERROR 00 19 08 08
   3)        1843 FFFFFFFF 4 00 00 00 04 -- -- -- -- BUSLIGHT
   4)        1844   0100 3 RTR
";

#[test]
fn version_1_0() {
    let log = parse(V1_0);
    assert_eq!(log.version, FileVersion::V1_0);
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    // 2002-09-11 16:00:20.682, from the comment: 1.0 has no $STARTTIME.
    assert_eq!(log.start_ns, Some(1_031_760_020_682_000_000));
    assert_eq!(log.records.len(), 4);

    let r = &log.records[0];
    assert_eq!((r.time_ns, r.bus, r.tx), (ms(1841, 0), None, false));
    let f = data(r);
    assert_eq!((f.id, f.extended, f.dlc, f.remote), (1, false, 8, false));
    assert_eq!(f.data, vec![0; 8]);

    assert_eq!(
        log.records[1].kind,
        RecordKind::ErrorFrame(BusError {
            kind: 8,
            position: 0x19,
            rx_errors: 8,
            tx_errors: 8,
            source: None
        })
    );
    assert!(log.records[1].tx, "direction byte 0: while sending");
    assert_eq!(log.records[2].kind, RecordKind::ErrorWarning(0x04));

    let f = data(&log.records[3]);
    assert_eq!((f.id, f.dlc, f.remote), (0x100, 3, true));
    assert!(f.data.is_empty());
}

const V1_1: &str = "\
;$FILEVERSION=1.1
;$STARTTIME=37704.5364870833
;
; C:\\TraceFile.trc
;
; Start time: 24.03.2003 12:52:32.484
; PCAN-Net: TestNet
;---+-- ----+---- --+-- ----+--- + -+ -- -- -- -- -- -- --
    1)       1059.9 Rx               0300 7 00 00 00 00 04 00 00
    2)       1283.2 Rx               0300 7 00 00 00 00 04 00 00
    3)       1298.9 Tx               0400 2 00 00
    4)       1323.0 Rx               0300 7 00 00 00 00 06 00 00
    5)       1346.8 Warng FFFFFFFF 4 00 00 00 04 BUSLIGHT
    6)       1349.2 Error            0008 4 00 19 08 08
    7)       1352.7 Rx               0100 3 RTR
";

#[test]
fn version_1_1() {
    let log = parse(V1_1);
    assert_eq!(log.version, FileVersion::V1_1);
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    assert_eq!(log.start_ns, Some(START_2003));
    assert_eq!(log.records.len(), 7);

    assert_eq!(log.records[0].time_ns, ms(1059, 900));
    let tx = &log.records[2];
    assert!(tx.tx);
    assert_eq!(data(tx).data, vec![0, 0]);
    assert_eq!(data(&log.records[3]).data[4], 6);
    assert_eq!(log.records[4].kind, RecordKind::ErrorWarning(0x04));
    assert!(matches!(
        log.records[5].kind,
        RecordKind::ErrorFrame(BusError { kind: 8, .. })
    ));
    assert!(data(&log.records[6]).remote);
}

#[test]
fn version_1_2() {
    let log = parse(
        "\
;$FILEVERSION=1.2
;$STARTTIME=39878.6772258947;
; Start time: 06.03.2009 16:15:12.317.3
;---+-- ----+------ + --+-- ----+--- + -+ -- -- -- -- -- -- --
    1)       1059.900 1 Rx                     0300 7 00 00 00 00 04 00 00
    2)       1283.231 1 Rx                     0300 7 00 00 00 00 04 00 00
    3)       1298.945 1 Tx                     0400 2 00 00
    4)       1323.201 1 Rx                     0300 7 00 00 00 00 06 00 00
    5)       1346.834 1 Warng FFFFFFFF 4 00 00 00 04 BUSLIGHT
    6)       1349.222 1 Error                  0008 4 00 19 08 08
    7)       1352.743 2 Rx                     0100 3 RTR
",
    );
    assert_eq!(log.version, FileVersion::V1_2);
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    // $STARTTIME wins over the comment; both say 16:15:12.317 (2009-03-06).
    let start = log.start_ns.unwrap();
    assert_eq!(start / 1_000_000, 1_236_356_112_317);
    assert_eq!(log.records.len(), 7);
    assert_eq!(log.records[1].time_ns, ms(1283, 231));
    assert_eq!(log.records[0].bus, Some(1));
    assert_eq!(log.records[6].bus, Some(2));
    assert_eq!(log.records[4].kind, RecordKind::ErrorWarning(0x04));
}

#[test]
fn version_1_3() {
    let log = parse(
        "\
;$FILEVERSION=1.3
;$STARTTIME=40023.5245451516
; Start time: 29.07.2009 12:35:20.701.0
;-------------------------------------------------------------------------------
; Bus Name                  Connection        Protocol Bit rate
; 1 Connection1             TestNet@pcan_usb  CAN           500 kBit/s
; 3 J1939-1               USB1@pcan_usb       J1939         250 kBit/s
;-------------------------------------------------------------------------------
   1)        1059.900 1 Rx       0300 - 7 00 00 00 00 04 00 00
   2)        1283.231 1 Rx       0300 - 7 00 00 00 00 04 00 00
   3)        1298.945 1 Tx       0400 - 2 00 00
   4)        1323.201 1 Rx       0300 - 7 00 00 00 00 06 00 00
   5)        1346.834 1 Warng FFFFFFFF - 4 00 00 00 04 BUSLIGHT
   6)        1349.222 1 Error    0008 - 4 00 19 08 08
   7)        1352.743 1 Rx       0100 - 3 RTR
   8)        1400.000 3 Rx   18EFC034 25 10 00 01 02 03 04 05 06 07 08 09
",
    );
    assert_eq!(log.version, FileVersion::V1_3);
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    assert_eq!(log.records.len(), 8);
    assert_eq!(data(&log.records[2]).id, 0x400);
    assert!(data(&log.records[6]).remote);
    // A J1939 transport message: reserved column holds the destination address.
    let j = data(&log.records[7]);
    assert_eq!((j.id, j.extended, j.dlc), (0x18EF_C034, true, 10));
    assert_eq!(j.data, (0..10).collect::<Vec<u8>>());
}

const V2_0: &str = "\
;$FILEVERSION=2.0
;$STARTTIME=42209.4075997106
;$COLUMNS=N,O,T,I,d,l,D
;
; C:\\TraceFile.trc
; Start time: 24.07.2015 09:46:56.615.0
; Generated by PCAN-View v4.0.29.426
;---+-- ------+------ +- --+----- +- +- +- -- -- -- -- -- -- --
    1        1059.900 DT      0300 Rx 7 00 00 00 00 04 00 00
    2        1283.231 DT      0300 Rx 7 00 00 00 00 04 00 00
    3        1298.945 DT      0400 Tx 2 00 00
    4        1323.201 DT      0300 Rx 7 00 00 00 00 06 00 00
    5        1334.416 FD      0500 Tx 12 01 02 03 04 05 06 07 08 09 0A 0B 0C
    6        1334.522 ER      Rx 04 00 02 00 00
    7        1334.531 ST      Rx 00 00 00 08
    8        1334.643 EC      Rx 02 02
    9        1335.156 DT 18EFC034 Tx 8 01 02 03 04 05 06 07 08
   10        1336.543 RR      0100 Rx 3
";

#[test]
fn version_2_0() {
    let log = parse(V2_0);
    assert_eq!(log.version, FileVersion::V2_0);
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    assert_eq!(log.records.len(), 10);

    let fd = data(&log.records[4]);
    assert!(fd.fd && !fd.brs && !fd.esi);
    assert_eq!(
        (fd.id, fd.dlc, fd.data.len()),
        (0x500, 9, 12),
        "12 bytes is DLC 9"
    );
    assert_eq!(
        log.records[5].kind,
        RecordKind::ErrorFrame(BusError {
            kind: 4,
            position: 2,
            rx_errors: 0,
            tx_errors: 0,
            source: None
        })
    );
    assert!(log.records[5].tx, "stuff error while sending");
    assert_eq!(log.records[6].kind, RecordKind::HardwareStatus(0x08));
    assert_eq!(
        log.records[7].kind,
        RecordKind::ErrorCounters { rx: 2, tx: 2 }
    );
    let ext = data(&log.records[8]);
    assert_eq!((ext.id, ext.extended), (0x18EF_C034, true));
    let rr = data(&log.records[9]);
    assert_eq!((rr.remote, rr.dlc, rr.data.len()), (true, 3, 0));
}

const V2_1: &str = "\
;$FILEVERSION=2.1
;$STARTTIME=41766.4648963872
;$COLUMNS=N,O,T,B,I,d,R,L,D
;
; Start time: 07.05.2015 11:09:27.047.8
; Generated by PCAN-Explorer v6.0.0
;---+-- ------+------ +- +- --+----- +- +- +--- +- -- -- -- -- -- -- --
    1        1059.900 DT 1       0300 Rx - 7 00 00 00 00 04 00 00
    2        1283.231 DT 1       0300 Rx - 7 00 00 00 00 04 00 00
    3        1298.945 DT 1       0400 Tx - 2 00 00
    4        1323.201 DT 1       0300 Rx - 7 00 00 00 00 06 00 00
    5        1334.416 FD 1       0500 Tx - 9 01 02 03 04 05 06 07 08 09 0A 0B 0C
    6        1334.222 ER 1       - Rx - 5 04 00 02 00 00
    7        1334.224 EV 1 User-defined event for bus 1
    8        1334.225 EV - User-defined event for all busses
    9        1334.231 ST 1       - Rx - 4 00 00 00 08
   10        1334.268 ER 1       - Rx - 5 04 00 02 08 00
   11        1334.643 EC 1       - Rx - 2 02 02
   12        1335.156 DT 1 18EFC034 Tx - 8 01 02 03 04 05 06 07 08
   13        1336.543 RR 1       0100 Rx - 3
";

#[test]
fn version_2_1() {
    let log = parse(V2_1);
    assert_eq!(log.version, FileVersion::V2_1);
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    assert_eq!(log.records.len(), 13);

    // Sorted by time: the ER at 1334.222 moves before the FD at 1334.416.
    let times: Vec<u64> = log.records.iter().map(|r| r.time_ns).collect();
    assert!(times.windows(2).all(|w| w[0] <= w[1]));
    assert!(matches!(log.records[4].kind, RecordKind::ErrorFrame(_)));
    assert_eq!(
        log.records[5].kind,
        RecordKind::Event("User-defined event for bus 1".to_string())
    );
    assert_eq!(log.records[5].bus, Some(1));
    assert_eq!(
        log.records[6].kind,
        RecordKind::Event("User-defined event for all busses".to_string())
    );
    assert_eq!(log.records[6].bus, None);
    let fd = data(&log.records[9]);
    assert_eq!((fd.dlc, fd.data.len()), (9, 12));
    assert!(
        log.records
            .iter()
            .all(|r| r.bus.is_some() || matches!(r.kind, RecordKind::Event(_)))
    );
}

const V3_0: &str = "\
;$FILEVERSION=3.0
;$STARTTIME=45400.635924928486
;$COLUMNS=N,O,T,B,I,d,R,V,S,A,r,s,L,D
;
; Start time: 18.04.2024 15:15:43.913.821
; Generated by PCAN-Explorer v7.0.0
;---+--- ------+------ +- +- --+----- +- +- +- +- --+----- + + +--- +- -- -- -- -- -- -- --
    1    1059.900 DT 1          300 Rx - - - -       - - 7 00 00 00 00 04 00 00
    2    1283.231 DT 1          300 Rx - - - -       - - 7 00 00 00 00 04 00 00
    3    1298.945 DT 1          400 Tx - - - -       - - 2 00 00
    4    1323.201 DT 1          300 Rx - - - -       - - 7 00 00 00 00 06 00 00
    5    1334.416 FD 1          500 Tx - - - -       - - 9 01 02 03 04 05 06 07 08 09 0A 0B 0C
    6    1334.222 ER 1           - Rx - - - -        - - 5 04 00 02 00 00
    7    1334.224 EV 1 User-defined event for bus 1
    8    1334.225 EV - User-defined event for all busses
    9    1334.231 ST 1           - Rx - - - -        - - 4 00 00 00 08
    10   1334.268 ER 1           - Rx - - - -        - - 5 04 00 02 08 00
    11   1334.643 EC 1           - Rx - - - -        - - 2 02 02
    12   1335.156 DT 1 18EFC034 Tx - - - -           - - 8 01 02 03 04 05 06 07 08
    13   1336.543 RR 1          100 Rx - - - -       - - 3
    14   2131.122 XL 1          100 Tx - 00 03 00000456 0 0 3 03 11 22 33
    15   2216.188 XL 1          63F Rx - 01 06 18FEF200 0 0 7 AD 00 BD 04 FF FF FF FF
    16   2277.024 XL 1          006 Tx - 00 07 00000333 0 0 11 00 01 02 03 04 05 06 07 08 09 0A 0B
    17   2309.435 XL 1          005 Tx - FF 03 20000456 0 0 8 0A 11 22 33 44 55 66 77 88
    18   2389.125 XL 1          002 Tx - 00 06 A0000222 0 0 0 CC
    19   2412.111 XL 1          005 Tx - 00 06 20000222 0 0 7 11 22 33 44 55 66 77 88
    20   2500.000 OF 1           - Rx - - - -        - - 3 01 02 00
    21   2500.100 PE 1           - Tx - - - -        - - 6 01 00 0A 01 02 01
    22   2500.200 EN 1           - Rx - - - -        - - 5 02 01 0A 03 04
";

#[test]
fn version_3_0() {
    let log = parse(V3_0);
    assert_eq!(log.version, FileVersion::V3_0);
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    assert_eq!(log.records.len(), 22);

    // 11-bit IDs have 3 digits in 3.0.
    let first = data(&log.records[0]);
    assert_eq!((first.id, first.extended), (0x300, false));
    let ext = data(&log.records[11]);
    assert_eq!((ext.id, ext.extended), (0x18EF_C034, true));
    let rr = data(&log.records[12]);
    assert_eq!((rr.id, rr.remote, rr.dlc), (0x100, true, 3));

    let RecordKind::Xl(xl) = &log.records[13].kind else {
        panic!("expected CAN XL");
    };
    assert_eq!(
        xl,
        &XlFrame {
            priority_id: 0x100,
            vcid: Some(0),
            sdt: Some(3),
            af: Some(0x456),
            rrs: Some(false),
            sec: Some(false),
            data: vec![0x03, 0x11, 0x22, 0x33],
        },
        "XL DLC 3 is 4 bytes"
    );
    let RecordKind::Xl(xl) = &log.records[15].kind else {
        panic!("expected CAN XL");
    };
    assert_eq!(xl.data.len(), 12);
    let RecordKind::Xl(xl) = &log.records[17].kind else {
        panic!("expected CAN XL");
    };
    assert_eq!((xl.af, xl.data.clone()), (Some(0xA000_0222), vec![0xCC]));

    assert_eq!(
        log.records[19].kind,
        RecordKind::OverloadFrame {
            position: 2,
            source: 0
        }
    );
    assert!(!log.records[19].tx);
    assert_eq!(
        log.records[20].kind,
        RecordKind::ProtocolException(BusError {
            kind: 1,
            position: 0x0A,
            rx_errors: 1,
            tx_errors: 2,
            source: Some(1)
        })
    );
    assert!(log.records[20].tx);
    assert!(matches!(
        log.records[21].kind,
        RecordKind::ErrorNotification(BusError {
            kind: 2,
            rx_errors: 3,
            ..
        })
    ));
    assert!(!log.records[21].tx);
}

/// The start of a trace written by PCAN-View 5.1, version 1.1.
const PCAN_VIEW_1_1: &str = "\
;$FILEVERSION=1.1
;$STARTTIME=46363.58911125
;
;   Start time: 07.12.2026 14:08:19.212.0
;   Generated by PCAN-View v5.1.1.908
;
;   Message Number
;   |         Time Offset (ms)
;   |         |        Type
;   |         |        |        ID (hex)
;   |         |        |        |     Data Length
;   |         |        |        |     |   Data Bytes (hex) ...
;   |         |        |        |     |   |
;---+--   ----+----  --+--  ----+---  +  -+ -- -- -- -- -- -- --
     1)         7.0  Rx         00C0  8  00 00 E7 05 00 05 00 00 \r
     2)         7.2  Rx         0202  8  50 00 32 00 00 00 00 00 \r
     3)        13.8  Rx         00A3  8  F3 01 37 1F 10 00 00 00 \r
";

#[test]
fn pcan_view_trace() {
    let log = parse(PCAN_VIEW_1_1);
    assert!(log.warnings.is_empty(), "{:?}", log.warnings);
    // 2026-12-07 14:08:19.212
    assert_eq!(log.start_ns, Some(1_796_652_499_212_000_000));
    assert_eq!(log.records.len(), 3);
    let f = data(&log.records[0]);
    assert_eq!((f.id, f.dlc), (0xC0, 8));
    assert_eq!(f.data, vec![0x00, 0x00, 0xE7, 0x05, 0x00, 0x05, 0x00, 0x00]);
    assert_eq!(log.records[2].time_ns, ms(13, 800));
}

#[test]
fn bad_lines_are_skipped_and_reported() {
    let text =
        format!("{V2_1}   14  1400.000 DT 1 0300 Rx - 8 00 01\n   15 1500.000 ZZ 1 - Rx - 0\n");
    let log = parse(&text);
    assert_eq!(log.records.len(), 13);
    assert_eq!(log.warnings.len(), 2, "{:?}", log.warnings);
    assert!(log.warnings[0].contains("line 21"), "{}", log.warnings[0]);
    assert!(
        log.warnings[0].contains("expected 8 data bytes, found 2"),
        "{}",
        log.warnings[0]
    );
    assert!(
        log.warnings[1].contains("unknown message type 'ZZ'"),
        "{}",
        log.warnings[1]
    );
}

#[test]
fn too_many_bad_lines_are_counted() {
    let bad = "   9)  1.0 Rx 0300 8 00\n".repeat(30);
    let log = parse(&format!("{V1_1}{bad}"));
    assert_eq!(log.warnings.len(), MAX_LINE_WARNINGS + 1);
    assert_eq!(log.warnings.last().unwrap(), "10 more lines skipped");
}

#[test]
fn rejects_unknown_versions_and_bad_headers() {
    let err = parse_trc(b";$FILEVERSION=4.0\n").unwrap_err();
    assert!(
        matches!(err, TrcError::UnsupportedVersion(ref v) if v == "4.0"),
        "{err}"
    );

    let err = parse_trc(b";$FILEVERSION=2.1\n;$COLUMNS=N,T,O,I,d,L,D\n").unwrap_err();
    assert!(err.to_string().contains("out of order"), "{err}");

    let err = parse_trc(b";$FILEVERSION=2.0\n;$COLUMNS=N,O,T,B,I,d,L,D\n").unwrap_err();
    assert!(
        matches!(err, TrcError::BadHeader(_)),
        "B is new in 2.1: {err}"
    );

    let err = parse_trc(b";$FILEVERSION=2.1\n;$COLUMNS=N,O,T,I,d,D\n").unwrap_err();
    assert!(err.to_string().contains("neither"), "{err}");
}

#[test]
fn rejects_files_with_no_records() {
    let err = parse_trc(b";$FILEVERSION=1.1\n;\n").unwrap_err();
    assert_eq!(err.to_string(), "the trace file holds no messages");

    let err = parse_trc(b"hello world\nthis is not a trace\n").unwrap_err();
    assert!(
        err.to_string().contains("'hello' is not a message number"),
        "{err}"
    );
}

#[test]
fn missing_columns_line_uses_the_documented_layout() {
    let text = V2_1.replace(";$COLUMNS=N,O,T,B,I,d,R,L,D\n", "");
    let log = parse(&text);
    assert_eq!(log.records.len(), 13);
    assert_eq!(log.warnings.len(), 1);
    assert!(log.warnings[0].contains("no $COLUMNS"));
}

#[test]
fn columns_may_leave_out_optional_ones() {
    let log = parse(
        "\
;$FILEVERSION=3.0
;$COLUMNS=O,T,I,d,l,D
  1.5 FB 7FF Tx 16 00 01 02 03 04 05 06 07 08 09 0A 0B 0C 0D 0E 0F
  2.5 BI 1ABCDEF0 Rx 0
",
    );
    let fb = data(&log.records[0]);
    assert!(fb.fd && fb.brs && !fb.esi);
    assert_eq!((fb.id, fb.dlc, fb.data.len()), (0x7FF, 10, 16));
    let bi = data(&log.records[1]);
    assert!(bi.brs && bi.esi && bi.extended);
    assert_eq!(log.records[0].bus, None);
    assert_eq!(log.records[0].time_ns, 1_500_000);
}

#[test]
fn start_time_keyword_and_comment() {
    assert_eq!(header::parse_start_time("25569"), Some(0));
    assert_eq!(
        header::parse_start_time("25569.5"),
        Some(43_200_000_000_000)
    );
    assert_eq!(
        header::parse_start_time("37704.5364870833"),
        Some(START_2003)
    );
    assert_eq!(
        header::parse_start_time("45400.635924928486"),
        Some(1_713_453_343_913_821_000),
        "twelve places keep the microsecond"
    );
    assert_eq!(header::parse_start_time("abc"), None);

    assert_eq!(
        header::parse_start_comment("Start time: 24.03.2003 12:52:32.484"),
        Some(START_2003)
    );
    assert_eq!(
        header::parse_start_comment("Start time: 18.04.2024 15:15:43.913.821"),
        Some(1_713_453_343_913_821_000)
    );
    assert_eq!(
        header::parse_start_comment("Start time: 31.13.2024 15:15:43"),
        None
    );
    assert_eq!(header::parse_start_comment("Generated by PCAN-View"), None);
}
