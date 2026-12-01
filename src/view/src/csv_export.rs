//! CSV export: decoded signals (scaled by the DBC, as plotted) and Math
//! signals, sampled at a fixed time step.
//!
//! The file has three header rows (message name, signal name, unit) and one
//! row per time step. The first column is the time; every other column holds its signal's
//! latest value at or before that time (sample and hold), and stays empty
//! until the signal's first sample.
//!
//! Writing walks the time-sorted log once alongside the time steps, so memory
//! does not grow with the number of signals or the length of the log.

use crate::app::CanDataApp;
use crate::ui::views::chart_view::{display_unit, frame_fields, MATH_ID_PREFIX};
use blf::LogObject;
use parser::dbc::DbcDatabase;
use parser::ldf::LdfDatabase;
use std::collections::{HashMap, HashSet};
use std::io::Write;

/// Most rows one export may write; a smaller time step past this is refused.
pub const MAX_ROWS: u64 = 50_000_000;

/// Which bus a decoded signal is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Bus {
    Can,
    Lin,
}

/// A signal decoded from frames: its bus, channel, message ID and name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FrameSignal {
    pub bus: Bus,
    pub channel: u16,
    pub msg_id: u32,
    pub signal: String,
}

/// Where a column's values come from.
#[derive(Clone, Debug)]
pub enum Source {
    /// Decoded from the log's frames while writing.
    Frame(FrameSignal),
    /// Already computed (time, value) samples in time order, e.g. a Math signal.
    Samples(Vec<(f64, f64)>),
}

/// One CSV column after the time.
#[derive(Clone, Debug)]
pub struct Column {
    /// The message (or LIN frame) name; "Math" for a Math signal.
    pub message: String,
    pub signal: String,
    pub unit: String,
    /// Decimal places written for its values.
    pub decimals: usize,
    pub source: Source,
}

/// The databases frames are decoded with, by channel.
#[derive(Clone, Default)]
pub struct Databases {
    pub dbc: HashMap<u16, DbcDatabase>,
    pub ldf: HashMap<u16, LdfDatabase>,
}

/// The time steps to write: `rows` steps of `step` seconds from `start`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeGrid {
    pub start: f64,
    pub step: f64,
    pub rows: u64,
    /// Write times from 0 (relative to `start`) instead of absolute times.
    pub zero_time: bool,
}

impl TimeGrid {
    /// The steps from `start` to `end` (inclusive, when `end` falls on a step).
    pub fn new(start: f64, end: f64, step: f64, zero_time: bool) -> Result<Self, String> {
        if !(step.is_finite() && step > 0.0) {
            return Err("The time step must be more than 0 s".into());
        }
        if !(start.is_finite() && end.is_finite()) || end < start {
            return Err("The time range is empty".into());
        }
        // The small allowance keeps an end that is a whole number of steps
        // away from being lost to rounding.
        let steps = ((end - start) / step + 1e-9).floor();
        if steps + 1.0 > MAX_ROWS as f64 {
            return Err(format!(
                "That would be {:.0} rows; the most is {}. Use a larger time step.",
                steps + 1.0,
                MAX_ROWS
            ));
        }
        Ok(Self { start, step, rows: steps as u64 + 1, zero_time })
    }

    /// The time of row `k`. Multiplying, not adding up steps, keeps rounding
    /// errors from building up over long logs.
    pub fn time(&self, k: u64) -> f64 {
        self.start + k as f64 * self.step
    }

    /// Decimal places for the time column: as many as the step has.
    pub fn time_decimals(&self) -> usize {
        self.step
            .to_string()
            .split_once('.')
            .map_or(0, |(_, fraction)| fraction.len())
            .min(9)
    }
}

/// Which signals to export.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum SignalChoice {
    /// Every DBC/LDF signal with data in the log, and every Math signal.
    #[default]
    All,
    /// The signals in the plot window on screen.
    Displayed,
}

