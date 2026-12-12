//! Print a summary of the records in a PCAN trace file.
//!
//! Run with: cargo run --release -p trc --bin read_trc -- <file.trc>

use std::collections::BTreeMap;
use trc::RecordKind;

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("Usage: read_trc <file.trc>");
        std::process::exit(2);
    };
    let started = std::time::Instant::now();
    let log = match trc::read_trc(&path) {
        Ok(log) => log,
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    };
    println!("Read in {:.2?}", started.elapsed());
    println!("Version {}; start {:?} ns", log.version, log.start_ns);
    for warning in &log.warnings {
        println!("Warning: {warning}");
    }

    let mut kinds: BTreeMap<&str, usize> = BTreeMap::new();
    let mut ids: BTreeMap<(Option<u8>, u32, bool), usize> = BTreeMap::new();
    for r in &log.records {
        let name = match &r.kind {
            RecordKind::Data(f) if f.remote => "remote request",
            RecordKind::Data(f) if f.fd => "CAN FD frame",
            RecordKind::Data(_) => "CAN frame",
            RecordKind::Xl(_) => "CAN XL frame",
            RecordKind::ErrorFrame(_) => "error frame",
            RecordKind::ErrorNotification(_) => "error notification",
            RecordKind::ProtocolException(_) => "protocol exception",
            RecordKind::OverloadFrame { .. } => "overload frame",
            RecordKind::ErrorWarning(_) => "error warning",
            RecordKind::HardwareStatus(_) => "hardware status",
            RecordKind::ErrorCounters { .. } => "error counters",
            RecordKind::Event(_) => "event",
        };
        *kinds.entry(name).or_default() += 1;
        if let RecordKind::Data(f) = &r.kind {
            *ids.entry((r.bus, f.id, f.extended)).or_default() += 1;
        }
    }
    println!("{} records", log.records.len());
    for (name, n) in &kinds {
        println!("  {name}: {n}");
    }
    if let (Some(first), Some(last)) = (log.records.first(), log.records.last()) {
        println!(
            "Time {:.6}..{:.6} s",
            first.time_ns as f64 / 1e9,
            last.time_ns as f64 / 1e9
        );
    }
    let list: Vec<String> = ids
        .iter()
        .map(|((bus, id, ext), n)| {
            let bus = bus.map_or(String::new(), |b| format!("{b}/"));
            format!("{bus}{id:#x}{}:{n}", if *ext { "x" } else { "" })
        })
        .collect();
    println!("IDs: {}", list.join(" "));
    for r in log.records.iter().take(5) {
        println!("  {:.6} {:?}", r.time_ns as f64 / 1e9, r.kind);
    }
}
