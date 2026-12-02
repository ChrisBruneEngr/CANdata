//! Reads raw CAN frames from ASAM MDF 4 (`.mf4`) bus-logging files.
//!
//! A bus logger stores CAN traffic in channel groups whose channels are the
//! fields of a frame: `CAN_DataFrame.ID`, `CAN_DataFrame.DataBytes` and so on,
//! as the ASAM MDF bus-logging standard sets out. This crate reads those groups
//! and nothing else. A file holding only decoded signals is refused with
//! [`Mf4Error::NoCanFrames`].
//!
//! Handled: finalized MDF 4.00–4.2x files; sorted and unsorted data groups;
//! DT, DZ (deflate and transposed deflate), DL and HL data blocks; a time
//! channel with no conversion or a linear one; classic CAN and CAN FD frames
//! with fixed-size data bytes; invalidation bits on the ID channel. Anything
//! else fails with an error naming what it found, rather than guessing.

mod blocks;
mod error;

#[cfg(test)]
mod tests;

pub use error::Mf4Error;

use blocks::{ID_BLOCK_SIZE, MdfBytes};
use error::malformed;
use std::path::Path;

/// Payload length for each CAN FD DLC value.
const FD_LENGTHS: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 12, 16, 20, 24, 32, 48, 64];

/// The 29 bits of a CAN ID.
const ID_MASK: u64 = 0x1FFF_FFFF;

/// Bit 31 of a raw ID: some writers mark extended frames there instead of (or
/// as well as) in an `IDE` channel.
const ID_EXTENDED_BIT: u64 = 0x8000_0000;

/// One CAN frame.
#[derive(Debug, Clone, PartialEq)]
pub struct CanFrame {
    /// Seconds since the recording start in the file header.
    pub time: f64,
    /// The bus the frame was logged on, as the file numbers it.
    pub bus_channel: u16,
    /// The 11- or 29-bit identifier, without any extended-frame flag bit.
    pub id: u32,
    /// True for a 29-bit identifier.
    pub extended: bool,
    /// The data length code. For a file without a DLC channel, the code that
    /// matches the data length.
    pub dlc: u8,
    /// The payload, trimmed to the frame's length.
    pub data: Vec<u8>,
    /// A CAN FD frame (EDL set).
    pub fd: bool,
    /// CAN FD bit-rate switch.
    pub brs: bool,
    /// CAN FD error-state indicator.
    pub esi: bool,
    /// Sent by the logger rather than received.
    pub tx: bool,
}

/// The recording start stored in the file header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StartTime {
    /// Nanoseconds since 1970-01-01, as stored.
    pub ns: u64,
    /// Time zone offset in minutes, valid when `flags` bit 1 is set.
    pub tz_offset_min: i16,
    /// Daylight saving offset in minutes, valid when `flags` bit 1 is set.
    pub dst_offset_min: i16,
    /// Bit 0: `ns` is local time rather than UTC. Bit 1: the offsets are valid.
    pub flags: u8,
}

impl StartTime {
    /// The logger's wall-clock time at the start, as nanoseconds since 1970 on
    /// a clock read as if it were UTC. This is how BLF files store their start,
    /// so MDF and BLF recordings of the same moment line up.
    pub fn wall_clock_ns(&self) -> i64 {
        let ns = i64::try_from(self.ns).unwrap_or(i64::MAX);
        let local = self.flags & 0x1 != 0;
        let offsets_valid = self.flags & 0x2 != 0;
        if local || !offsets_valid {
            ns
        } else {
            let offset_min = i64::from(self.tz_offset_min) + i64::from(self.dst_offset_min);
            ns.saturating_add(offset_min * 60_000_000_000)
        }
    }
}

/// Every CAN frame in a file, in time order.
#[derive(Debug, Clone, Default)]
pub struct CanLog {
    /// The recording start from the file header.
    pub start: StartTime,
    /// The frames of all CAN groups, sorted by time.
    pub frames: Vec<CanFrame>,
    /// Problems that did not stop the file loading, e.g. a cut-short group.
    pub warnings: Vec<String>,
}

