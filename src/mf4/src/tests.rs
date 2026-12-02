//! Tests build small MDF 4 files in memory with the writer below.

use super::*;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use std::io::Write;

/// 2026-11-27 11:52:37.479880 as stored in the sample recordings.
const START_NS: u64 = 1_795_787_557_479_880_000;

struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    /// An identification block followed by a header block at offset 64.
    fn new(start_flags: u8) -> Self {
        Self::with_id(b"MDF     ", 410, start_flags)
    }

    fn with_id(file_id: &[u8; 8], version: u16, start_flags: u8) -> Self {
        let mut buf = vec![0u8; 64];
        buf[0..8].copy_from_slice(file_id);
        buf[8..16].copy_from_slice(b"4.10    ");
        buf[16..24].copy_from_slice(b"test    ");
        buf[28..30].copy_from_slice(&version.to_le_bytes());
        let mut w = Writer { buf };
        let mut hd = Vec::new();
        hd.extend_from_slice(&START_NS.to_le_bytes());
        hd.extend_from_slice(&(-300i16).to_le_bytes()); // tz offset, minutes
        hd.extend_from_slice(&60i16.to_le_bytes()); // dst offset, minutes
        hd.extend_from_slice(&[start_flags, 0, 0, 0]);
        hd.extend_from_slice(&[0u8; 16]);
        let addr = w.block(b"##HD", &[0; 6], &hd);
        assert_eq!(addr, 64);
        w
    }

    fn block(&mut self, id: &[u8; 4], links: &[u64], data: &[u8]) -> u64 {
        while !self.buf.len().is_multiple_of(8) {
            self.buf.push(0);
        }
        let addr = self.buf.len() as u64;
        let length = 24 + 8 * links.len() + data.len();
        self.buf.extend_from_slice(id);
        self.buf.extend_from_slice(&[0; 4]);
        self.buf.extend_from_slice(&(length as u64).to_le_bytes());
        self.buf
            .extend_from_slice(&(links.len() as u64).to_le_bytes());
        for link in links {
            self.buf.extend_from_slice(&link.to_le_bytes());
        }
        self.buf.extend_from_slice(data);
        addr
    }

    fn set_link(&mut self, block: u64, index: usize, value: u64) {
        let at = block as usize + 24 + 8 * index;
        self.buf[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn text(&mut self, text: &str) -> u64 {
        let mut data = text.as_bytes().to_vec();
        data.push(0);
        self.block(b"##TX", &[], &data)
    }

    fn linear(&mut self, offset: f64, factor: f64) -> u64 {
        let mut data = vec![1u8, 0, 0, 0, 0, 0, 2, 0];
        data.extend_from_slice(&[0u8; 16]);
        data.extend_from_slice(&offset.to_le_bytes());
        data.extend_from_slice(&factor.to_le_bytes());
        self.block(b"##CC", &[0; 4], &data)
    }

    /// A channel chain, written last to first so each block can link to the next.
    fn channels(&mut self, channels: &[Cn]) -> u64 {
        let mut next = 0;
        for cn in channels.iter().rev() {
            let children = if cn.children.is_empty() {
                0
            } else {
                self.channels(&cn.children)
            };
            let name = self.text(&cn.name);
            let mut data = vec![cn.cn_type, cn.sync, cn.data_type, cn.bit_offset];
            data.extend_from_slice(&cn.byte_offset.to_le_bytes());
            data.extend_from_slice(&cn.bit_count.to_le_bytes());
            data.extend_from_slice(&cn.flags.to_le_bytes());
            data.extend_from_slice(&cn.inval_pos.to_le_bytes());
            data.extend_from_slice(&[0u8; 4]);
            data.extend_from_slice(&[0u8; 48]);
            next = self.block(
                b"##CN",
                &[next, children, name, 0, cn.conversion, 0, 0, 0],
                &data,
            );
        }
        next
    }

    #[allow(clippy::too_many_arguments)]
    fn channel_group(
        &mut self,
        next: u64,
        channels: u64,
        name: &str,
        record_id: u64,
        cycles: u64,
        flags: u16,
        data_bytes: u32,
        inval_bytes: u32,
    ) -> u64 {
        let name = self.text(name);
        let mut data = Vec::new();
        data.extend_from_slice(&record_id.to_le_bytes());
        data.extend_from_slice(&cycles.to_le_bytes());
        data.extend_from_slice(&flags.to_le_bytes());
        data.extend_from_slice(&0u16.to_le_bytes());
        data.extend_from_slice(&[0u8; 4]);
        data.extend_from_slice(&data_bytes.to_le_bytes());
        data.extend_from_slice(&inval_bytes.to_le_bytes());
        self.block(b"##CG", &[next, channels, name, 0, 0, 0], &data)
    }

    /// A data group, linked into the header's chain after `previous` (or first).
    fn data_group(&mut self, previous: Option<u64>, groups: u64, data: u64, id_size: u8) -> u64 {
        let mut body = vec![id_size];
        body.extend_from_slice(&[0u8; 7]);
        let dg = self.block(b"##DG", &[0, groups, data, 0], &body);
        match previous {
            Some(prev) => self.set_link(prev, 0, dg),
            None => self.set_link(64, 0, dg),
        }
        dg
    }

    fn deflated(&mut self, plain: &[u8], transpose_columns: Option<u32>) -> u64 {
        let (zip_type, columns, packed_input) = match transpose_columns {
            None => (0u8, 0u32, plain.to_vec()),
            Some(cols) => {
                let cols_usize = cols as usize;
                let rows = plain.len() / cols_usize;
                let mut t = Vec::with_capacity(plain.len());
                for c in 0..cols_usize {
                    for r in 0..rows {
                        t.push(plain[r * cols_usize + c]);
                    }
                }
                t.extend_from_slice(&plain[rows * cols_usize..]);
                (1, cols, t)
            }
        };
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&packed_input).unwrap();
        let packed = enc.finish().unwrap();
        let mut data = vec![b'D', b'T', zip_type, 0];
        data.extend_from_slice(&columns.to_le_bytes());
        data.extend_from_slice(&(plain.len() as u64).to_le_bytes());
        data.extend_from_slice(&(packed.len() as u64).to_le_bytes());
        data.extend_from_slice(&packed);
        self.block(b"##DZ", &[], &data)
    }
}

