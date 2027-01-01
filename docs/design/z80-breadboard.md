# Z80 breadboard computer: review, fit and reuse

Status: implemented (#248): `slabvolt-digital`, `slabvolt-cpu-z80` and [`examples/z80-breadboard/`](../../examples/z80-breadboard/README.md). The rest of this note is the review written before implementation; see the example's README for the current circuit.
Date: 2026-12-09.
Related: [`examples-and-sharing.md`](examples-and-sharing.md) (the planned `examples/` path and project packs); [`component-packs.md`](component-packs.md) (format-1 packs, capabilities, the mixed-signal boundary); [`parts-availability.md`](parts-availability.md) (hand-entered `bom.toml`, supplier offers); [`engine-components.md`](engine-components.md) (component API); [`ROADMAP.md`](../ROADMAP.md) (P3 E6 #50, the official example gallery, parts availability A1, B4 UART).

A proposed Slabvolt example, the Z80 breadboard computer built from the Micro Robotics Z80-KIT plus a 6850 ACIA, was reviewed against `main` at `7ecbbef` (the licence change #125 has since merged; nothing in it changes the findings). The pack is good as a design: the netlist, decode and DIP pin tables are right, and its validation results reproduce. It cannot run yet, and the part of the work that cannot be reused is the digital engine. This note records the findings as fixes to make before the pack is included, where the example would live, and how much existing code each needed model can reuse. It follows the rule of true-to-life simulation: nothing here proposes a faked reading or a placeholder that pretends to be a model.

## 1. Goal

Include the Z80 breadboard computer as a Slabvolt example once the models it needs exist, with its circuit file, part packs, firmware sources and BOM. The example exercises parts no demo has today: a CPU that is not an ESP32, parallel ROM and SRAM, glue logic, an 8-bit latch, a serial ACIA, a clock oscillator and a UART header. It is also a test of the engine's planned digital side, because a 3.6864 MHz bus on the analog solver needs a step of about 20 ns.

## 2. Schematic summary

The board is Grant Searle 32K-RAM compatible.

| Range | Device | Select |
|---|---|---|
| 0000 to 7FFF | U2 W27C512 ROM (pin 1, A15, tied low) | /CE = A15 OR /MREQ (U4 gate 1) |
| 8000 to FFFF | U3 HM62256 SRAM | /CS = (NOT A15) OR /MREQ (U5 gate 1, U4 gate 2) |
| I/O write 00 to 7F | U7 74HC574 driving 8 LEDs through R3 to R10 (4.7 kΩ) | CLK = (/IORQ OR /WR) OR A7 (U4 gates 3 and 4) |
| I/O 80/81 | U6 6850 ACIA (HD63B50P) to J1 UART header | E = NOT /IORQ (U5 gate 2), CS0 = /M1, CS1 = A7, /CS2 = A6, RS = A0, R/W = /WR |

Other parts: U1 Z84C0008PEC (CMOS Z80); X1 3.6864 MHz DIP-14 oscillator feeding U1.CLK and the ACIA's RXCLK and TXCLK; reset from R1 10 kΩ, C9 10 µF and SW1; R2 4.7 kΩ pull-up on /INT, driven by the ACIA's open-drain /IRQ; /NMI, /WAIT and /BUSRQ tied to +5 V; 100 nF decoupling per IC (C1 to C8) and 10 µF bulk (C10); a bench PSU at 5 V. Buses and power are named stubs; only the clock, reset, /INT, UART and LED chain are routed. The firmware is a set of stage tests (stage 2 NOP loop, stage 3 RAM test, stage 4 LED scanner, stage 5 serial hello) in Z80 assembly, assembled with GNU z80asm.

Checked and correct: the decode above; the latch (A7 = 0, write only) and the ACIA (A7 = 1, A6 = 0) do not overlap in the I/O space; CS0 = /M1 keeps the ACIA off during interrupt acknowledge, and the latch is not clocked then because /WR is high; ROM and RAM /OE = /RD and RAM /WE = /WR; the ROM's A15 pin tied low; unused U5 inputs grounded; DCD and CTS tied low; a reset RC time constant of 100 ms; an E pulse of about 400 to 680 ns, above the B-grade 220 ns minimum. The DIP pin numbers of the Z84C0008 (40), 6850 (24), HM62256 and W27C512 (28), 74HCT04, 74HCT32 and 74HC574, and the oscillator (1 EN, 7 GND, 8 OUT, 14 VCC) match the standard pinouts. Active-low pins use plain names (`RESET`, `MREQ`, `CE`), which is the repository convention (`OE`, `SRCLR` and `RESET` on the 74HC595 and NE555 packs); display names such as `/RESET` on the schematic are fine.

## 3. Review findings, as fixes to make before inclusion

Ranked by severity. Line references are to the proposed pack as reviewed (it is not in the repository); where a finding is about existing code, the repository path is given. Nothing here is a netlist error: the medium items are real-hardware timing and honesty points.

### Medium

1. **ACIA data clock is out of spec.** The cited Motorola MC6850 datasheet gives a maximum data clock `fc` of 0.8 / 1.0 / 1.5 MHz for the MC6850 / 68A50 / 68B50 in the ÷16 and ÷64 modes, and a minimum clock pulse width of 280 ns (B grade). The circuit feeds 3.6864 MHz (half-period about 136 ns) to RXCLK and TXCLK (net `clk`). Many Z80 builds do this and it works, but the ACIA pack's `fe = { max = 2e6 }` is the E clock, not the data clock.
   - Fix: add an `fc` maximum of 1.5 MHz to the ACIA pack so a model can warn instead of hiding it, and say in the example README that 57600 baud is beyond the 6850's rated clock.
2. **ACIA R/W hold against E.** R/W = /WR and E = NOT /IORQ, and /WR and /IORQ rise together, so E falls one inverter delay after R/W has already gone high. The datasheet asks for 10 ns of address and R/W hold after E falls (`tAH`), so on paper it is not met. Zero-delay gates would hide this.
   - Fix: no netlist change. Treat it as a test case for a digital model with propagation delays, and note it in the README.
3. **74HC574 clock path.** `latch_clk` is `(/IORQ OR /WR) OR A7`, so the /IORQ and /WR rising edge passes through two OR gates (U4 gate 3, then gate 4). The Z80's data hold after /WR rises is short.
   - Fix: check the PS0178 data-hold figure against two cascaded 74HCT32 delays plus the 574 hold time. A single 3-input OR (74HCT4075) would put one gate delay on the path.
4. **Power-up state must not be "cleared".** The 74HC595 model powers up cleared and says so in its header (`crates/slabvolt-components/src/hc595.rs`). A real 74HC574 and SRAM power up undefined.
   - Fix: `rust:hc574` and `rust:sram` power up unknown or seeded (`ElabCtx::seed()`, `slabvolt_digital::Logic::Unknown`), so a RAM test is meaningful and no reading is invented.
5. **RXD floats when no adapter is plugged in.** The `rxd` net has only U6.RXDATA and J1.RXD, so a real 6850 input would see noise.
   - Fix: add a pull-up (10 kΩ), or make the connector model drive the idle level. A floating net must not read as a fake idle-high.
6. **The user's name appears in docs and firmware.** The circuit description (line 6), the example `README.md` (line 3), `firmware/README.md` (lines 4 and 13), `firmware/stage5_hello.asm` (line 43) and the `project.toml` smoke text (line 14) name the user. Documentation, diagrams and UI say "the user".
   - Fix: reword those places, change the greeting, and update the recorded SHA-256. The greeting is in the binary, so the `.bin` has to be rebuilt anyway.

### Low

7. **R2 is only on /INT.** /NMI, /WAIT and /BUSRQ are tied straight to +5 V, which is valid for the Z84C00. If the build plan or the schematic image shows R2 as a pull-up for each of them, the netlist does not match it; confirm.
8. **Z84C00 CLK input level.** The clock input needs a CMOS high level (VCC − 0.6 V). A 5 V CMOS oscillator can is fine; a TTL-only can is not. Note it in the README.
9. **LED current.** Eight LEDs through 4.7 kΩ from a 74HC574 give about 0.25 to 0.3 mA with a blue LED, which is dim. The LED colour is not specified in the image.
10. **No polarised capacitor part.** C9 and C10 are MLCC stand-ins (`generic.capacitor-mlcc` at 10 µF), so polarity and the higher ESR of an electrolytic are lost. `docs/COMPONENTS.md` lists an aluminium electrolytic capacitor as a wanted part.
11. **The `slabvolt-bom` checklist is hard-coded for the ESP32-C3.** `crates/slabvolt-bom/src/lib.rs` lines 210, 211 and 214 print "Supply set to 3.3 V (ESP32-C3 absolute max 3.6 V)", "No shorts between 3V3 and GND" and "3V3 rail reads about 3.3 V". The generated checklist for this 5 V board says the same.
    - Fix: take the rail name and voltage from the circuit's supply instead of a fixed string (E6, #50).
12. **J1 variant is the wrong object.** The `generic.pin-header-1x03` pack's only variant is "CH340 USB-TTL module (5 V logic), as the UART header", which is a USB adapter, not a header.
    - Fix: make the variant a 1×3 header, and list the adapter as a separate line or note.
13. **Prices and VAT.** The hand BOM's prices are VAT-inclusive (khd R84.09 × 1.15 = R96.70 matches its page; Micro Robotics R25.30 matches). `parts-availability.md` says prices are stored as quoted, so label them as including VAT. The two Communica pages answered 403 to a plain fetch, so those prices are unverified.
14. **Capabilities of the 74HC574 pack.** It declares `analog.logic` and `logic.sequential` but has no `[analog]` table. Drop them, or add the table.
15. **Rechecked, no fix needed: SRAM data pin kind.** An earlier reading said the HM62256 pack declares IO0 to IO7 as `input`. The pack on disk declares all eight as `kind = "io"`, which is right.

### Firmware binaries

The four `firmware/*.bin` images (43 to 257 bytes) are binary, assembled from the included `.asm` sources, and `build.sh` reproduces them byte for byte. The repository already commits its own small test images (`firmware/README.md`: "third-party binaries are never committed"), so they are allowed by precedent. Prefer committing only the `.asm` and `build.sh` at first; `circuit check` then fails until `build.sh` runs. Grant Searle's BASIC ROM is correctly left out (licence).

## 4. Placement

Recommended: `examples/z80-breadboard/`, the planned project-pack location in [`examples-and-sharing.md`](examples-and-sharing.md) §4. There is no `examples/` directory yet.

Why not `circuits/demos/` or `parts/` yet:

- CI runs `cargo run -q -p slabvolt-cli -- circuit check circuits` (`.github/workflows/ci.yml`), and `check_parts` (`crates/slabvolt-circuit/src/library.rs` line 126) reports a placed part whose capabilities this build cannot run. Four packs (Z80, ROM, SRAM, ACIA) declare `digital.logic`, so a circuit in `circuits/` would fail CI.
- `slabvolt validate-parts` uses `check_official` (`crates/slabvolt-cli/src/main.rs` line 207), which also rejects missing capabilities, and the test `validate_parts_accepts_the_library` (`crates/slabvolt-cli/tests/run.rs` line 57) runs it on `parts/`. Putting the packs in `parts/` fails that test ("4 of 39 part(s) failed").
- Correction to the original suggestion: the `slabvolt-circuit` demo tests do **not** break. With the nine packs copied into `parts/`, `cargo test -p slabvolt-circuit --test demos` still passed 7 of 7. `load_parts` does not apply the official-pack check, and `PARTS` in `crates/slabvolt-circuit/src/demos.rs` is an explicit embed list, not a scan of `parts/`.
- `examples/` is not scanned by any CI step today.

When the models land, move the circuit to `circuits/demos/z80-breadboard.circuit.toml`, the packs to `parts/`, and the firmware to `firmware/z80-breadboard/`; add the entries to `DEMOS`, `PARTS` and `FIRMWARE` in `demos.rs`, to the demo list in `tests/demos.rs`, a `DemoKind` (or the general open-circuit path, see §5) and a route golden in `slabvolt-ui`, and the rows in `parts/README.md` and `circuits/README.md`.

## 5. Where it plugs in

- **Circuit format:** the file parses as it is; `parse`, `save` and `fmt` handle it. The only format change is `BootKind::Image` (§6).
- **`demos.rs`:** `DEMOS`, `FIRMWARE` and `PARTS` are explicit embed lists, so nothing is auto-discovered. Adding the example is one entry in each list plus `tests/demos.rs`.
- **`DemoKind`:** a hard-wired enum of nine variants (`crates/slabvolt-ui/src/kind.rs`) with about 238 uses in `session_sim.rs`, plus `boards.rs`, `live.rs` and `wire_flow.rs`. A Z80 variant would copy the 555 path (no MCU, `file_bench`), not the ESP32 path. A general "open any circuit file" path (COD-25, the Open circuit option) would avoid a new variant entirely and is the cheaper route.
- **Router:** `wiring::from_circuit` already lays the board out with 0 invariant violations. Only a route golden is needed (`crates/slabvolt-ui/src/wiring/goldens/*.routes.txt`).
- **Model registration:** duplicated in `crates/slabvolt-cli/src/run_circuit.rs` and `crates/slabvolt-ui/src/session_sim.rs`. A shared `register_all` is a small cleanup that pays off as models are added.
- **BOM:** `Bom::from_placements` (`crates/slabvolt-bom/src/lib.rs` lines 84 to 96) takes `(refdes, part_id)` only and always uses `variants.first()`, so R1 10 kΩ is listed as the 330 Ω 0603 resistor. The circuit-to-placements adaptor must live in `slabvolt-circuit` or `slabvolt-cli` (AGPL): `slabvolt-bom` is MIT OR Apache-2.0 since #125 and must not depend on an AGPL crate (`scripts/check-permissive-crates.py`).
- **`--parts`:** a single `PathBuf` in `crates/slabvolt-cli/src/circuit.rs` and `run_circuit.rs`, and `load_parts` (`crates/slabvolt-circuit/src/fs.rs` line 198) reads one directory, so a pack-local `parts/` needs a merged copy today.

## 6. ROM image boot kind: `BootKind::Image`

U2's ROM image uses `[component.firmware] boot = "direct"` with a raw `.bin`. That is wrong as designed: `direct` means an ELF. `FirmwareRef` says "App image (ELF for `direct`, flash `.bin` for `rom`)" and `resolve_firmware` (`crates/slabvolt-circuit/src/build.rs`) turns `direct` into `Firmware::Elf`. `circuit check` only hashes the file, so it passes silently, and `run` would misread the bytes.

Proposal: add `BootKind::Image` (file spelling `image`) in `crates/slabvolt-circuit/src/format.rs`, a `Firmware::Image(Vec<u8>)` in `crates/slabvolt-engine/src/registry.rs`, and one arm in `resolve_firmware`. Path resolution, the SHA-256 check and `circuit fmt --update-hashes` already work for any file. The ROM component takes the image; the Z80 never sees firmware. Size: S.

## 7. Reuse per model and gap

Sizes are rough: S is a small change, M a moderate one, L a large new subsystem.

| Item | Existing code that can be reused | Genuinely new | Size |
|---|---|---|---|
| `digital.logic` scheduler | `slabvolt_core::Engine`, `Kernel` and `SyncCtx::schedule` (picosecond event queue); `slabvolt_digital::Logic` with `resolve`; the `NetDomain::{Digital, Analog}` stub in `slabvolt-netlist`; the `Component::take_engine` and `attach` hooks | Everything else. `slabvolt-digital` is a four-state enum only, and `EngineBuilder::elaborate` makes every net an analog node. Needs a net-domain pass, a driver and resolution table, propagation delays, and a boundary to analog nets | **L** |
| Analog boundary for mixed nets | The 74HC595 pattern: `AnalogEngine::watch_relative` at VCC/2, `on_code` actions that set `CmosOutput` `level` and `enable`, set-up time violations reported as `Health::Warning` | Pull the pad code out of `hc595.rs` and `analog.rs` into a shared helper; open-drain and pull-up handling for /INT | **M** |
| `rust:z80` | The pattern of `slabvolt-cpu-riscv` (hart stepping, `timing.rs`, the `Bus` trait, `Ram`) and `slabvolt-soc-esp32c3` (component, engine and pad hooks) | No Z80 core exists. Use a crate (§8) behind a pin-level wrapper (M1, MREQ, IORQ, RD, WR, RFSH, WAIT, INT, NMI, BUSRQ on half-cycles) | **M to L** |
| `rust:parallel-rom`, `rust:sram` | `crates/slabvolt-components/src/i2c/eeprom.rs` as the template (array, read and write semantics, access time from the datasheet); `ElabCtx::seed()` for the power-up fill; `slabvolt_firmware::sha256` for the hash | A memory array with tri-state data pins and CE/OE/WE timing; the image loader (`BootKind::Image`) | **S to M** each |
| `rust:mc6850` | `crates/slabvolt-soc-esp32c3/src/uart.rs` (baud-timed frame logic, `queue_rx`, receive interrupt logic); `slabvolt_instruments::uart::UartDecoder` (8N1 decode; the `uart` instrument in the circuit already reads `d(U6.TXDATA)`) | The 6850 register model, the ÷1/÷16/÷64 divide from RXCLK and TXCLK, E-phase bus cycles, status and IRQ flags, the `fc` limit check | **M** |
| `rust:hc574` | `crates/slabvolt-components/src/hc595.rs` and the `hc595` placement in `analog.rs`: close to a clone with eight D-input watches and clock-edge capture | A 574 fit against TI SCLS148 (or a community-grade reuse of the 595 stage constants); unknown power-up | **S to M** |
| `rust:hct-gate` (OR, HCT thresholds) | Not needed as a new model: `rust:cmos-gate` and `[analog] kind = "hc_gates"` (`CmosGate`, `GateKind::{Not, Nand, SchmittNot}`) already serve it. HCT thresholds fit with `vm = 0.28` (1.4 V at 5 V) | `GateKind::Or` (one arm in `eval`; the 74HCT32 has the 74HC00 pin map) and an HCT fit | **S** |
| `rust:clock-oscillator` | The `PinDriver` and `CmosOutput` pad stages; the `Component` skeleton | A square-wave source (frequency, duty, edges) | **S** |
| `rust:connector` | The `SerialMonitor` and `try_send` host path in the UI; the `uart` instrument | A passive header, plus a host-terminal endpoint that drives RXD with the baud-timed frame code from `Uart::queue_rx` | **S to M** |
| `BootKind::Image` | `FirmwareRef`, `check_firmware`, `update_hashes` | One enum variant, one `Firmware` variant, one match arm, docs | **S** |
| BOM variant selection by value | `Bom::from_placements`, `LineDraft` | A value or params field on `slabvolt_parts::Variant` and on `BomPlacement`; choose by value instead of `.first()` | **S to M** |
| Circuit to BOM adaptor | `BomPlacement`; the E6 design (#50) | A `slabvolt-circuit` function returning placements with params | **S** |
| `bom.toml` and `project.toml` | The draft files in the pack; the designs in `parts-availability.md` §6 and `examples-and-sharing.md` §4 | Parsers and a CLI path | **M** |
| `slabvolt bom` for non-demo circuits | `bom_cmd` in `slabvolt-cli` | Accept a circuit file instead of an embedded demo name | **S** |
| Several `--parts` folders | `slabvolt_parts::load_dir` | Accept a list and merge it, with duplicate-id errors; default to `project.toml`'s `parts` | **S** |
| Checklist rail text | The checklist writer in `slabvolt-bom` | Take the rail and voltage from the supply | **S** |

## 8. Z80 crate options and licences

| Crate | Licence | Fit |
|---|---|---|
| `hg80` 1.1.0 | MIT OR Apache-2.0 | Steps one clock edge (half a T-state) and is described as a hardware model; exposes bus requests. The best fit for pin-level timing. Young (about 200 downloads), so run a spike first. **Preferred.** |
| `iz80` 0.5.1 | BSD-3-Clause | Passes ZEXALL, but instruction-level only. Good for a fast mode, not bus timing. |
| `zilog_z80` 1.1.6 | MIT | Instruction-level, actively maintained. |
| `rz80` 0.1.1 | MIT | Old (2016); includes PIO and CTC chips. |
| `emu198x-zilog-z80` | GPL-2.0-or-later | The best signal-level core, and it documents /IORQ asserting at T2 rising. **Blocked:** `deny.toml` rejects GPL and LGPL by omission from its allow list. |

All the permissive crates are acceptable under `deny.toml`. A thin wrapper crate (for example `slabvolt-cpu-z80`) would be AGPL, like the engine. The interop crates (`slabvolt-netlist`, `slabvolt-parts`, `slabvolt-bom`, `slabvolt-kicad`, `slabvolt-circuit-format`, MIT OR Apache-2.0 since #125) stay clean as long as nothing in them depends on it.

## 9. Build order

1. **Tidy-ups (S):** `BootKind::Image`; `GateKind::Or` and HCT fits; a shared `register_all`; several `--parts` folders; BOM variant by value; the checklist rail text. These unblock the BOM story; the "needs digital.logic" hurdle is untouched.
2. **Digital scheduler spike (L) and net-domain pass:** the biggest unknown and the biggest design cost. Start it before anything that depends on it.
3. **Boundary helper (M):** generalise the 74HC595 pad code, then `rust:hc574`, `rust:clock-oscillator` and `rust:connector` on it.
4. **Memory models (S to M each):** ROM and SRAM. The W27C512 ROM model spec, with the datasheet timings and the -12 grade assumed, is [z80-rom-w27c512.md](z80-rom-w27c512.md).
5. **`rust:z80` (M to L):** spike `hg80` first.
6. **`rust:mc6850` (M).**
7. **Pack fixes from §3, the examples folder, README and route golden**, once the circuit runs; then move to `circuits/demos/` as §4 describes.
8. **`bom.toml`, `project.toml` and `slabvolt bom` for files (M):** can run in parallel with steps 3 to 6.

## 10. Roadmap mapping

- **E6 (#50), parts library and BOM from components:** the BOM variant-by-value fix, the circuit-to-BOM adaptor, `slabvolt bom` for files, the checklist rail text, and the nine proposed packs (they stay out of `parts/` until `digital.logic` is supported).
- **COD-25, Open circuit option:** a general file-open path would let the example open without a new `DemoKind`.
- **Official example gallery** (`examples-and-sharing.md`): the `examples/` home and `project.toml`.
- **Parts availability A1** (`parts-availability.md`): the hand-entered `bom.toml`.
- **B4 UART complete:** the connector and 6850 endpoints; `BusKind::Uart` is defined but not implemented.
- **Mixed-signal boundary** (`component-packs.md`) and **Logic gates** (`COMPONENTS.md`, P3): the digital kernel, which is a stub and a design note today.

In the roadmap the small items (pack fixes, tidy-ups, `BootKind::Image`, BOM) are listed under P3, and the digital kernel, the Z80 and the companion models under P4, because P3 / 0.2 is already a long list and the digital kernel is a new subsystem.

## 11. Unmeasured performance risk

If the digital kernel is deferred and the Z80 bus is built on analog pad stages (about 70 stages) at `max_step = 20 ns`, the wall-clock speed is unknown. Run a spike before committing to that shortcut.

## 12. Validation record

Rerun on a box clone at `7ecbbef` with the pack author's `tools/validate.sh`:

| Check | Result |
|---|---|
| `validate-parts` on the nine packs | 5 ok; 4 fail with "needs digital.logic" (Z80, ACIA, SRAM, ROM) |
| `circuit check` with the real packs | Fails at U1, U2, U3 and U6 |
| `circuit check` with `digital.logic` stripped from a scratch copy | ok |
| `circuit fmt --check` | Canonical, byte-identical |
| `slabvolt run` | `model 'rust:z80' is not registered` |
| Router (`wiring::from_circuit`) | 0 invariant violations |
| Hand-pack BOM | R164.13 |