/// Read every raw CAN frame from the MDF 4 file at `path`.
pub fn read_can_log(path: impl AsRef<Path>) -> Result<CanLog, Mf4Error> {
    let bytes = std::fs::read(path)?;
    parse_can_log(&bytes)
}

/// Read every raw CAN frame from an MDF 4 file held in memory.
pub fn parse_can_log(bytes: &[u8]) -> Result<CanLog, Mf4Error> {
    check_identification(bytes)?;
    let file = MdfBytes { buf: bytes };
    let header = file.expect(ID_BLOCK_SIZE as u64, b"##HD")?;
    let mut log = CanLog {
        start: StartTime {
            ns: header.u64(0)?,
            tz_offset_min: header.i16(8)?,
            dst_offset_min: header.i16(10)?,
            flags: header.u8(12)?,
        },
        ..CanLog::default()
    };

    let mut can_groups = 0u16;
    let mut data_group = header.link(0);
    let mut visited = 0;
    while data_group != 0 {
        visited += 1;
        if visited > file.max_chain_len() {
            return Err(malformed("data group chain loops back on itself"));
        }
        let dg = file.expect(data_group, b"##DG")?;
        let record_id_size = dg.u8(0)?;
        let groups = read_channel_groups(&file, dg.link(1))?;
        if groups.iter().any(Group::is_can) {
            let data = file.data(dg.link(2))?;
            let records = split_records(&groups, &data, record_id_size, &mut log.warnings)?;
            for (group, offsets) in groups.iter().zip(&records) {
                if group.is_can() {
                    can_groups += 1;
                    extract_frames(group, &data, offsets, can_groups, &mut log)?;
                }
            }
        }
        data_group = dg.link(0);
    }

    if can_groups == 0 {
        return Err(Mf4Error::NoCanFrames);
    }
    // Stable, so frames with equal times keep their group and logging order.
    log.frames.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(log)
}

/// Check the 64-byte identification block: an MDF 4 file, finalized.
fn check_identification(bytes: &[u8]) -> Result<(), Mf4Error> {
    if bytes.len() < ID_BLOCK_SIZE {
        return Err(Mf4Error::NotMdf);
    }
    match &bytes[0..8] {
        b"MDF     " => {}
        b"UnFinMF " => return Err(Mf4Error::NotFinalized),
        _ => return Err(Mf4Error::NotMdf),
    }
    let version = u16::from_le_bytes([bytes[28], bytes[29]]);
    if !(400..500).contains(&version) {
        return Err(Mf4Error::UnsupportedVersion(version));
    }
    Ok(())
}

/// How a channel's raw value becomes its physical value.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Conversion {
    Identity,
    Linear {
        offset: f64,
        factor: f64,
    },
    /// Any other conversion type, by its MDF number.
    Other(u8),
}

impl Conversion {
    fn apply(self, raw: f64) -> f64 {
        match self {
            Conversion::Linear { offset, factor } => offset + factor * raw,
            _ => raw,
        }
    }
}

/// The parts of a channel block needed to read its values.
#[derive(Debug, Clone)]
struct Channel {
    /// Name, qualified with its parent's name for a nested channel.
    name: String,
    /// 0 fixed length, 1 variable length, 2 master, 3 virtual master, …
    cn_type: u8,
    /// 1 for a time channel.
    sync_type: u8,
    /// 0/1 unsigned LE/BE, 2/3 signed LE/BE, 4/5 float LE/BE, 6–9 strings, 10 bytes.
    data_type: u8,
    bit_offset: u8,
    byte_offset: u32,
    bit_count: u32,
    /// Bit 0: every value invalid. Bit 1: the invalidation bit is in use.
    flags: u32,
    inval_bit_pos: u32,
    conversion: Conversion,
}

impl Channel {
    fn is_time_master(&self) -> bool {
        matches!(self.cn_type, 2 | 3) && self.sync_type == 1
    }

    /// The frame field this channel holds (`ID`, `DataBytes`, …), if any.
    fn frame_field(&self) -> Option<&str> {
        self.name.strip_prefix("CAN_DataFrame.")
    }
}

