//! Print a summary of the CAN frames in an MDF 4 file.
//!
//! Run with: cargo run --release -p mf4 --bin read_mf4 -- <file.mf4>

use std::collections::BTreeMap;

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("Usage: read_mf4 <file.mf4>");
        std::process::exit(2);
    };
    let started = std::time::Instant::now();
    let log = match mf4::read_can_log(&path) {
        Ok(log) => log,
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    };
    println!("Read in {:.2?}", started.elapsed());
    println!(
        "Start: {} ns (tz {} min, dst {} min, flags {:#x}); wall clock {} ns",
        log.start.ns,
        log.start.tz_offset_min,
        log.start.dst_offset_min,
        log.start.flags,
        log.start.wall_clock_ns()
    );
    for warning in &log.warnings {
        println!("Warning: {warning}");
    }

    #[derive(Default)]
    struct Bus {
        frames: usize,
        ids: BTreeMap<(u32, bool), usize>,
        extended: usize,
        fd: usize,
        tx: usize,
        first: f64,
        last: f64,
    }
    let mut buses: BTreeMap<u16, Bus> = BTreeMap::new();
    for f in &log.frames {
        let bus = buses.entry(f.bus_channel).or_insert_with(|| Bus {
            first: f.time,
            ..Bus::default()
        });
        bus.frames += 1;
        *bus.ids.entry((f.id, f.extended)).or_default() += 1;
        bus.extended += usize::from(f.extended);
        bus.fd += usize::from(f.fd);
        bus.tx += usize::from(f.tx);
        bus.last = f.time;
    }
    println!("{} frames", log.frames.len());
    for (channel, bus) in &buses {
        println!(
            "Bus {channel}: {} frames, {} IDs, {} extended, {} FD, {} Tx, {:.6}..{:.6} s",
            bus.frames,
            bus.ids.len(),
            bus.extended,
            bus.fd,
            bus.tx,
            bus.first,
            bus.last
        );
        let ids: Vec<String> = bus
            .ids
            .iter()
            .map(|((id, ext), n)| format!("{id:#x}{}:{n}", if *ext { "x" } else { "" }))
            .collect();
        println!("  {}", ids.join(" "));
    }
    for f in log.frames.iter().take(5) {
        let data: Vec<String> = f.data.iter().map(|b| format!("{b:02X}")).collect();
        println!(
            "  {:.6} bus {} {:#x}{} dlc {} [{}] {}",
            f.time,
            f.bus_channel,
            f.id,
            if f.extended { "x" } else { "" },
            f.dlc,
            data.join(" "),
            if f.tx { "Tx" } else { "Rx" }
        );
    }
}
