# Architecture

This page preserves an earlier snapshot of how the crates and runtime fit together. Two views, both generated with [Archify](https://github.com/tt-a1i/archify):

- [`architecture.html`](architecture.html) is a historical crate and data-flow overview, from circuit file to solver, SoC, instruments, UI and BOM. It does not show every crate now in the workspace. Each crate links to its source. Open it in a browser (GitHub will not run HTML). The same flow is drawn as a Mermaid diagram in the [README](../README.md#how-it-fits-together).
- The runtime view below is more detailed and is a snapshot of `main` at the commit named there. GitHub renders its SVG and PNG, switching with `prefers-color-scheme`; its interactive HTML is in [`docs/architecture/`](architecture/).

## How Slabvolt works

The following diagram is a historical snapshot of the code on `main` at [`0634788`](https://github.com/slabvolt/slabvolt/commit/06347881c54d84354d8c41e1a7036e0e7b514bb0) (the wire-flow coverage merge, PR #114). It includes time travel in the log console (PR #107), moving-current wires (PR #112, with capacitor, NE555 and AMS1117 terminal currents in #114), and the first Cyber-brutalist theme plus Dashboard layout slice (PR #113; Classic remains the default).

A circuit file (`*.circuit.toml`), the parts library, firmware (by path and SHA-256) and the fetched ESP32-C3 ROM (never committed) are loaded by `slabvolt-circuit`, `slabvolt-parts` and `slabvolt-firmware`. Those become a `Session` on the picosecond `Kernel` in `slabvolt-engine` / `slabvolt-core`. The analog MNA solver (`slabvolt-analog`) and the ESP32-C3 plus RISC-V core (`slabvolt-soc-esp32c3`, `slabvolt-cpu-riscv`) run as engines under that kernel; GPIO, ADC and LEDC pads couple them. Instruments and the BOM (`slabvolt-instruments`, `slabvolt-bom`) record probes from the session. The bench PSU is a component, not an instrument.

On the desktop, a worker thread owns the session and ticks the kernel. The UI thread never does. Commands and snapshots cross a channel into `slabvolt-app` / `slabvolt-ui` (schematic, meters, PSU face, scope, serial panels, the `~` log console with time travel, and an optional Current flow overlay). Theme and Layout pickers sit in the UI (Classic is the default; Cyber-brutalist and the Dashboard layout, with a parts accordion and fixed PSU, waveform and BOM slots, are optional). The user plays, pauses, sets the pot and supply, and places meters. `slabvolt` (`slabvolt-cli`) is the headless path (`run`, `circuit check` / `fmt`, `validate-parts`, `bom`). `slabvolt-web` is still a three-line stub for the later WASM app; CI already checks that the simulation crates build for `wasm32`.

<p>
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="architecture/slabvolt-how-it-works.svg">
  <source media="(prefers-color-scheme: light)" srcset="architecture/slabvolt-how-it-works-light.svg">
  <img src="architecture/slabvolt-how-it-works-light.svg" alt="How Slabvolt works: circuit files, parts, firmware and the fetched ROM feed Session and the Kernel; slabvolt-analog and the ESP32-C3 run under the kernel; a sim worker publishes snapshots to slabvolt-ui, with time travel, current flow, and theme and layout pickers in the UI, and slabvolt-cli as the headless path." width="1058">
</picture>
</p>

[Dark SVG](architecture/slabvolt-how-it-works.svg) · [Light SVG](architecture/slabvolt-how-it-works-light.svg) · [Dark PNG](architecture/slabvolt-how-it-works.png) · [Light PNG](architecture/slabvolt-how-it-works-light.png) · [Interactive HTML](architecture/slabvolt-how-it-works.html) (open the file locally; GitHub will not run it)

## Later crates and features

The workspace now has 30 crates. Since this snapshot, `main` has gained several
ways to simulate and control circuits:

* `slabvolt-control`: JSON-RPC 2.0 control server (`slabvolt serve`), virtual serial ports and firmware hot reload (#259).
* `slabvolt-gdb`: GDB remote debugging (#247).
* `slabvolt-soc-esp32`: native classic ESP32 SoC and dev board model (#240, #280), with an optional external QEMU adapter through `slabvolt-cpu-qemu-ipc`.
* `slabvolt-cpu-xtensa`: native Xtensa LX6 core (#279), used by the native classic ESP32 SoC.
* `slabvolt-digital` and `slabvolt-cpu-z80`: digital logic kernel and the Z80 breadboard example (#248).
* `slabvolt-kicad`: KiCad schematic export (#235).
* `slabvolt-part-creator`: desktop part authoring (#196).
* `slabvolt-suppliers`: host-only parts availability cache and manual BOM data (#252).
* `slabvolt-sweep`: scenario sweeps (`slabvolt sweep`, #253).

The desktop UI has also gained the schematic editor, breadboard view, operating envelope and signal flow overlays. See the [README](../README.md#how-it-fits-together) and [`ROADMAP.md`](ROADMAP.md) for the current state.

## What's coming

The live checklist is [`ROADMAP.md`](ROADMAP.md), and each planned feature has a design note in [`design/`](design/). A diagram of planned work as it stood on 2 December 2026 is kept in the [archive](archive/architecture-planned-2026-12-02/README.md).

## Acknowledgements

Thank you to **[tt-a1i](https://github.com/tt-a1i)** for [Archify](https://github.com/tt-a1i/archify), the agent skill used to produce these diagrams (interactive HTML, dark and light SVG, and PNG). Archify is licensed under the [Apache License 2.0](https://github.com/tt-a1i/archify/blob/main/LICENSE). Its copyright notice records Copyright (c) 2026 tt-a1i (Archify) and Copyright (c) 2025 Cocoon AI. Archify originated from [Cocoon-AI/architecture-diagram-generator](https://github.com/Cocoon-AI/architecture-diagram-generator). The project site is [archify.si](https://archify.si/).

The bundled diagrams include JetBrains Mono, licensed under the SIL Open Font License 1.1 (the license text is embedded in each SVG and in the interactive HTML).

These GitHub and site URLs were checked and returned HTTP 200 on 2 December 2026.