/// The parts of a channel group block needed to find and read its records.
#[derive(Debug, Clone)]
struct Group {
    name: String,
    record_id: u64,
    cycle_count: u64,
    /// Bit 0: a variable-length signal data group.
    flags: u16,
    data_bytes: u32,
    inval_bytes: u32,
    channels: Vec<Channel>,
}

impl Group {
    fn is_can(&self) -> bool {
        self.channels.iter().any(|c| c.frame_field().is_some())
    }

    fn is_vlsd(&self) -> bool {
        self.flags & 0x1 != 0
    }

    fn record_len(&self) -> usize {
        self.data_bytes as usize + self.inval_bytes as usize
    }

    fn field(&self, field: &str) -> Option<&Channel> {
        self.channels
            .iter()
            .find(|c| c.frame_field() == Some(field))
    }
}

fn read_channel_groups(file: &MdfBytes, first: u64) -> Result<Vec<Group>, Mf4Error> {
    let mut groups = Vec::new();
    let mut addr = first;
    while addr != 0 {
        if groups.len() > file.max_chain_len() {
            return Err(malformed("channel group chain loops back on itself"));
        }
        let cg = file.expect(addr, b"##CG")?;
        let mut channels = Vec::new();
        read_channels(file, cg.link(1), None, &mut channels, 0)?;
        let mut name = file.text(cg.link(2))?;
        if name.is_empty() {
            name = format!("group {}", groups.len() + 1);
        }
        groups.push(Group {
            name,
            record_id: cg.u64(0)?,
            cycle_count: cg.u64(8)?,
            flags: cg.u16(16)?,
            data_bytes: cg.u32(24)?,
            inval_bytes: cg.u32(28)?,
            channels,
        });
        addr = cg.link(0);
    }
    Ok(groups)
}

/// Read a channel chain and, depth first, the channels nested under each one.
/// A nested channel stored with a bare name (`ID`) gets its parent's name in
/// front (`CAN_DataFrame.ID`); writers differ on which they store.
fn read_channels(
    file: &MdfBytes,
    first: u64,
    parent: Option<&str>,
    out: &mut Vec<Channel>,
    depth: usize,
) -> Result<(), Mf4Error> {
    if depth > 8 {
        return Err(malformed("channels nest too deeply"));
    }
    let mut addr = first;
    let mut count = 0;
    while addr != 0 {
        count += 1;
        if count > file.max_chain_len() {
            return Err(malformed("channel chain loops back on itself"));
        }
        let cn = file.expect(addr, b"##CN")?;
        let mut name = file.text(cn.link(2))?;
        if let Some(parent) = parent
            && !name.contains('.')
        {
            name = format!("{parent}.{name}");
        }
        let channel = Channel {
            name,
            cn_type: cn.u8(0)?,
            sync_type: cn.u8(1)?,
            data_type: cn.u8(2)?,
            bit_offset: cn.u8(3)?,
            byte_offset: cn.u32(4)?,
            bit_count: cn.u32(8)?,
            flags: cn.u32(12)?,
            inval_bit_pos: cn.u32(16)?,
            conversion: read_conversion(file, cn.link(4))?,
        };
        let composition = cn.link(1);
        let parent_name = channel.name.clone();
        out.push(channel);
        // A composition is either nested channels or an array (##CA), which
        // frame groups don't use.
        if composition != 0 && file.block(composition)?.id == b"##CN" {
            read_channels(file, composition, Some(&parent_name), out, depth + 1)?;
        }
        addr = cn.link(0);
    }
    Ok(())
}

fn read_conversion(file: &MdfBytes, addr: u64) -> Result<Conversion, Mf4Error> {
    if addr == 0 {
        return Ok(Conversion::Identity);
    }
    let cc = file.expect(addr, b"##CC")?;
    Ok(match cc.u8(0)? {
        0 => Conversion::Identity,
        1 => Conversion::Linear {
            offset: cc.f64(24)?,
            factor: cc.f64(32)?,
        },
        other => Conversion::Other(other),
    })
}