/// The columns to export, and the Math signals left out because they can't
/// be computed (with why).
pub fn build_columns(app: &mut CanDataApp, choice: SignalChoice) -> (Vec<Column>, Vec<String>) {
    let (frame_signals, math_names) = match choice {
        SignalChoice::All => (
            signals_with_data(&app.messages, &app.dbc_channels, &app.ldf_channels),
            app.math_store.signals.iter().map(|s| s.name.clone()).collect(),
        ),
        SignalChoice::Displayed => {
            let mut frames = Vec::new();
            let mut math = Vec::new();
            for id in app.plot_lanes.unique_signals() {
                if let Some(name) = id.strip_prefix(MATH_ID_PREFIX) {
                    math.push(name.to_string());
                } else if let Some(signal) = parse_signal_id(&id) {
                    frames.push(signal);
                }
            }
            (frames, math)
        }
    };

    let mut columns: Vec<Column> = frame_signals
        .into_iter()
        .filter_map(|signal| frame_column(&app.dbc_channels, &app.ldf_channels, signal))
        .collect();
    disambiguate_names(&mut columns);

    let mut skipped = Vec::new();
    if !math_names.is_empty() {
        // Math signals are computed over the whole log: a zoomed plot must not
        // cut them short, and sample and hold needs the value before a window.
        let saved_zoom = (app.plot_zoom_start.take(), app.plot_zoom_end.take());
        let index = crate::math::resolve::SignalIndex::from_app(app);
        let mut cache = HashMap::new();
        for name in math_names {
            let Some(signal) = app.math_store.signals.iter().find(|s| s.name == name) else {
                continue;
            };
            let (unit, decimals) = (signal.unit.trim().to_string(), signal.decimals as usize);
            match crate::ui::views::chart_view::math_samples(app, &index, &name, app.messages.len(), &mut cache) {
                Ok(samples) => columns.push(Column {
                    message: MATH_MESSAGE.into(),
                    signal: name,
                    unit,
                    decimals,
                    source: Source::Samples(samples),
                }),
                Err(e) => skipped.push(format!("{}: {}", name, e)),
            }
        }
        (app.plot_zoom_start, app.plot_zoom_end) = saved_zoom;
    }
    (columns, skipped)
}

/// The signal in a plot signal ID, "BUS:CHANNEL:MSG_ID:NAME".
pub fn parse_signal_id(id: &str) -> Option<FrameSignal> {
    let mut parts = id.splitn(4, ':');
    let bus = match parts.next()? {
        "CAN" => Bus::Can,
        "LIN" => Bus::Lin,
        _ => return None,
    };
    let channel = parts.next()?.parse().ok()?;
    let msg_id = parts.next()?;
    let msg_id = match msg_id.strip_prefix("0x") {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => msg_id.parse().ok()?,
    };
    let signal = parts.next()?.to_string();
    Some(FrameSignal { bus, channel, msg_id, signal })
}

/// Every DBC/LDF signal that has at least one value in the log, sorted by
/// bus, channel, message name and signal name.
pub fn signals_with_data(
    messages: &[LogObject],
    dbc: &HashMap<u16, DbcDatabase>,
    ldf: &HashMap<u16, LdfDatabase>,
) -> Vec<FrameSignal> {
    let mut found: HashSet<FrameSignal> = HashSet::new();
    // Messages whose signals have all been found, so later frames are skipped.
    let mut done: HashSet<(u16, u32)> = HashSet::new();
    for msg in messages {
        let Some((id, channel, _, data)) = frame_fields(msg) else { continue };
        if !done.insert((channel, id)) {
            continue;
        }
        let mut complete = true;
        if let Some(message) = dbc.get(&channel).and_then(|db| db.messages.get(&id)) {
            for sig in message.signals.values() {
                let key = FrameSignal { bus: Bus::Can, channel, msg_id: id, signal: sig.name.clone() };
                if found.contains(&key) {
                    continue;
                }
                // A multiplexed signal counts only once a frame carries it.
                if message.is_in_frame(sig, data) {
                    found.insert(key);
                } else {
                    complete = false;
                }
            }
        }
        if let Some(frame) = ldf.get(&channel).and_then(|db| db.frames.values().find(|f| f.id == id)) {
            for mapping in &frame.signals {
                found.insert(FrameSignal {
                    bus: Bus::Lin,
                    channel,
                    msg_id: id,
                    signal: mapping.signal_name.clone(),
                });
            }
        }
        if !complete {
            done.remove(&(channel, id));
        }
    }

    let message_name = |s: &FrameSignal| -> String {
        match s.bus {
            Bus::Can => dbc.get(&s.channel).and_then(|db| db.messages.get(&s.msg_id)).map(|m| m.name.clone()),
            Bus::Lin => ldf
                .get(&s.channel)
                .and_then(|db| db.frames.values().find(|f| f.id == s.msg_id))
                .map(|f| f.name.clone()),
        }
        .unwrap_or_default()
    };
    let mut signals: Vec<FrameSignal> = found.into_iter().collect();
    signals.sort_by_cached_key(|s| (s.bus, s.channel, message_name(s), s.signal.clone(), s.msg_id));
    signals
}

