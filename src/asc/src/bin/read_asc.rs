//! Print a summary of the CAN events in a Vector ASC file.
//!
//! Run with: cargo run --release -p asc --bin read_asc -- <file.asc>

use asc::RecordKind;
use std::collections::BTreeMap;

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("Usage: read_asc <file.asc>");
        std::process::exit(2);
    };
    let started = std::time::Instant::now();
    let log = match asc::read_asc(&path) {
        Ok(log) => log,
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    };
    println!("Read in {:.2?}", started.elapsed());
    println!(
        "Start {:?} ns; {} other events",
        log.start_ns, log.other_events
    );
    for warning in &log.warnings {
        println!("Warning: {warning}");
    }

    #[derive(Default)]
    struct Channel {
        frames: usize,
        fd: usize,
        remote: usize,
        tx: usize,
        errors: usize,
        ids: BTreeMap<(u32, bool), usize>,
    }
    let mut channels: BTreeMap<u16, Channel> = BTreeMap::new();
    for r in &log.records {
        let c = channels.entry(r.channel).or_default();
        match &r.kind {
            RecordKind::Data(f) => {
                c.frames += 1;
                c.fd += usize::from(f.fd);
                c.remote += usize::from(f.remote);
                c.tx += usize::from(r.tx);
                *c.ids.entry((f.id, f.extended)).or_default() += 1;
            }
            RecordKind::ErrorFrame => c.errors += 1,
        }
    }
    println!("{} records", log.records.len());
    if let (Some(first), Some(last)) = (log.records.first(), log.records.last()) {
        println!(
            "Time {:.6}..{:.6} s",
            first.time_ns as f64 / 1e9,
            last.time_ns as f64 / 1e9
        );
    }
    for (number, c) in &channels {
        println!(
            "Channel {number}: {} frames ({} FD, {} remote, {} Tx), {} error frames, {} IDs",
            c.frames,
            c.fd,
            c.remote,
            c.tx,
            c.errors,
            c.ids.len()
        );
    }
    for r in log.records.iter().take(5) {
        println!(
            "  {:.6} ch {} {:?}",
            r.time_ns as f64 / 1e9,
            r.channel,
            r.kind
        );
    }
}