/// Where each group's records start in the data group's bytes. With no
/// record IDs the data holds one group's records back to back; with them,
/// every record starts with the ID of the group it belongs to.
fn split_records(
    groups: &[Group],
    data: &[u8],
    record_id_size: u8,
    warnings: &mut Vec<String>,
) -> Result<Vec<Vec<usize>>, Mf4Error> {
    let mut offsets = vec![Vec::new(); groups.len()];

    if record_id_size == 0 {
        let [group] = groups else {
            return Err(malformed(
                "a data group holds several channel groups but no record IDs",
            ));
        };
        let len = group.record_len();
        if len == 0 {
            return Err(malformed(format!("{}: records of zero length", group.name)));
        }
        let available = data.len() / len;
        let count = usize::try_from(group.cycle_count).unwrap_or(usize::MAX);
        if available < count {
            warnings.push(format!(
                "{}: the file holds {available} of its {count} records",
                group.name
            ));
        }
        offsets[0] = (0..available.min(count)).map(|i| i * len).collect();
        return Ok(offsets);
    }

    let id_size = match record_id_size {
        1 | 2 | 4 | 8 => record_id_size as usize,
        other => return Err(malformed(format!("record ID size of {other} bytes"))),
    };
    let mut pos = 0;
    while pos < data.len() {
        let Some(id_bytes) = data.get(pos..pos + id_size) else {
            warnings.push("the last record is cut short".to_string());
            break;
        };
        let mut id = [0u8; 8];
        id[..id_size].copy_from_slice(id_bytes);
        let id = u64::from_le_bytes(id);
        let Some(index) = groups.iter().position(|g| g.record_id == id) else {
            return Err(malformed(format!(
                "a record has ID {id}, which no channel group in its data group uses"
            )));
        };
        let group = &groups[index];
        let start = pos + id_size;
        let end = if group.is_vlsd() {
            let len = data
                .get(start..start + 4)
                .map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
            len.map(|len| start + 4 + len)
        } else {
            offsets[index].push(start);
            Some(start + group.record_len())
        };
        match end {
            Some(end) if end <= data.len() && end > pos => pos = end,
            _ => {
                if !group.is_vlsd() {
                    offsets[index].pop();
                }
                warnings.push(format!("{}: the last record is cut short", group.name));
                break;
            }
        }
    }
    Ok(offsets)
}

/// Check that a channel's value lies inside the record's data bytes and is
/// stored in a way `read_raw` can read.
fn check_layout(group: &Group, channel: &Channel, numeric: bool) -> Result<(), Mf4Error> {
    let what = || format!("{}: channel {}", group.name, channel.name);
    let end_bit = u64::from(channel.byte_offset) * 8
        + u64::from(channel.bit_offset)
        + u64::from(channel.bit_count);
    if channel.bit_offset > 7 {
        return Err(malformed(format!("{} has a bit offset above 7", what())));
    }
    if channel.bit_count == 0 || end_bit > u64::from(group.data_bytes) * 8 {
        return Err(malformed(format!("{} lies outside its record", what())));
    }
    if channel.cn_type == 1 {
        return Err(Mf4Error::Unsupported(format!(
            "{} has variable-length values",
            what()
        )));
    }
    if channel.flags & 0x2 != 0
        && u64::from(channel.inval_bit_pos) >= u64::from(group.inval_bytes) * 8
    {
        return Err(malformed(format!(
            "{} has its invalidation bit outside the record",
            what()
        )));
    }
    if numeric {
        let byte_aligned = channel.bit_offset == 0 && channel.bit_count.is_multiple_of(8);
        let supported = match channel.data_type {
            0 | 2 => channel.bit_count <= 64,
            1 | 3 => channel.bit_count <= 64 && byte_aligned,
            4 | 5 => matches!(channel.bit_count, 32 | 64) && channel.bit_offset == 0,
            _ => false,
        };
        if !supported {
            return Err(Mf4Error::Unsupported(format!(
                "{} has data type {} with {} bits",
                what(),
                channel.data_type,
                channel.bit_count
            )));
        }
    }
    Ok(())
}