/// The message-name header of Math signal columns.
pub const MATH_MESSAGE: &str = "Math";

/// The column for a decoded signal, or `None` when the databases don't know it.
fn frame_column(
    dbc: &HashMap<u16, DbcDatabase>,
    ldf: &HashMap<u16, LdfDatabase>,
    signal: FrameSignal,
) -> Option<Column> {
    let (message, unit, decimals) = match signal.bus {
        Bus::Can => {
            let message = dbc.get(&signal.channel)?.messages.get(&signal.msg_id)?;
            let sig = message.signals.get(&signal.signal)?;
            (message.name.clone(), display_unit(&sig.unit).to_string(), sig.decimal_places())
        }
        Bus::Lin => {
            let frame = ldf.get(&signal.channel)?.frames.values().find(|f| f.id == signal.msg_id)?;
            frame.signals.iter().find(|m| m.signal_name == signal.signal)?;
            (frame.name.clone(), String::new(), 0)
        }
    };
    Some(Column { message, signal: signal.signal.clone(), unit, decimals, source: Source::Frame(signal) })
}

/// Give columns that share a message and signal name (the same message on
/// two channels) the bus and channel after the message name, so every
/// column's headers are different.
fn disambiguate_names(columns: &mut [Column]) {
    let mut counts: HashMap<(String, String), usize> = HashMap::new();
    for column in columns.iter() {
        *counts.entry((column.message.clone(), column.signal.clone())).or_default() += 1;
    }
    for column in columns.iter_mut() {
        if counts[&(column.message.clone(), column.signal.clone())] > 1 {
            if let Source::Frame(s) = &column.source {
                let bus = if s.bus == Bus::Can { "CAN" } else { "LIN" };
                column.message = format!("{} ({} {})", column.message, bus, s.channel);
            }
        }
    }
}

/// The time span of the frames in the log, in seconds.
pub fn log_time_range(messages: &[LogObject]) -> Option<(f64, f64)> {
    messages
        .iter()
        .filter_map(|msg| frame_fields(msg).map(|(_, _, ts, _)| ts as f64 / 1_000_000_000.0))
        .fold(None, |range, t| match range {
            None => Some((t, t)),
            Some((lo, hi)) => Some((lo.min(t), hi.max(t))),
        })
}

/// A decoded signal ready to read from a frame's bytes.
enum Decoder<'a> {
    Can { message: &'a parser::dbc::Message, signal: &'a parser::dbc::Signal },
    Lin { signal: &'a parser::ldf::LdfSignal, offset: u32 },
}

impl Decoder<'_> {
    fn decode(&self, data: &[u8]) -> Option<f64> {
        match self {
            Decoder::Can { message, signal } => message.decode(signal, data),
            Decoder::Lin { signal, offset } => Some(signal.decode(data, *offset) as f64),
        }
    }
}

