# Classic ESP32 QEMU sidecar

Slabvolt runs classic ESP32 (Xtensa LX6) firmware against the analog circuit by talking to an external `qemu-system-xtensa` process over operating-system pipes. This document specifies the licensing boundary, binary discovery, process lifecycle, virtual-clock mapping, and wire protocol implemented by `slabvolt-cpu-qemu-ipc` and `slabvolt-soc-esp32`.

## Licensing boundary

QEMU is licensed under GPL-2.0-only. Slabvolt is licensed under AGPL-3.0-or-later, and its interop crates (`slabvolt-netlist`, `slabvolt-parts`, `slabvolt-bom`, `slabvolt-kicad`, and `slabvolt-circuit-format`) are licensed under MIT OR Apache-2.0. To keep GPL-2.0 code out of the workspace build:

- Slabvolt never links, vendors, or copies QEMU source code or static/shared libraries.
- `slabvolt-cpu-qemu-ipc` and `slabvolt-soc-esp32` have no `build.rs` and no `*-sys` dependencies.
- The user installs Espressif's QEMU fork separately and points Slabvolt at the `qemu-system-xtensa` binary.
- `crates/slabvolt-soc-esp32/tests/no_qemu_linked.rs` checks `Cargo.lock` and crate manifests on every CI run to fail the build if any external QEMU crate or native binding appears.

## Binary discovery

`slabvolt_cpu_qemu_ipc::find_qemu_binary` searches three locations in order:

1. An explicit path passed by the caller.
2. The `SLABVOLT_QEMU_XTENSA` environment variable.
3. `qemu-system-xtensa` (or `qemu-system-xtensa.exe` on Windows) on `PATH`.

If none of those locations contains a file, `find_qemu_binary` returns `IpcError::BinaryNotFound` with the searched locations and instructions to install Espressif's QEMU fork and set `SLABVOLT_QEMU_XTENSA` or add it to `PATH`.

## Process lifecycle and teardown

`ProcessTransport` spawns the sidecar as a child process with piped `stdin` and `stdout` (`stderr` is inherited for diagnostics).

1. **Launch:** For a real Espressif QEMU binary, `QemuLaunchConfig` builds `-M esp32 -nographic -icount shift=auto,align=off,sleep=off` (or a fixed `shift=N`), plus `-drive file=<flash>,if=mtd,format=raw` when a flash image is attached and `-qmp stdio` when QMP is requested.
2. **Handshake:** `SidecarClient::connect` sends a `hello` frame with `protocol_version = 1`, `chip = "esp32"`, and an optional `flash_image` path. The sidecar replies with `hello_ack` containing its negotiated `protocol_version`, `chip`, and virtual-clock tick resolution `tick_ps`.
3. **Stepping:** `Esp32Engine::advance_to(limit, cx)` asks the sidecar to advance to `limit` via `step`. Any GPIO output transitions emitted during the step are scheduled on the `slabvolt-core` kernel at their exact `SimTime`, and `advance_to` returns early at the earliest transition so `AnalogEngine` sees the edge at the exact timestamp.
4. **Clean stop and Drop guard:** `SidecarClient::stop` sends `shutdown`, closes the child's `stdin` pipe, waits up to 500 ms for a clean exit, and falls back to `Child::kill` + `Child::wait`. `ProcessTransport::drop` and `SidecarClient::drop` run the same sequence so an early return or panic never leaks an orphan `qemu-system-xtensa` process.

## Virtual time mapping

`slabvolt_core::SimTime` counts simulated time in picoseconds (`u64`). QEMU running under `-icount` tracks `QEMU_CLOCK_VIRTUAL` in nanoseconds (`1 ns = 1_000 ps`).

- `sim_time_to_qemu_ns(t)` converts `SimTime` to nanoseconds (`t.0 / 1_000`).
- `qemu_ns_to_sim_time(ns)` converts nanoseconds back to `SimTime` with saturating multiplication.
- `VirtualClock` tracks the sidecar's current `SimTime` and rejects any backwards clock jump with `IpcError::Protocol`.

## Wire protocol (v1)

The transport uses newline-delimited JSON (NDJSON) over `stdin` and `stdout`, one UTF-8 JSON object per line. Using pipes rather than Unix domain sockets keeps the transport identical on Linux, macOS, and Windows. Binary payloads (`bytes_hex`) are lowercase hex strings.

### Host to sidecar (`HostMsg`)