#[derive(Clone, Default)]
struct Cn {
    name: String,
    cn_type: u8,
    sync: u8,
    data_type: u8,
    bit_offset: u8,
    byte_offset: u32,
    bit_count: u32,
    flags: u32,
    inval_pos: u32,
    conversion: u64,
    children: Vec<Cn>,
}

fn cn(name: &str, data_type: u8, byte_offset: u32, bit_count: u32) -> Cn {
    Cn {
        name: name.to_string(),
        data_type,
        byte_offset,
        bit_count,
        ..Cn::default()
    }
}

fn time_channel(data_type: u8, bit_count: u32) -> Cn {
    Cn {
        cn_type: 2,
        sync: 1,
        ..cn("time", data_type, 0, bit_count)
    }
}

/// The layout asammdf writes, as in the sample recordings: 32-byte records of
/// time f64, BusChannel f64, ID u32, IDE u8, DLC u8, 8 data bytes, Dir "Tx"/"Rx".
fn standard_channels(prefix: &str) -> Vec<Cn> {
    let p = |field: &str| format!("{prefix}{field}");
    let mut frame = cn("CAN_DataFrame", 10, 8, 192);
    frame.children = vec![
        cn(&p("BusChannel"), 4, 8, 64),
        cn(&p("ID"), 0, 16, 32),
        cn(&p("IDE"), 0, 20, 8),
        cn(&p("DLC"), 0, 21, 8),
        cn(&p("DataBytes"), 10, 22, 64),
        cn(&p("Dir"), 6, 30, 16),
    ];
    vec![time_channel(4, 64), frame]
}