/// Write the CSV. `messages` must be in time order, as a loaded log is.
/// Returns the number of data rows written.
pub fn write_csv<W: Write>(
    out: W,
    columns: &[Column],
    grid: &TimeGrid,
    messages: &[LogObject],
    databases: &Databases,
) -> std::io::Result<u64> {
    let mut out = std::io::BufWriter::with_capacity(1 << 20, out);

    // Header rows: message names, signal names, units. The time column has
    // no message, so its first header is empty.
    let header = |first: &str, field: fn(&Column) -> &str| {
        std::iter::once(csv_field(first))
            .chain(columns.iter().map(|c| csv_field(field(c))))
            .collect::<Vec<_>>()
            .join(",")
    };
    writeln!(out, "{}", header("", |c| &c.message))?;
    writeln!(out, "{}", header("Time", |c| &c.signal))?;
    writeln!(out, "{}", header("s", |c| &c.unit))?;

    // Which columns each frame (channel, ID) feeds, and how to decode them.
    let mut decoders: HashMap<(u16, u32), Vec<(usize, Decoder)>> = HashMap::new();
    for (index, column) in columns.iter().enumerate() {
        let Source::Frame(s) = &column.source else { continue };
        let decoder = match s.bus {
            Bus::Can => databases
                .dbc
                .get(&s.channel)
                .and_then(|db| db.messages.get(&s.msg_id))
                .and_then(|message| Some(Decoder::Can { message, signal: message.signals.get(&s.signal)? })),
            Bus::Lin => databases.ldf.get(&s.channel).and_then(|db| {
                let frame = db.frames.values().find(|f| f.id == s.msg_id)?;
                let mapping = frame.signals.iter().find(|m| m.signal_name == s.signal)?;
                Some(Decoder::Lin { signal: db.signals.get(&mapping.signal_name)?, offset: mapping.offset })
            }),
        };
        if let Some(decoder) = decoder {
            decoders.entry((s.channel, s.msg_id)).or_default().push((index, decoder));
        }
    }

    let mut values: Vec<Option<f64>> = vec![None; columns.len()];
    let mut sample_pos: Vec<usize> = vec![0; columns.len()];
    let mut next_msg = 0;
    let time_decimals = grid.time_decimals();
    // Frame times are compared with a little slack so a frame logged exactly
    // on a step is not missed through rounding.
    let slack = grid.step * 1e-6;
    let mut line = String::new();

    for k in 0..grid.rows {
        let t = grid.time(k);

        while let Some(msg) = messages.get(next_msg) {
            let Some((id, channel, ts, data)) = frame_fields(msg) else {
                next_msg += 1;
                continue;
            };
            if ts as f64 / 1_000_000_000.0 > t + slack {
                break;
            }
            if let Some(list) = decoders.get(&(channel, id)) {
                for (index, decoder) in list {
                    if let Some(value) = decoder.decode(data) {
                        values[*index] = Some(value);
                    }
                }
            }
            next_msg += 1;
        }

        for (index, column) in columns.iter().enumerate() {
            let Source::Samples(samples) = &column.source else { continue };
            let pos = &mut sample_pos[index];
            while let Some(&(time, value)) = samples.get(*pos) {
                if time > t + slack {
                    break;
                }
                values[index] = Some(value);
                *pos += 1;
            }
        }

        line.clear();
        let shown_time = if grid.zero_time { t - grid.start } else { t };
        line.push_str(&format!("{:.*}", time_decimals, shown_time));
        for (value, column) in values.iter().zip(columns) {
            line.push(',');
            if let Some(v) = value {
                line.push_str(&format!("{:.*}", column.decimals, v));
            }
        }
        line.push('\n');
        out.write_all(line.as_bytes())?;
    }
    out.flush()?;
    Ok(grid.rows)
}