/// The raw bits of a numeric channel. Assumes `check_layout` passed.
fn read_raw(record: &[u8], channel: &Channel) -> u64 {
    let start = channel.byte_offset as usize;
    let bits = channel.bit_offset as u32 + channel.bit_count;
    let len = bits.div_ceil(8) as usize;
    let bytes = &record[start..start + len];
    let big_endian = matches!(channel.data_type, 1 | 3 | 5);
    let mut acc: u128 = 0;
    if big_endian {
        for &b in bytes {
            acc = (acc << 8) | u128::from(b);
        }
    } else {
        for &b in bytes.iter().rev() {
            acc = (acc << 8) | u128::from(b);
        }
        acc >>= channel.bit_offset;
    }
    let mask = if channel.bit_count >= 64 {
        u128::from(u64::MAX)
    } else {
        (1u128 << channel.bit_count) - 1
    };
    (acc & mask) as u64
}

/// A numeric channel's value as stored (no conversion).
fn read_number(record: &[u8], channel: &Channel) -> f64 {
    let raw = read_raw(record, channel);
    match channel.data_type {
        2 | 3 => {
            let shift = 64 - channel.bit_count.min(64);
            (((raw << shift) as i64) >> shift) as f64
        }
        4 | 5 if channel.bit_count == 32 => f64::from(f32::from_bits(raw as u32)),
        4 | 5 => f64::from_bits(raw),
        _ => raw as f64,
    }
}

fn is_set(record: &[u8], channel: &Channel) -> bool {
    read_raw(record, channel) != 0
}

/// Whether the record marks this channel's value as invalid.
fn is_invalid(record: &[u8], channel: &Channel, data_bytes: u32) -> bool {
    if channel.flags & 0x2 == 0 {
        return false;
    }
    let byte = data_bytes as usize + (channel.inval_bit_pos / 8) as usize;
    record[byte] & (1 << (channel.inval_bit_pos % 8)) != 0
}

/// The direction channel: a string such as "Tx"/"Rx", or a number where 1 is Tx.
fn read_is_tx(record: &[u8], channel: &Channel) -> bool {
    if !(6..=9).contains(&channel.data_type) {
        return read_number(record, channel) == 1.0;
    }
    let start = channel.byte_offset as usize;
    let bytes = &record[start..start + (channel.bit_count / 8) as usize];
    let text = match channel.data_type {
        8 | 9 => {
            let units: Vec<u16> = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|&pair| {
                    if channel.data_type == 8 {
                        u16::from_le_bytes(pair)
                    } else {
                        u16::from_be_bytes(pair)
                    }
                })
                .collect();
            String::from_utf16_lossy(&units)
        }
        _ => String::from_utf8_lossy(bytes).into_owned(),
    };
    text.trim_matches(|c: char| c == '\0' || c.is_whitespace())
        .to_ascii_lowercase()
        .starts_with("tx")
}

/// Smallest DLC whose length holds `len` bytes.
fn dlc_for_len(len: usize) -> u8 {
    FD_LENGTHS
        .iter()
        .position(|&l| usize::from(l) >= len)
        .unwrap_or(15) as u8
}