fn standard_record(
    t: f64,
    bus: f64,
    id: u32,
    ide: u8,
    dlc: u8,
    data: [u8; 8],
    tx: bool,
) -> Vec<u8> {
    let mut r = Vec::with_capacity(32);
    r.extend_from_slice(&t.to_le_bytes());
    r.extend_from_slice(&bus.to_le_bytes());
    r.extend_from_slice(&id.to_le_bytes());
    r.extend_from_slice(&[ide, dlc]);
    r.extend_from_slice(&data);
    r.extend_from_slice(if tx { b"Tx" } else { b"Rx" });
    r
}

fn sample_records() -> Vec<Vec<u8>> {
    vec![
        standard_record(0.5, 5.0, 0x0B0, 0, 8, [1, 2, 3, 4, 5, 6, 7, 8], false),
        standard_record(0.25, 5.0, 0xCF2_4064, 1, 8, [9; 8], true),
        standard_record(1.0, 5.0, 0x7E5, 0, 2, [0xAA, 0xBB, 0, 0, 0, 0, 0, 0], false),
    ]
}

/// One sorted data group holding the standard layout, records in a single DT block.
fn standard_file(prefix: &str, records: &[Vec<u8>], start_flags: u8) -> Vec<u8> {
    let mut w = Writer::new(start_flags);
    let channels = w.channels(&standard_channels(prefix));
    let group = w.channel_group(0, channels, "CAN4", 1, records.len() as u64, 0x2, 32, 0);
    let data = w.block(b"##DT", &[], &records.concat());
    w.data_group(None, group, data, 0);
    w.buf
}

fn check_sample_frames(log: &CanLog) {
    assert_eq!(log.frames.len(), 3);
    let first = &log.frames[0];
    assert_eq!(first.time, 0.25);
    assert_eq!(first.id, 0xCF2_4064);
    assert!(first.extended);
    assert!(first.tx);
    assert_eq!(first.data, vec![9; 8]);

    let second = &log.frames[1];
    assert_eq!(second.time, 0.5);
    assert_eq!(second.bus_channel, 5);
    assert_eq!(second.id, 0x0B0);
    assert!(!second.extended);
    assert!(!second.tx);
    assert!(!second.fd);
    assert_eq!(second.dlc, 8);
    assert_eq!(second.data, vec![1, 2, 3, 4, 5, 6, 7, 8]);

    let third = &log.frames[2];
    assert_eq!(third.dlc, 2);
    assert_eq!(third.data, vec![0xAA, 0xBB]);
}

#[test]
fn reads_sorted_frames_in_time_order() {
    let log = parse_can_log(&standard_file("CAN_DataFrame.", &sample_records(), 1)).unwrap();
    check_sample_frames(&log);
    assert_eq!(log.start.ns, START_NS);
    assert!(log.warnings.is_empty());
}

#[test]
fn qualifies_bare_child_names() {
    let log = parse_can_log(&standard_file("", &sample_records(), 1)).unwrap();
    check_sample_frames(&log);
}

#[test]
fn reads_transposed_deflate_blocks_in_a_list() {
    let records = sample_records().concat();
    let mut w = Writer::new(1);
    let channels = w.channels(&standard_channels("CAN_DataFrame."));
    let group = w.channel_group(0, channels, "CAN4", 1, 3, 0x2, 32, 0);
    // The first block ends 8 bytes into the second record, which leaves an
    // incomplete row in the transposed block and splits a record across blocks.
    let first = w.deflated(&records[..40], Some(32));
    let second = w.deflated(&records[40..], None);
    let mut dl_data = vec![0u8; 4];
    dl_data.extend_from_slice(&2u32.to_le_bytes());
    dl_data.extend_from_slice(&0u64.to_le_bytes());
    dl_data.extend_from_slice(&40u64.to_le_bytes());
    let list = w.block(b"##DL", &[0, first, second], &dl_data);
    let header_list = w.block(b"##HL", &[list], &[0, 0, 1, 0, 0, 0, 0, 0]);
    w.data_group(None, group, header_list, 0);
    check_sample_frames(&parse_can_log(&w.buf).unwrap());
}