/// A CSV field, quoted when it holds a comma, quote or line break.
fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blf::CanMessage;

    fn can_frame(channel: u16, id: u32, time_s: f64, data: [u8; 8]) -> LogObject {
        let mut msg = CanMessage::default();
        msg.channel = channel;
        msg.id = id;
        msg.dlc = 8;
        msg.data = data;
        msg.header.object_time_stamp = (time_s * 1_000_000_000.0).round() as u64;
        LogObject::CanMessage(msg)
    }

    fn signal(name: &str, factor: f64, unit: &str) -> parser::dbc::Signal {
        parser::dbc::Signal {
            name: name.into(),
            start_bit: 0,
            signal_size: 8,
            byte_order: 1,
            value_type: '+',
            factor,
            offset: 0.0,
            min: 0.0,
            max: 0.0,
            unit: unit.into(),
            receivers: vec![],
            comment: None,
            multiplex: Default::default(),
        }
    }

    fn databases() -> Databases {
        let mut signals = HashMap::new();
        signals.insert("Speed".to_string(), signal("Speed", 0.5, "km/h"));
        let message = parser::dbc::Message {
            id: 0x100,
            name: "Vehicle".into(),
            dlc: 8,
            transmitter: String::new(),
            signals,
            comment: None,
        };
        let mut messages = HashMap::new();
        messages.insert(0x100, message);
        let db = DbcDatabase { messages, version: String::new(), description: None };
        let mut dbc = HashMap::new();
        dbc.insert(1, db);
        Databases { dbc, ldf: HashMap::new() }
    }

    fn speed_column() -> Column {
        Column {
            message: "Vehicle".into(),
            signal: "Speed".into(),
            unit: "km/h".into(),
            decimals: 1,
            source: Source::Frame(FrameSignal { bus: Bus::Can, channel: 1, msg_id: 0x100, signal: "Speed".into() }),
        }
    }

    fn export(columns: &[Column], grid: &TimeGrid, messages: &[LogObject]) -> String {
        let mut out = Vec::new();
        write_csv(&mut out, columns, grid, messages, &databases()).unwrap();
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn grid_counts_steps_including_the_end() {
        let grid = TimeGrid::new(10.0, 11.0, 0.1, false).unwrap();
        assert_eq!(grid.rows, 11);
        assert_eq!(grid.time_decimals(), 1);
        assert_eq!(TimeGrid::new(0.0, 0.95, 0.1, false).unwrap().rows, 10);
        assert!(TimeGrid::new(0.0, 1.0, 0.0, false).is_err());
        assert!(TimeGrid::new(0.0, 1e9, 1e-3, false).is_err());
    }

    #[test]
    fn rows_hold_the_latest_scaled_value() {
        let messages = [
            can_frame(1, 0x100, 100.05, [10, 0, 0, 0, 0, 0, 0, 0]),
            can_frame(1, 0x100, 100.25, [20, 0, 0, 0, 0, 0, 0, 0]),
        ];
        let grid = TimeGrid::new(100.0, 100.3, 0.1, false).unwrap();
        let csv = export(&[speed_column()], &grid, &messages);
        assert_eq!(
            csv,
            ",Vehicle\nTime,Speed\ns,km/h\n100.0,\n100.1,5.0\n100.2,5.0\n100.3,10.0\n"
        );
    }

    #[test]
    fn zero_time_starts_at_zero_and_keeps_values_from_before_the_window() {
        let messages = [
            can_frame(1, 0x100, 5.0, [4, 0, 0, 0, 0, 0, 0, 0]),
            can_frame(1, 0x100, 7.0, [8, 0, 0, 0, 0, 0, 0, 0]),
        ];
        let grid = TimeGrid::new(6.0, 8.0, 1.0, true).unwrap();
        let csv = export(&[speed_column()], &grid, &messages);
        assert_eq!(csv, ",Vehicle\nTime,Speed\ns,km/h\n0,2.0\n1,4.0\n2,4.0\n");
    }

    #[test]
    fn sample_columns_are_held_too() {
        let math = Column {
            message: MATH_MESSAGE.into(),
            signal: "Power, total".into(),
            unit: "kW".into(),
            decimals: 2,
            source: Source::Samples(vec![(1.0, 1.5), (2.5, 3.25)]),
        };
        let grid = TimeGrid::new(0.0, 3.0, 1.0, false).unwrap();
        let csv = export(&[math], &grid, &[]);
        assert_eq!(csv, ",Math\nTime,\"Power, total\"\ns,kW\n0,\n1,1.50\n2,1.50\n3,3.25\n");
    }

    #[test]
    fn signal_ids_parse() {
        assert_eq!(
            parse_signal_id("CAN:2:256:Motor:Speed"),
            Some(FrameSignal { bus: Bus::Can, channel: 2, msg_id: 256, signal: "Motor:Speed".into() })
        );
        assert_eq!(parse_signal_id("CAN:1:0x1A:X").map(|s| s.msg_id), Some(0x1A));
        assert_eq!(parse_signal_id("MATH:Power"), None);
    }

    #[test]
    fn only_signals_seen_in_the_log_are_found() {
        let db = databases();
        let none = signals_with_data(&[can_frame(1, 0x200, 1.0, [0; 8])], &db.dbc, &db.ldf);
        assert!(none.is_empty());
        let some = signals_with_data(&[can_frame(1, 0x100, 1.0, [0; 8])], &db.dbc, &db.ldf);
        assert_eq!(some.len(), 1);
        assert_eq!(some[0].signal, "Speed");
    }

    #[test]
    fn duplicate_names_get_their_channel() {
        let mut a = speed_column();
        let mut b = speed_column();
        if let Source::Frame(s) = &mut b.source {
            s.channel = 2;
        }
        a.decimals = 0;
        let mut columns = [a, b];
        disambiguate_names(&mut columns);
        assert_eq!(columns[0].message, "Vehicle (CAN 1)");
        assert_eq!(columns[1].message, "Vehicle (CAN 2)");
        assert_eq!(columns[1].signal, "Speed");
    }
}