| `type` | Fields | Meaning |
|---|---|---|
| `hello` | `protocol_version`, `chip`, optional `flash_image` | Start session and negotiate protocol version 1 |
| `step` | `until_ps` | Advance virtual clock up to `until_ps` picoseconds |
| `set_pin_input` | `pin`, `level`, `at_ps` | Deliver an external pad logic level at `at_ps` |
| `uart_rx` | `uart`, `bytes_hex`, `at_ps` | Deliver RX bytes to UART 0, 1, or 2 at `at_ps` |
| `reset` | none | Reset the SoC and virtual clock to time zero |
| `shutdown` | none | Flush and exit cleanly |

### Sidecar to host (`SidecarMsg`)

| `type` | Fields | Meaning |
|---|---|---|
| `hello_ack` | `protocol_version`, `chip`, `tick_ps` | Accept handshake and report virtual-clock resolution |
| `step_result` | `at_ps`, `events`, `halted` | Report virtual clock reached and chronological events |
| `ack` | none | Acknowledge `set_pin_input`, `uart_rx`, `reset`, or `shutdown` |
| `error` | `message` | Report a protocol or runtime fault |

### Event kinds inside `step_result.events`

- `pin_out`: `{ "kind": "pin_out", "at_ps": <u64>, "pin": <0..39>, "level": true|false|null, "strength": <0..3>, "pull_up": <bool>, "pull_down": <bool> }`
- `uart_tx`: `{ "kind": "uart_tx", "at_ps": <u64>, "uart": <0..2>, "bytes_hex": "..." }`
- `peripheral_write`: `{ "kind": "peripheral_write", "at_ps": <u64>, "addr": <u32>, "value": <u32> }`

## Classic ESP32 SoC adapter (`slabvolt-soc-esp32`)

`Esp32Soc` wraps `SidecarClient` and models the classic ESP32 pad set (40 GPIOs, `GPIO0` to `GPIO39`, with `GPIO34` to `GPIO39` treated as input-only and default UART0 on `GPIO1`/`GPIO3`). `Esp32Image::parse` validates classic ESP32 `.bin` images (magic `0xE9`, `chip_id = 0x0000`) and little-endian 32-bit Xtensa ELF images (`EM_XTENSA = 94`).

`Esp32Engine` implements `slabvolt_core::Engine` using the same `PinLink`, `pin_code`, `input_code`, `input_watches`, and `PinOut::thevenin` conventions as `slabvolt-soc-esp32c3`, so any analog circuit built with `PinDriver` works identically.

## Circuit integration (#280)

The `rust:esp32` model puts the classic ESP32 into circuit files, through the 30-pin DOIT ESP32 DevKit V1 (`doit.esp32-devkit-v1`) and 38-pin Espressif ESP32-DevKitC V4 (`espressif.esp32-devkitc-v4`) board packs. The CLI, desktop app, control server and sweeps register this model. It starts the external `qemu-system-xtensa` only when a run advances a board that has firmware; without QEMU, the circuit still loads, checks, shows on the breadboard, appears on the BOM and solves at DC. If a run needs QEMU and cannot find it, the run stops with an error naming the board.
`circuits/examples/esp32-devkit-blinky.circuit.toml` is a DevKit V1 with an LED on GPIO2; its committed firmware is a 32-byte placeholder image header, not a compiled blink program.

The native Rust Xtensa LX6 core MVP (`slabvolt-cpu-xtensa`, #279) is not yet connected to this SoC or the circuit engine.

## Testing strategy

- **Always-on CI tests:** `slabvolt-cpu-qemu-ipc::loopback` provides a deterministic out-of-process loopback binary (`slabvolt-qemu-loopback` / `slabvolt-esp32-loopback`) that speaks the exact NDJSON stdio protocol. Integration tests spawn it as a real OS child process and co-simulate a 330 ohm resistor and red LED in `AnalogEngine`, checking UART0 output, LED threshold crossing timestamps, period, on-current, bidirectional GPIO input/output echo, and `Drop` process cleanup.
- **Live QEMU test:** `crates/slabvolt-soc-esp32/tests/live_qemu.rs` is marked `#[ignore]` and runs against a real user-installed `qemu-system-xtensa` binary when invoked with `-- --ignored`.
- **No-QEMU-linked test:** `crates/slabvolt-soc-esp32/tests/no_qemu_linked.rs` verifies that no QEMU crate or native library is linked into the workspace.