#[test]
fn reads_unsorted_groups_and_skips_other_records() {
    let mut w = Writer::new(1);
    let can = w.channels(&standard_channels("CAN_DataFrame."));
    let signal = w.channels(&[time_channel(4, 64)]);
    let vlsd = w.channels(&[cn("Payload", 10, 0, 0)]);
    let vlsd_group = w.channel_group(0, vlsd, "VLSD", 3, 1, 0x1, 0, 0);
    let signal_group = w.channel_group(vlsd_group, signal, "Signals", 2, 2, 0, 8, 0);
    let can_group = w.channel_group(signal_group, can, "CAN5", 1, 3, 0x2, 32, 0);

    let mut data = Vec::new();
    let records = sample_records();
    data.push(2);
    data.extend_from_slice(&0.1f64.to_le_bytes());
    data.push(1);
    data.extend_from_slice(&records[0]);
    data.push(3);
    data.extend_from_slice(&3u32.to_le_bytes());
    data.extend_from_slice(b"abc");
    data.push(1);
    data.extend_from_slice(&records[1]);
    data.push(2);
    data.extend_from_slice(&0.2f64.to_le_bytes());
    data.push(1);
    data.extend_from_slice(&records[2]);
    let block = w.block(b"##DT", &[], &data);
    w.data_group(None, can_group, block, 1);

    let log = parse_can_log(&w.buf).unwrap();
    check_sample_frames(&log);
    assert!(log.warnings.is_empty());
}

/// Time as u64 ticks of 10 µs, ID with bit 31 for extended, no BusChannel or
/// IDE channel, numeric Dir, CAN FD fields and 64 data bytes.
fn fd_file(records: &[Vec<u8>]) -> Vec<u8> {
    let mut w = Writer::new(1);
    let ticks = w.linear(0.0, 1e-5);
    let mut time = time_channel(0, 64);
    time.conversion = ticks;
    let mut frame = cn("CAN_DataFrame", 10, 8, 560);
    frame.children = vec![
        cn("ID", 0, 8, 32),
        cn("DLC", 0, 12, 4),
        Cn {
            bit_offset: 4,
            ..cn("EDL", 0, 12, 1)
        },
        Cn {
            bit_offset: 5,
            ..cn("BRS", 0, 12, 1)
        },
        cn("DataBytes", 10, 13, 512),
        cn("Dir", 0, 77, 8),
    ];
    let channels = w.channels(&[time, frame]);
    let group = w.channel_group(0, channels, "CANFD", 1, records.len() as u64, 0x2, 78, 0);
    let data = w.block(b"##DT", &[], &records.concat());
    w.data_group(None, group, data, 0);
    w.buf
}

fn fd_record(ticks: u64, id: u32, dlc: u8, fd: bool, brs: bool, fill: u8, tx: bool) -> Vec<u8> {
    let mut r = Vec::with_capacity(78);
    r.extend_from_slice(&ticks.to_le_bytes());
    r.extend_from_slice(&id.to_le_bytes());
    r.push(dlc | (u8::from(fd) << 4) | (u8::from(brs) << 5));
    r.extend_from_slice(&[fill; 64]);
    r.push(u8::from(tx));
    r
}

#[test]
fn reads_can_fd_frames_with_converted_time() {
    let records = [
        fd_record(250, 0x8000_0123, 13, true, true, 0x11, true),
        fd_record(100, 0x456, 3, false, false, 0x22, false),
    ];
    let log = parse_can_log(&fd_file(&records)).unwrap();
    assert_eq!(log.frames.len(), 2);

    let classic = &log.frames[0];
    assert!((classic.time - 0.001).abs() < 1e-12);
    assert_eq!(classic.bus_channel, 1, "no BusChannel: numbered by group");
    assert_eq!(classic.id, 0x456);
    assert!(!classic.extended);
    assert!(!classic.fd);
    assert_eq!(classic.data, vec![0x22; 3]);

    let fd = &log.frames[1];
    assert!((fd.time - 0.0025).abs() < 1e-12);
    assert_eq!(fd.id, 0x123);
    assert!(fd.extended, "bit 31 of the raw ID marks an extended frame");
    assert!(fd.fd && fd.brs && !fd.esi && fd.tx);
    assert_eq!(fd.dlc, 13);
    assert_eq!(fd.data, vec![0x11; 32]);
}

