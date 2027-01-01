<p align="center">
  <img src="assets/social-preview.png" alt="Slabvolt: an ESP32 circuit simulator." width="700">
</p>

<p align="center">
  <a href="https://github.com/slabvolt/slabvolt/actions/workflows/ci.yml"><img src="https://github.com/slabvolt/slabvolt/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-AGPL--3.0--or--later-blue" alt="Licence: AGPL-3.0-or-later"></a>
  <a href="LICENSE-MIT"><img src="https://img.shields.io/badge/interop%20crates-MIT%20OR%20Apache--2.0-green" alt="Interop crates: MIT OR Apache-2.0"></a>
</p>

**Slabvolt™ (formerly Ohmforge)**

Slabvolt™ is an open-source circuit simulator for the ESP32, written in Rust. It runs unmodified firmware built for a real board against an analog circuit solved the way SPICE solves it, and it keeps a bill of materials for the circuit as you build it.

It is pre-alpha (version 0.0.1). The ESP32-C3 path works end to end today, and the desktop app has a schematic editor. Classic ESP32 development boards run through a separate QEMU process. ESP32-S3 and the web app are planned. See [what works today](#what-works-today).

## Why Slabvolt

An esp-hal blinky boots through Espressif's own boot ROM and the ESP-IDF second-stage bootloader, then drives a simulated LED through a simulated resistor. Pins read voltages from the analog circuit and drive currents into it, so pull-ups, thresholds and loading behave as they do on a bench. The CPU, the peripherals and the analog solver all advance under a single picosecond clock, which makes a run deterministic and delivers each PWM edge to the circuit at its exact time.

`slabvolt-analog` is a modified-nodal-analysis solver with Newton-Raphson, sparse LU and adaptive timestepping, and its DC, AC and transient results are checked against ngspice (within 1 % on the reference set). Meters and scopes show what the solver computed; when a circuit is wrong, the error names the schematic component and the UI stays up. Parts are data (`part.toml`) with a manufacturer part number, supplier links and a ZAR price, so the BOM and the build checklist come straight from the circuit file.

## Install

There are no tagged releases yet, so for now build from source with the Quickstart below. From the first release, Linux (x64 and arm64) and macOS (Intel and Apple silicon) can install the desktop app and the `slabvolt` command with one line:

```sh
curl -fsSL https://github.com/slabvolt/slabvolt/releases/latest/download/install.sh | sh
```

With `wget`, use `wget -qO- https://github.com/slabvolt/slabvolt/releases/latest/download/install.sh | sh`. The installer puts `slabvolt-app` and `slabvolt` in `~/.local/bin` and adds a Linux desktop entry or `~/Applications/Slabvolt.app` on macOS. Run it again with `--uninstall` to remove them. Windows users download the `.zip` from the [releases page](https://github.com/slabvolt/slabvolt/releases).

The release binaries are not signed or notarized yet. On macOS, if Gatekeeper blocks the app, open it once, then go to System Settings, Privacy & Security, and click Open Anyway, or run `xattr -d com.apple.quarantine ~/Applications/Slabvolt.app`. On Windows, if SmartScreen shows "Windows protected your PC", click More info, then Run anyway. Check the download against `SHA256SUMS` first. The [install guide](docs/src/guide/install.md) covers manual installs, uninstalling, and the first-run prompt.

## Quickstart

You need Rust 1.95 or newer (edition 2024). `rust-toolchain.toml` selects stable with rustfmt, clippy and the `wasm32-unknown-unknown` target. On Windows, build from a shell with the MSVC Build Tools environment loaded (see [`AGENTS.md`](AGENTS.md) section 9).

```sh
git clone https://github.com/slabvolt/slabvolt.git
cd slabvolt

# Optional: fetch Espressif's ESP32-C3 ROM and the ESP-IDF bootloader.
# Needed by the real-ROM boot tests and the pot dimmer and LED fade demos. Never committed.
scripts/fetch-esp-rom-elfs.sh

# Open the desktop app and pick a demo (blink, dimmer, fade, buttons, NE555 circuits).
cargo run -p slabvolt-app --features gui

# Run a circuit file headless and log its probes to CSV (or .vcd).
cargo run -p slabvolt-cli -- run circuits/demos/blink.circuit.toml --log led.csv

# Validate every circuit file in a folder.
cargo run -p slabvolt-cli -- circuit check circuits/

# Print the bill of materials for a circuit file or a demo name.
cargo run -p slabvolt-cli -- bom dimmer --out bom.csv
```

The startup animation is turned off for now, until a new one replaces it (`slabvolt_ui::splash::ENABLED`). In the app, press `~` for the log console, and tick Current flow in the header to see voltage-tinted wires with moving current dots.

### Open a circuit file in the app

Choose **Open circuit...** in the app's header and pick a `.circuit.toml` file from the native file dialog. **Recent** lists the last eight files you opened. Slabvolt reads the file where it is and never copies or changes it. It looks for a `parts` folder beside the file or up to five levels above it, and uses the built-in parts when it finds none. Firmware is found relative to the file.

A file that cannot be opened shows an error in the status strip and the log console that names the part or file at fault, and the circuit that was running carries on. An opened circuit has no pot or push-button controls yet, and the BOM panel does not cover it, so run `slabvolt bom FILE` for its parts list.

### CLI at a glance

| Command | What it does |
| --- | --- |
| `slabvolt run <netlist.cir> [--out FILE.csv] [--vcd FILE.vcd] [--fst [FILE.fst]] [--raw FILE.raw]` | Run a SPICE netlist and write CSV, VCD, FST or ASCII SPICE raw. |
| `slabvolt run <FILE.circuit.toml> [--until 10ms] [--step 10us] [--raw FILE.raw] [--log FILE.csv\|FILE.vcd\|FILE.fst\|FILE.raw] [--uart]` | Run a circuit file with its firmware, log its probes and instruments as CSV, VCD, FST or SPICE raw, and optionally print the UART output. |
| `slabvolt circuit check [--json] <FILE\|DIR>...` | Validate structure, parts, firmware hashes and probe signals, and run the electrical-rule checks (ERC). |
| `slabvolt circuit fmt [--check] [--update-hashes] <FILE\|DIR>...` | Write the canonical file form, or check that files already match it. |
| `slabvolt bom <FILE.circuit.toml\|demo> [--out FILE] [--format csv\|xlsx\|html] [--xlsx FILE.xlsx] [--html FILE.html] [--checklist FILE.md]` | Build the BOM as CSV, XLSX or a self-contained offline HTML file, plus an optional build checklist. |
| `slabvolt circuit diff [--json] <A.circuit.toml> <B.circuit.toml>` | Compare two circuit files: added, removed or changed parts, values, wires and nets. |
| `slabvolt validate-parts <parts-dir> [--run] [--official\|--personal]` | Check every part pack: format, capabilities, symbol, licence, pin kinds and BOM data; `--run` also simulates the packs' `[[test]]` benches. |
| `slabvolt fab <FILE.circuit.toml\|demo> [--out DIR] [--footprints DIR]` | Write a KiCad schematic (`.kicad_sch`), a KiCad netlist, an XLSX BOM and an assembly CSV BOM in the JLCPCB column layout, plus a report of missing footprints and variants. |
| `slabvolt pack <PROJECT_DIR\|FILE.circuit.toml> [--out FILE.slabvolt]` | Pack a project folder or circuit file, with its parts and firmware, into a `.slabvolt` archive. |
| `slabvolt unpack [--list] [--force] <ARCHIVE\|DIR> [DEST_DIR]` | List or unpack a `.slabvolt` or `.zip` project pack. |
| `slabvolt part <new\|check\|fmt\|import-spice\|export-spice\|schema> ...` | Create, check, format and convert `part.toml` packs (part creator); `part schema` prints or checks the JSON Schema. |
| `slabvolt bom check <FILE.circuit.toml\|demo> [--offline] ...` | Check BOM availability against the local supplier cache (`bom set` and `bom import` edit or import manual offers). |
| `slabvolt parts <import\|import-fx\|export-cache> ...` | Import supplier offers and exchange rates, or export the availability cache. |
| `slabvolt sweep [run] <FILE.sweep.toml> [--jobs N] ...` | Run a deterministic parameter sweep with measures and pass/fail checks. |
| `slabvolt layout <check\|auto> ... <FILE.circuit.toml>` | Lint a schematic layout or place its parts automatically. |
| `slabvolt gdb <FILE.circuit.toml\|FILE.elf> [--port 3333] [--mcu REFDES]` | Start a GDB remote serial protocol server on localhost. |
| `slabvolt serve [FILE.circuit.toml] [--listen 127.0.0.1:0] [--rfc2217 127.0.0.1:0] [--watch PATH] ...` | Start the JSON-RPC control server, an optional virtual serial port and firmware hot reload. |
| `slabvolt themes <list\|check> [FILE.toml]...` | List schematic themes or check their contrast. |

`--parts DIR` can be repeated on the `run`, `bom` and `circuit` commands to add part directories.

Run `slabvolt --help` for every command and option. For JSON, JUnit XML and a GitHub Actions recipe, see [Machine-readable output and CI](docs/src/guide/cli-ci.md).

Desktop preferences live in `config.toml` in the platform config directory (`%APPDATA%\Slabvolt` on Windows, `~/Library/Application Support/Slabvolt` on macOS, `~/.config/slabvolt` on Linux). On the first run after the rename, the app copies an existing Ohmforge folder there, so earlier settings carry over.

## Slabvolt™ desktop app demos

### Live simulation and oscilloscope

![NE555 astable LED flasher running in Slabvolt™ with current flow and an oscilloscope trace](docs/src/guide/img/01-live-sim-scope.gif)

*The NE555 astable circuit flashes an LED while the oscilloscope plots the timing capacitor voltage and dots on the wires show current flow. The status sentence reports whether the LED is on or off. `Space` pauses or resumes the simulation, and `.` steps a paused simulation forward. Read the [waveform export guide](docs/src/guide/waveform-export.md#from-the-desktop-scope-and-logic-analyser).*

### DC values and component inspection

![DC values overlay and inspection cards for the ESP32-C3 and red LED in Slabvolt™](docs/src/guide/img/02-dc-overlay-inspect.gif)

*Enabling **DC values** on the ESP32-C3 LED blink circuit overlays voltages, currents and power on the schematic. Clicking `U1` (ESP32-C3) or `D1` (red LED) opens a card with that component's live readings. Read the [first schematic guide](docs/src/guide/first-schematic.md#4-watch-live-readings-and-clear-checks).*

### Finding parts and commands

![Ctrl+K search and the Parts palette in the Slabvolt™ schematic editor](docs/src/guide/img/03-command-part-palette.gif)

*`Ctrl+K` opens search across circuits, parts, nets, instruments and commands. The recording then opens the schematic editor, searches the Parts palette for resistors and switches between component categories. Read the [first schematic guide](docs/src/guide/first-schematic.md#find-parts-nets-and-commands-with-ctrlk).*

### Component stress warnings

![Warning banner, stress badge and log warnings after raising the ESP32-C3 supply voltage in Slabvolt™](docs/src/guide/img/04-stress-states.gif)

*Raising the bench supply from 3.30 V to 5.00 V on the ESP32-C3 LED blink circuit displays a warning banner and marks `U1` on the schematic. The Log console records timestamped warnings about the supply voltage and LED current. Read the [compatibility checks guide](docs/src/guide/compatibility-checks.md#checks-in-the-desktop-app).*

## What works today

| Area | Status | Notes |
| --- | --- | --- |
| Analog solver | Working | DC operating point and sweeps, AC and transient; R, C, L, sources, diodes and LEDs, BJT, MOSFET, switches; checked against ngspice |
| RISC-V core | Working | RV32IMC with Zicsr and machine-mode traps; 75 of 77 riscv-tests pass |
| ESP32-C3 SoC | Working | GPIO and IO MUX, UART0 and UART1, SYSTIMER, timer groups and watchdogs, interrupt matrix, SPI flash with cache MMU, SAR ADC, LEDC PWM, I2C0 controller and target, GPSPI2, RMT, minimal GDMA; boots from ELF, flash image or the real ROM |
| Firmware demos | Done | Blink, button (polled and interrupt), pot dimmer and LED fade run from unmodified esp-hal, Arduino-ESP32 3.3.12 and ESP-IDF v5.3.2 builds (#60) |
| Circuit files | Working | `*.circuit.toml` with line and column errors, canonical save, firmware hashes ([RFC 0003](rfcs/0003-circuit-file.md)) |
| Instruments | Partly | Voltmeter with resistance mode, ammeter, scope, logic analyser with UART decode, UART console, bench supply face; ohms mode, mid-run meter re-elaboration and 10 ns digital capture landed in #185, which closed #49; only soft-front-panel hosting remains |
| Desktop app | Partly | Nine bundled demos, opening any circuit file (**Open circuit...**), log console with time travel, current-flow view, classic and optional themes; the schematic editor is in the app (New, Save, Save As, parts palette, wiring, Inspector, live simulation and the Checks panel), with the starter analog and logic parts (Editor E6, #223) and onboarding (Editor E7, #228): a welcome panel, an **Examples** menu and five starter examples in `circuits/examples/`. The scope panel exports its traces as SPICE raw, and **Diff...** compares two circuit files or earlier versions from file history |
| BOM | Working | From any circuit file, CSV with MPN, supplier link and ZAR cost, plus a build checklist (CLI and desktop); the CLI also writes XLSX and offline interactive HTML BOMs (#139) |
| Parts library | Working | 66 self-contained component packs under `parts/`, checked by `validate-parts` (with `--run` for pack `[[test]]` benches); more parts welcome |
| Buses | Partly | I2C master and slave, SPI, UART1, and I2C, SPI and UART logic-analyser decoders with VCD and sigrok `.sr` export landed in #186 and #187; remaining limits from #187: GPSPI2 pins on IO MUX function 2 are not driven as SPI signals, and the SD card and ST7735 slaves are fixed at mode 0. The pin-level SPI clock follows `SPI_CLOCK_REG` since #266. RMT (2 TX and 2 RX channels) and a minimal 3-channel GDMA controller (memory-to-memory and GPSPI2) landed in #282; a DAC for the classic ESP32 and CAN are still planned |
| Classic ESP32 and S3, Xtensa | Partly | `slabvolt-cpu-qemu-ipc` and `slabvolt-soc-esp32` co-simulate the classic ESP32 with the analog solver through a separate QEMU process, never linked (#131, [design note](docs/design/qemu-sidecar.md)). The 30-pin DevKit V1 and 38-pin DevKitC V4 board packs (#280) put it in circuit files for the desktop app and CLI; running their firmware needs a user-installed Espressif QEMU. Automated tests use a loopback sidecar. `slabvolt-cpu-xtensa` has a native Rust Xtensa LX6 core MVP (#279), not yet connected to a SoC or the circuit engine. ESP32-S3 is planned for P6 |
| Web app (WASM) | Planned | `slabvolt-web` is a stub today (P4) |
| Editor integration, GDB | Partly | JSON-RPC control API, virtual serial port and firmware hot reload (`slabvolt serve`, #259), and a GDB server (`slabvolt gdb`, #247). VS Code and Arduino IDE plugins are planned for P4 |
| KiCad export | Working | `slabvolt fab` writes a KiCad 8/9 schematic and netlist (#139) |
| Breadboard view | Working | 830- and 400-point breadboard view and breadboard editor with undo/redo, sharing the circuit and simulation with the schematic (#275) |
| MicroPython, Wi-Fi radio | Planned | P4 |

The detailed checklist is [`docs/ROADMAP.md`](docs/ROADMAP.md); the original design is [`docs/DESIGN_AND_PLAN.md`](docs/DESIGN_AND_PLAN.md).

## How it fits together

```mermaid
flowchart LR
    user([The user]) --> app[slabvolt-app<br/>desktop window]
    user --> cli[slabvolt-cli<br/>slabvolt command]
    files[(circuit file<br/>parts, firmware)] --> fmt[slabvolt-circuit-format<br/>parse, save, MIT OR Apache-2.0]
    fmt --> circuit[slabvolt-circuit<br/>check, build]
    app --> ui[slabvolt-ui<br/>egui views]
    ui --> circuit
    cli --> circuit
    circuit --> parts[slabvolt-parts<br/>part.toml]
    circuit --> bom[slabvolt-bom<br/>BOM and cost]
    bom --> parts
    circuit --> engine[slabvolt-engine<br/>builds the solver]
    engine --> comps[slabvolt-components<br/>part models]
    engine --> core{{slabvolt-core<br/>kernel and clock}}
    core --> analog[slabvolt-analog<br/>MNA solver]
    core --> soc[slabvolt-soc-esp32c3<br/>peripherals, ROM]
    soc --> cpu[slabvolt-cpu-riscv<br/>RV32IMC]
    soc --> fw[slabvolt-firmware<br/>ELF, flash images]
    soc <-->|pin voltages and currents| analog
    engine --> inst[slabvolt-instruments<br/>meters, scope, UART]
    inst --> ui
```

A circuit file names the parts, the wires and the firmware. `slabvolt-circuit-format` parses it (that crate is MIT OR Apache-2.0, so other tools can read and write circuit files), and `slabvolt-circuit` checks it against the parts library and builds a session on the base engine (`slabvolt-engine`). The kernel (`slabvolt-core`) then advances the analog solver and the ESP32-C3 model in turn: the CPU runs in short quanta and stops on every peripheral access, and the solver catches up to that instant first. Instruments read signals from the session, and the desktop UI and the `slabvolt` command are two front ends on the same session. The BOM comes from the same file through `slabvolt-bom`.

The [interactive diagram](docs/architecture.html) shows the same flow with every crate linked to its source (open it in a browser; GitHub does not run HTML). [`docs/architecture.md`](docs/architecture.md) adds a more detailed runtime view.

## Crate map

All 30 crates live in `crates/`. The interop crates are permissively licensed; everything else is AGPL-3.0-or-later.

| Crate | Purpose | State |
| --- | --- | --- |
| `slabvolt-core` | Virtual time in picoseconds, deterministic scheduler, `Kernel` | Working |
| `slabvolt-analog` | MNA solver, Newton-Raphson, sparse LU, adaptive timestep, device models | Working |
| `slabvolt-netlist` (MIT OR Apache-2.0) | Circuit graph, nets, SPICE netlist reader | Working |
| `slabvolt-parts` (MIT OR Apache-2.0) | `part.toml` schema, loader and component packs | Working |
| `slabvolt-bom` (MIT OR Apache-2.0) | BOM aggregation, ZAR costing, CSV, XLSX, offline HTML and checklist | Working |
| `slabvolt-kicad` (MIT OR Apache-2.0) | KiCad schematic (`.kicad_sch`) and netlist for fabrication handoff (`slabvolt fab`) | Working |
| `slabvolt-circuit-format` (MIT OR Apache-2.0) | The circuit file format: data model, parse, validate, canonical save | Working |
| `slabvolt-component-api` | The `Component` trait that every part model implements | Working |
| `slabvolt-components` | Built-in part models, the parts-to-solver bridge, I2C bus models | Working |
| `slabvolt-engine` | Elaborates components into the solver, checks the circuit, runs a session | Working |
| `slabvolt-circuit` | Circuit files on the engine: library checks, build, file loading, demos; re-exports `slabvolt-circuit-format`; feature `bom` adapts a file to `slabvolt-bom` | Working |
| `slabvolt-cpu-riscv` | RV32IMC core with a debugger API | Working |
| `slabvolt-soc-esp32c3` | ESP32-C3 memory map, peripherals, real-ROM boot | Working |
| `slabvolt-firmware` | ELF reader, ESP flash images, partition tables | Working |
| `slabvolt-instruments` | Measurement service, scope, logic analyser, UART console, meters | Working |
| `slabvolt-ui` | egui views and instrument panels (window only with `--features gui`) | Working |
| `slabvolt-app` | Desktop binary | Working |
| `slabvolt-cli` | The `slabvolt` command | Working |
| `slabvolt-part-creator` | Standalone desktop window for authoring `part.toml` packs (part creator C2) | Working |
| `slabvolt-digital` | Event-driven 4-state logic kernel (`digital.logic`) | Working |
| `slabvolt-cpu-z80` | Z80 CPU core (hg80) and Z80 breadboard digital companion models | Working |
| `slabvolt-cpu-qemu-ipc` | Client for a separate QEMU process (QEMU is never linked) | Working |
| `slabvolt-soc-esp32` | Classic ESP32 SoC adapter for the QEMU sidecar | Working |
| `slabvolt-cpu-xtensa` | Own Xtensa LX6 core, MVP not yet connected to a SoC (P4) | Partly |
| `slabvolt-plugin-wasm` | Sandboxed WASM component host | Stub |
| `slabvolt-gdb` | GDB remote protocol server | Working |
| `slabvolt-control` | JSON-RPC control server, virtual serial port and firmware hot reload | Working |
| `slabvolt-suppliers` | Host-only parts availability cache, exchange rates and manual offer import | Working |
| `slabvolt-sweep` | Deterministic scenario sweeps | Working |
| `slabvolt-web` | WASM entry point | Stub |

Other folders: `parts/` (the parts library, [`parts/README.md`](parts/README.md)), `circuits/` (demo circuit files, [`circuits/README.md`](circuits/README.md)), `firmware/` (small test firmware, [`firmware/README.md`](firmware/README.md)), `rfcs/` (design decisions), `assets/` (brand, fonts, start-up frames) and `scripts/` (ROM fetch, riscv-tests build, licence guard).

## Run the checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -q -p slabvolt-cli -- validate-parts parts --official --run
cargo deny check
python3 scripts/check-permissive-crates.py
cargo clippy -p slabvolt-ui -p slabvolt-app --features slabvolt-ui/gui,slabvolt-app/gui --all-targets -- -D warnings
cargo test -p slabvolt-ui --features gui
```

[`CONTRIBUTING.md`](CONTRIBUTING.md) and the pull request template have the full checklist. CI also runs `circuit fmt --check` and `circuit check` on `circuits/`, a wasm32 build of the simulation crates, the riscv-tests and the ESP32-C3 firmware boot tests.

## What is planned

P3 (0.2) is the schematic editor: the user builds a circuit from scratch in the app by placing analog and logic parts, wiring them, setting values, saving and loading, running the simulation, and seeing readings, errors that name the component, and the BOM. P3b (0.3) takes the breadth work deferred from P3: a classic ESP32 through a QEMU sidecar, more buses, editor integration, a breadboard view and breadboard editor, placing firmware parts, shareable example projects, KiCad export and a part creator; much of P3b is already on `main`. P4 (0.4) brings an own Xtensa core (an LX6 MVP has landed), the web app, Wi-Fi and MicroPython. P5 (0.5) adds Monte Carlo and thermal realism; P6 (1.0) adds a stable plugin API.

| Phase | Status | What it covers | Release |
| --- | --- | --- | --- |
| P0 Foundations | Done (#57 and #58 landed in #276 and #277) | Repo, CI, RFCs, parts validation | n/a |
| RISC-V core | Done | RV32IMC, 75 of 77 riscv-tests | n/a |
| P1 Analog core | Done | DC, AC and transient within 1 % of ngspice | n/a |
| P2 ESP32-C3 MVP | Done | Boot, GPIO, ADC, PWM, UART, live demos, BOM; unmodified esp-hal, Arduino-ESP32 and ESP-IDF demos (#60) | 0.1 |
| P3 Editor | Editor epic done | Schematic editor (place, wire, set values, save and load, run, readings, checks, BOM), engine E4 to E6, compatibility checks, examples | 0.2 |
| P3b Breadth | Under way | I2C and SPI (landed in #186 and #187), RMT and minimal GDMA (#282), classic ESP32 QEMU sidecar (#240) and dev board packs (#280), breadboard view and editor (#275), firmware-part placement (#249), editor integration and GDB (#259, #247), examples and sharing, part creator (C1 and C2 landed in #196), KiCad and XLSX/HTML BOM export (landed in #232 and #235) | 0.3 |
| P4 Own Xtensa core and web | Under way | Own Xtensa core (LX6 MVP landed in #279; integration into a classic ESP32 SoC remains), web app, Wi-Fi, MicroPython on the C3, Verilog-A sidecar | 0.4 |
| P5 Realism | Planned | Monte Carlo, thermal model, fault injection, IBIS, switch-mode converters | 0.5 |
| P6 1.0 | Planned | Stable API, ESP32-S3 and ESP32-C6, standalone part creator | 1.0 |

Each planned feature has a design note in [`docs/design/`](docs/design/): [editor integration](docs/design/editor-integration.md), [Arduino and ESP-IDF demos](docs/design/arduino-idf-mvp-demos.md), [buses](docs/design/buses.md), [parts availability](docs/design/parts-availability.md), [wires and interconnects](docs/design/interconnects.md), [component stress states](docs/design/component-stress-states.md), [schematic themes](docs/design/schematic-themes.md), [signal flow](docs/design/signal-flow-visualisation.md), [examples and sharing](docs/design/examples-and-sharing.md), [compatibility checks](docs/design/compatibility-checks.md), [breadboard](docs/design/breadboard.md), [KiCad export](docs/design/kicad-export.md), [part creator](docs/design/part-creator.md), [scenario sweeps and AI link](docs/design/ai-and-scenario-sweeps.md), [MicroPython](docs/design/micropython.md), [wireless](docs/design/wireless.md) and [ecosystem integrations](docs/design/ecosystem-integrations.md). The list of parts we plan to support is [`docs/COMPONENTS.md`](docs/COMPONENTS.md). Older plans and superseded designs are kept in [`docs/archive/`](docs/archive/README.md).

## Licence

The application, analog solver, ESP32 emulation, instruments and UI are [GNU AGPL-3.0-or-later](LICENSE). If you distribute Slabvolt or a modified version, or offer it to users over a network, you must share the full source under the same licence.

Five interop and file-format crates are [MIT OR Apache-2.0](LICENSE-MIT) ([Apache-2.0 text](LICENSE-APACHE)): `slabvolt-netlist`, `slabvolt-parts`, `slabvolt-bom`, `slabvolt-kicad` and `slabvolt-circuit-format`. They must not depend on any AGPL crate in this workspace, optional and dev dependencies included, and CI enforces that with `scripts/check-permissive-crates.py`.

Parts data, circuit files, artwork and docs are CC-BY-SA-4.0 ([parts/LICENSE.md](parts/LICENSE.md), [circuits/LICENSE.md](circuits/LICENSE.md)). See [NOTICE](NOTICE).

The optional Cyber-brutalist theme bundles [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) (no-ligature build), copyright The JetBrains Mono Project Authors, under the SIL Open Font License 1.1 ([assets/fonts/JetBrainsMono-OFL.txt](assets/fonts/JetBrainsMono-OFL.txt)).

The architecture diagrams were generated with [Archify](https://github.com/tt-a1i/archify) by [tt-a1i](https://github.com/tt-a1i) (Apache License 2.0); details are in [`docs/architecture.md`](docs/architecture.md#acknowledgements).

## Trademark

Slabvolt™ and its logo are trademarks of the project's copyright holder. The code licences above do not grant any trademark rights. See [TRADEMARK.md](TRADEMARK.md) for what you can and cannot do with the name, including the rule that forks must rename.

In the desktop app, the **About** button (in the Classic page header and in the dashboard top bar) shows the version, the licence and the trademark notice, with links to the trademark policy and the source code.

## Contributing

Contributions are accepted under the Developer Certificate of Origin (`git commit -s`).

- Start with [CONTRIBUTING.md](CONTRIBUTING.md): ground rules, licence hygiene, the checks to run and how to add a part. Issues labelled [`good first issue`](https://github.com/slabvolt/slabvolt/labels/good%20first%20issue) are small and well scoped.
- Coding agents should read [AGENTS.md](AGENTS.md) first.
- Questions and ideas go to [Discussions](https://github.com/slabvolt/slabvolt/discussions); [SUPPORT.md](SUPPORT.md) says where to ask what.
- Bugs, features and part requests: [open an issue](https://github.com/slabvolt/slabvolt/issues/new/choose) with one of the forms.
- Short guides are in the [project wiki](https://github.com/slabvolt/slabvolt/wiki).
- Report security problems privately; see [SECURITY.md](SECURITY.md).
- Everyone follows the [Code of Conduct](CODE_OF_CONDUCT.md).
- What has changed is in [CHANGELOG.md](CHANGELOG.md).
