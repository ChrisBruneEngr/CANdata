<div align="center">

# CANdata

![CANdata Logo](assets/svg/logo-256x256.svg)

**Open-source CAN/LIN bus data analysis tool for Windows**

[![Build](https://img.shields.io/github/actions/workflow/status/ChrisBruneEngr/CANdata/build.yml?branch=main&style=flat-square)](https://github.com/ChrisBruneEngr/CANdata/actions)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue?style=flat-square)](LICENSE.txt)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-lightgrey?style=flat-square)](https://github.com/ChrisBruneEngr/CANdata/releases)

</div>

---

## Overview

CANdata is a desktop tool for inspecting CAN bus recordings. It reads Vector BLF log files, MDF 4 (`.mf4`) bus logs, PEAK PCAN trace (`.trc`) files and Vector ASCII (`.asc`) logs, decodes signals with DBC and LDF databases, and plots them in a GPU-accelerated interface built with Rust and [GPUI](https://gpui.rs/).

A typical session: drop one or more `.blf`, `.mf4`, `.trc` or `.asc` recordings onto the window, activate the DBC for each channel, browse the decoded log, then plot the signals you care about and zoom in on the interesting parts.

CANdata runs on Windows 10 and 11 (x64). It is portable and makes no network connections.

---

## Features

**Logs and databases**
- Reads BLF recordings with CAN, CAN FD, LIN, FlexRay and Ethernet frames
- Reads raw CAN and CAN FD frames from MDF 4 (`.mf4`) bus logs, such as those saved by asammdf
- Reads PEAK PCAN trace (`.trc`) files, every format version from 1.0 to 3.0, as written by PCAN-View and PCAN-Explorer
- Reads CAN and CAN FD frames from Vector ASCII (`.asc`) logs, as written by CANoe, CANalyzer and other loggers
- Decodes signals with DBC (CAN) and LDF (LIN) databases
- Fast loading: decompression runs in parallel across CPU cores
- Filters the log by message ID and channel

**Signal libraries**
- Keeps several versions of each DBC/LDF database per channel, with one-click activation and auto-load on startup
- Signal sets: save a named set of channel/message/signal selections and re-apply it to any recording
- Export a library, with its database files, to a single `.cvlib` file and import it on another machine

**Plotting**
- Interactive plot with lanes, zoom, pan, cursor readout and auto or fixed Y ranges
- Signals with no data in the recording are marked in the plot

**Math signals**
- Define new signals as equations of decoded ones, such as `Motor_Power = Motor_Speed * Motor_Torque / 9549`, and plot them like any other signal
- Equations are checked as you type, with the line and column of any mistake
- Functions (`abs`, `sqrt`, `min`, `max`, `clamp`, `if`, `derivative`, `integral`, `lowpass` and more) and comparisons
- Line up signals sent at different times by sample-and-hold, or resample at a set rate with hold or linear interpolation
- Math signals can use other Math signals, are saved in signal sets, and move between machines as `.cvmath` files

**Multiple recordings**
- Load several BLF, MF4, TRC and ASC files onto one timeline, aligned by their absolute timestamps
- Drag and drop `.blf`, `.mf4`, `.trc` and `.asc` files or a folder; a confirmation appears before loading more than 1 GB
- Parse errors are flagged in the status bar, with details per file

---

## Screenshots

| Log view | Plot view |
|:---:|:---:|
| <img src="assets/screenshots/log-view.png" width="400" alt="CANdata log view" /> | <img src="assets/screenshots/plot-view.png" width="400" alt="CANdata plot view" /> |

| Library view | Math view |
|:---:|:---:|
| <img src="assets/screenshots/library-view.png" width="400" alt="CANdata library view" /> | <img src="assets/screenshots/math-view.png" width="400" alt="CANdata Math view" /> |

---

## Install

Download the latest release from the [Releases page](https://github.com/ChrisBruneEngr/CANdata/releases):

- **Installer** (`candata-Setup-vX.Y.Z.exe`): installs for the current user under `%LOCALAPPDATA%\Programs\CANdata` and adds a Start menu shortcut. No administrator rights needed.
- **Portable ZIP** (`candata-vX.Y.Z.zip`): unzip anywhere you can write to and run `candata.exe`.

Both include the user guide and a demo database with a matching recording in `samples\`.

CANdata saves its settings (`multi_channel_config.json`), signal sets (`signal_sets.json`), Math signals (`math_signals.json`) and library files (`libraries\`) next to `candata.exe`. Copy the folder to move your whole setup. Keep it out of `C:\Program Files`, which is read-only for normal users.

---

## Quick start

1. Start CANdata and drag a `.blf`, `.mf4`, `.trc` or `.asc` file onto the window, or use **File → Open Log...** (replaces what's loaded) or **File → Open Multiple Logs...** (adds to it).
2. Click **Library**, create a library and a version, and add a channel that points to your DBC or LDF file. Activate the version.
3. Browse the decoded frames in the **Log** view, or switch to **Plot** (bottom-left of the status bar) and select signals from the sidebar.
4. To compute a new signal, click **Math**, then **New**, type an equation and click **Save**. It appears under **Math signals** at the top of the plot's signal list.

To try it with demo data, use `samples\demo.blf` and `samples\demo.dbc` (channel 1) from the installed or unzipped folder.

The [user guide](docs/USAGE.md) covers every view, Math signals, library management, signal sets, export/import and troubleshooting.

---

## Build from source

**Requirements:** Windows 10 or 11 (x64), [Rust](https://www.rust-lang.org/tools/install) stable (1.85 or later) with the MSVC toolchain, and Git.

```bash
git clone https://github.com/ChrisBruneEngr/CANdata.git
cd CANdata
cargo run --release --bin candata
```

The demo recording isn't stored in the repository. Generate it next to `demo.dbc` with:

```bash
cargo run --release -p blf --bin gen_demo_blf
```

### Development

```bash
cargo test --workspace     # run the tests
cargo clippy --workspace   # lint
cargo fmt --all            # format
cargo run --release -p mf4 --bin read_mf4 -- run.mf4   # summarize the CAN frames in an MF4 file
cargo run --release -p trc --bin read_trc -- run.trc   # summarize the records in a PCAN trace file
cargo run --release -p asc --bin read_asc -- run.asc   # summarize the CAN events in an ASC file
```

### Packaging

```powershell
.\scripts\package.ps1 -Version 1.0.0          # portable ZIP in release-package\
.\scripts\build-installer.ps1 -Version 1.0.0  # installer in installer-output\ (needs Inno Setup 6)
```

Pushing a tag such as `v1.0.0` runs the [release workflow](.github/workflows/release.yml), which builds both and publishes a GitHub release.

---

## Feedback

Bug reports and suggestions are welcome on [GitHub Issues](https://github.com/ChrisBruneEngr/CANdata/issues).

---

## Acknowledgements

CANdata began as a fork of [can-viewer](https://github.com/cantool/can-viewer) by cantool, released under the MIT License. The BLF parser, DBC/LDF parsers and the original GPUI interface come from that project; CANdata has since been substantially reworked. Many thanks to the can-viewer authors for making their work open source.

---

## License

[MIT License](LICENSE.txt). Copyright © 2026 can-viewer (original work) and © 2026 Chris Brune (CANdata modifications). The original can-viewer copyright and permission notice is kept in [LICENSE.txt](LICENSE.txt), as the MIT License requires.