#[test]
fn skips_frames_with_the_invalidation_bit_set() {
    let mut w = Writer::new(1);
    let mut channels = standard_channels("CAN_DataFrame.");
    channels[1].children[1].flags = 0x2;
    channels[1].children[1].inval_pos = 3;
    let channels = w.channels(&channels);
    let group = w.channel_group(0, channels, "CAN4", 1, 3, 0x2, 32, 1);
    let mut data = Vec::new();
    for (i, record) in sample_records().iter().enumerate() {
        data.extend_from_slice(record);
        data.push(if i == 1 { 0b1000 } else { 0b0100 });
    }
    let block = w.block(b"##DT", &[], &data);
    w.data_group(None, group, block, 0);

    let log = parse_can_log(&w.buf).unwrap();
    let ids: Vec<u32> = log.frames.iter().map(|f| f.id).collect();
    assert_eq!(ids, vec![0x0B0, 0x7E5]);
}

#[test]
fn warns_when_records_are_missing() {
    let mut bytes = standard_file("CAN_DataFrame.", &sample_records(), 1);
    // Claim one more record than the data block holds.
    let cg = find_block(&bytes, b"##CG");
    bytes[cg + 24 + 6 * 8 + 8..cg + 24 + 6 * 8 + 16].copy_from_slice(&4u64.to_le_bytes());
    let log = parse_can_log(&bytes).unwrap();
    assert_eq!(log.frames.len(), 3);
    assert_eq!(log.warnings.len(), 1, "{:?}", log.warnings);
}

fn find_block(bytes: &[u8], id: &[u8; 4]) -> usize {
    (64..bytes.len())
        .step_by(8)
        .find(|&i| &bytes[i..i + 4] == id)
        .unwrap()
}

#[test]
fn refuses_files_with_only_decoded_signals() {
    let mut w = Writer::new(1);
    let channels = w.channels(&[time_channel(4, 64), cn("EngineSpeed", 4, 8, 64)]);
    let group = w.channel_group(0, channels, "Signals", 1, 0, 0, 16, 0);
    w.data_group(None, group, 0, 0);
    assert!(matches!(parse_can_log(&w.buf), Err(Mf4Error::NoCanFrames)));
}

#[test]
fn refuses_other_formats() {
    assert!(matches!(parse_can_log(b"LOGG"), Err(Mf4Error::NotMdf)));
    assert!(matches!(parse_can_log(&[0u8; 200]), Err(Mf4Error::NotMdf)));
    let mdf3 = Writer::with_id(b"MDF     ", 330, 0).buf;
    assert!(matches!(
        parse_can_log(&mdf3),
        Err(Mf4Error::UnsupportedVersion(330))
    ));
    let unfinished = Writer::with_id(b"UnFinMF ", 410, 0).buf;
    assert!(matches!(
        parse_can_log(&unfinished),
        Err(Mf4Error::NotFinalized)
    ));
}

#[test]
fn damaged_files_fail_without_panicking() {
    let records: Vec<Vec<u8>> = sample_records();
    for bytes in [
        standard_file("CAN_DataFrame.", &records, 1),
        fd_file(&[fd_record(1, 2, 8, true, false, 3, false)]),
    ] {
        for len in 0..bytes.len() {
            let _ = parse_can_log(&bytes[..len]);
        }
        for i in 0..bytes.len() {
            for flip in [0xFF, 0x80, 0x01] {
                let mut damaged = bytes.clone();
                damaged[i] ^= flip;
                let _ = parse_can_log(&damaged);
            }
        }
    }
}

#[test]
fn wall_clock_start_follows_the_time_flags() {
    let mut start = StartTime {
        ns: START_NS,
        tz_offset_min: -300,
        dst_offset_min: 60,
        flags: 0,
    };
    assert_eq!(
        start.wall_clock_ns(),
        START_NS as i64,
        "UTC with no offsets"
    );
    start.flags = 0x1;
    assert_eq!(start.wall_clock_ns(), START_NS as i64, "already local time");
    start.flags = 0x2;
    assert_eq!(
        start.wall_clock_ns(),
        START_NS as i64 - 240 * 60_000_000_000,
        "UTC shifted by the stored offsets"
    );
}