/// Turn one CAN group's records into frames on `log`. `group_number` counts
/// CAN groups from 1 and numbers the bus when the file has no `BusChannel`.
fn extract_frames(
    group: &Group,
    data: &[u8],
    offsets: &[usize],
    group_number: u16,
    log: &mut CanLog,
) -> Result<(), Mf4Error> {
    let missing = |field: &str| {
        malformed(format!(
            "{}: the CAN frames have no {field} channel",
            group.name
        ))
    };
    let id = group.field("ID").ok_or_else(|| missing("ID"))?;
    let bytes = group
        .field("DataBytes")
        .ok_or_else(|| missing("DataBytes"))?;
    let time = group
        .channels
        .iter()
        .find(|c| c.is_time_master())
        .ok_or_else(|| missing("time"))?;
    if let Conversion::Other(kind) = time.conversion {
        return Err(Mf4Error::Unsupported(format!(
            "{}: time channel uses conversion type {kind}",
            group.name
        )));
    }

    check_layout(group, id, true)?;
    check_layout(group, bytes, false)?;
    if bytes.bit_offset != 0 || !bytes.bit_count.is_multiple_of(8) {
        return Err(Mf4Error::Unsupported(format!(
            "{}: data bytes that don't start on a byte",
            group.name
        )));
    }
    if time.cn_type == 2 {
        check_layout(group, time, true)?;
    }
    let optional = |field: &str, numeric: bool| -> Result<Option<&Channel>, Mf4Error> {
        let channel = group.field(field);
        if let Some(channel) = channel {
            check_layout(group, channel, numeric)?;
        }
        Ok(channel)
    };
    let bus = optional("BusChannel", true)?;
    let ide = optional("IDE", true)?;
    let dlc = optional("DLC", true)?;
    let data_length = optional("DataLength", true)?;
    let edl = optional("EDL", true)?;
    let brs = optional("BRS", true)?;
    let esi = optional("ESI", true)?;
    let dir = group.field("Dir");
    if let Some(dir) = dir {
        check_layout(group, dir, !(6..=9).contains(&dir.data_type))?;
    }
    if id.flags & 0x1 != 0 {
        log.warnings
            .push(format!("{}: every frame is marked invalid", group.name));
        return Ok(());
    }

    let record_len = group.record_len();
    let bytes_start = bytes.byte_offset as usize;
    let bytes_len = (bytes.bit_count / 8) as usize;
    let mut overlong = 0usize;
    let mut bad_time = 0usize;
    log.frames.reserve(offsets.len());

    for (index, &offset) in offsets.iter().enumerate() {
        let record = &data[offset..offset + record_len];
        if is_invalid(record, id, group.data_bytes) {
            continue;
        }
        let raw_time = if time.cn_type == 3 {
            index as f64
        } else {
            read_number(record, time)
        };
        let t = time.conversion.apply(raw_time);
        if !t.is_finite() {
            bad_time += 1;
            continue;
        }

        let raw_id = read_raw(record, id);
        let frame_id = (raw_id & ID_MASK) as u32;
        let extended = ide.is_some_and(|c| is_set(record, c))
            || raw_id & ID_EXTENDED_BIT != 0
            || frame_id > 0x7FF;
        let fd = edl.is_some_and(|c| is_set(record, c));
        let dlc_value = dlc.map(|c| read_raw(record, c).min(15) as u8);
        let stored = &record[bytes_start..bytes_start + bytes_len];
        let mut len = match (data_length, dlc_value) {
            (Some(c), _) => read_raw(record, c) as usize,
            (None, Some(code)) if fd => usize::from(FD_LENGTHS[usize::from(code)]),
            (None, Some(code)) => usize::from(code.min(8)),
            (None, None) => stored.len(),
        };
        if len > stored.len() {
            overlong += 1;
            len = stored.len();
        }

        log.frames.push(CanFrame {
            time: t,
            bus_channel: bus
                .map(|c| {
                    read_number(record, c)
                        .round()
                        .clamp(0.0, f64::from(u16::MAX)) as u16
                })
                .unwrap_or(group_number),
            id: frame_id,
            extended,
            dlc: dlc_value.unwrap_or_else(|| dlc_for_len(len)),
            data: stored[..len].to_vec(),
            fd,
            brs: brs.is_some_and(|c| is_set(record, c)),
            esi: esi.is_some_and(|c| is_set(record, c)),
            tx: dir.is_some_and(|c| read_is_tx(record, c)),
        });
    }

    if overlong > 0 {
        log.warnings.push(format!(
            "{}: {overlong} frames claim more data than the file stores for them; \
             they were cut to the stored bytes",
            group.name
        ));
    }
    if bad_time > 0 {
        log.warnings.push(format!(
            "{}: {bad_time} frames with an unreadable time were skipped",
            group.name
        ));
    }
    Ok(())
}
