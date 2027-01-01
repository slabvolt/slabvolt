# Your first schematic in Slabvolt™

This guide walks you through building, wiring, checking, simulating, and saving a first schematic in the Slabvolt™ 0.2 desktop editor: a 5 V bench supply driving a red 0603 LED through a 330 ohm resistor. The finished circuit ships as `circuits/examples/led-resistor.circuit.toml`, alongside four more starter examples in the same folder.

## Launch the app and start a blank circuit

Build and open the desktop app from the repository root:

```bash
cargo run --release -p slabvolt-app --features gui
```

On first launch, the welcome panel offers **New blank circuit**, **Open circuit...**, a four-step quick-start checklist, and the five starter examples. Click **New blank circuit** (or **New** / `Ctrl+N` in the top bar). Slabvolt™ opens an empty schematic with a `gnd` net and shows the **Parts** palette on the left.

The user can reopen the welcome panel at any time from **Examples → Welcome & quick start...** in the top bar.

## 1. Place the supply, resistor, LED, and ground

Every component in the 0.2 palette is a real analog or logic part from `parts/` with cited ratings and a SPICE or Rust solver model.

1. In the **Parts** palette, search for `psu`, click **Bench power supply** (`bench.psu`), and click on the left side of the canvas to place `V1`.
2. Search for `resistor`, click **Resistor** (`generic.resistor`), and place `R1` to the right of `V1`. Press `R` before clicking if the user wants to rotate a part by 90 degrees.
3. Search for `red`, click **Red LED 0603** (`generic.led-red-0603`), and place `D1` to the right of `R1`.
4. Select **Ground** in the palette and place `GND1` below `D1`. Press `Esc` to return to the select tool.

![Parts palette and placed components on the 4-unit grid](img/first-schematic-place.svg)

*Figure 1: Parts palette and placed components on the 4-unit grid: V1 (5 V bench PSU), R1 (330 ohm), D1 (red 0603 LED), and GND1, ready for pin-to-pin wiring.*

## 2. Wire the pins together

Click one pin, then click another pin, to draw an orthogonal wire on the 4-unit grid. The router avoids component bodies, places junction dots at T-junctions, and draws small hops where wires cross.

1. Wire `V1.+` to `R1.1` (supply rail, `vcc`).
2. Wire `R1.2` to `D1.A` (LED anode, `led_a`).
3. Wire `D1.K` to `GND1.1`, then wire `V1.-` to `GND1.1` so the supply return shares the `gnd` net.

To connect distant pins by name instead of running a long wire, press `L` and place a net label on each net. Drag any wire segment to add or adjust a waypoint, or click **Autoroute net** in the toolbar to reset a net to the router's default path.

## 3. Edit values in the Inspector

Click `R1` on the canvas to open it in the **Inspector** panel on the right.

1. Set **Resistance** to `330` (the input accepts SI suffixes such as `10k`, `4.7u`, or `330`).
2. Pick a stock **Variant** if the user wants a specific package and MPN on the bill of materials.
3. Click `V1` and confirm **Volts** is `5.0` (with default `0.01` ohm series resistance and `0.5` A current limit).

While typing or dragging, Slabvolt™ waits 150 ms before re-solving; pressing `Enter` commits the edit and re-solves immediately.

![Orthogonal pin-to-pin wiring alongside the Inspector panel](img/first-schematic-wired.svg)

*Figure 2: Orthogonal pin-to-pin wiring for vcc, led_a, and gnd alongside the Inspector with R1 selected at 330 ohm.*

## 4. Watch live readings and clear Checks

As soon as the circuit is wired, the live simulation runs the SPICE transient solver in the background and updates every reading without blocking the UI:

- `v(vcc)` settles at `5.000 V`
- `v(led_a)` settles at `1.939 V` across the red 0603 LED
- `i(R1)` settles at `9.28 mA` (about `28.4 mW` dissipated in `R1`, well below a 100 mW 0603 resistor rating)

Open the **Checks** panel below the Inspector to inspect electrical rule checks (ERC). A finished circuit reports `0 errors · 0 warnings`. If a pin is left floating, a ground net is missing, or a supply exceeds a part's datasheet rating, Checks names the exact component and pin so the user can fix it before saving. When the simulation is paused, click **DC op** in the Checks panel to solve a one-shot operating point for the current edits.

![Live SPICE readings and ERC Checks for the finished LED circuit](img/first-schematic-live.svg)

*Figure 3: Live SPICE readings and ERC Checks for the finished LED circuit: 5.000 V supply, 1.939 V LED anode, 9.28 mA through R1, and zero check findings.*

![DC values overlay and inspection cards for the ESP32-C3 and red LED in Slabvolt™](img/02-dc-overlay-inspect.gif)

*Enabling **DC values** on the ESP32-C3 LED blink circuit overlays voltages, currents and power on the schematic. Clicking `U1` (ESP32-C3) or `D1` (red LED) opens a card with that component's live readings.*

## 5. Save, verify from the CLI, and inspect the BOM

Press `Ctrl+S` (or click **Save As...**) to write the circuit in canonical RFC 0003 `.circuit.toml` format. The saved file holds both the simulation netlist and the schematic geometry.

From a terminal, the user can verify, format, simulate headlessly, and export a BOM for any saved file:

```bash
cargo run -p slabvolt-cli -- circuit check circuits/examples/led-resistor.circuit.toml
cargo run -p slabvolt-cli -- circuit fmt --check circuits/examples/led-resistor.circuit.toml
cargo run -p slabvolt-cli -- run circuits/examples/led-resistor.circuit.toml --until 2ms --out led.csv
cargo run -p slabvolt-cli -- bom circuits/examples/led-resistor.circuit.toml
```

## Five bundled starter examples

All five examples live in `circuits/examples/` and can be opened directly from the welcome panel or **Examples** in the top bar. Editing a bundled example automatically forks it into an unsaved copy so the original file stays untouched.

| Example | File | Level | What it demonstrates | Steady-state check |
|---|---|---|---|---|
| LED and current-limiting resistor | `circuits/examples/led-resistor.circuit.toml` | Beginner | Palette placement, orthogonal wiring, ground symbol, Inspector edits | `v(led_a) = 1.94 V`, `i(R1) = 9.28 mA` |
| 5.1 V Zener shunt regulator | `circuits/examples/zener-regulator.circuit.toml` | Beginner | 1N4733A Zener clamping from a 9 V rail, net label `vreg`, 1 kohm load | `v(vreg) = 4.98 V`, `i(R2) = 4.98 mA` |
| 2N3904 NPN low-side LED switch | `circuits/examples/npn-led-switch.circuit.toml` | Intermediate | BJT base biasing (10 kohm), low-side switching, collector saturation | `v(base) = 0.74 V`, `v(col) = 0.08 V`, `i(R2) = 12.9 mA` |
| LM358 non-inverting amplifier (x2) | `circuits/examples/lm358-amplifier.circuit.toml` | Intermediate | LM358 SPICE macromodel, resistive feedback gain (1 + R4/R3 = 2), channel-2 termination | `v(vin) = 2.09 V`, `v(vout) = 4.19 V` |
| 74HC08 AND gate logic indicator | `circuits/examples/hc08-and-gate.circuit.toml` | Intermediate | SN74HC08N DIP-14 pinout, 100 nF VCC decoupling (C1), grounded unused CMOS inputs, `nc` unused outputs | `v(out_y) = 4.86 V`, `i(R3) = 4.01 mA` |

## Find parts, nets and commands with Ctrl+K

Press `Ctrl+K` (`Cmd+K` on macOS) to open the search palette from the demo view or the editor. It searches the components in the open circuit (by reference such as `R1`, value or part name), nets (by name or label), the instruments, the demo circuits, starter examples and recently opened files, and the editor and app commands. Results are ranked by how well they match and grouped by kind, and each command shows its shortcut where it has one.

Use `Up` and `Down` to move through the results and `Enter` to choose one. Choosing a component or net selects it and brings it into view on the canvas; choosing an instrument scrolls to it, and choosing a demo, example or recent file opens it. `Escape` closes the palette. The shortcut does nothing while the user is typing in a text field, so it does not interfere with editing values or naming nets.

![Ctrl+K search and the Parts palette in the Slabvolt™ schematic editor](img/03-command-part-palette.gif)

*`Ctrl+K` opens search across circuits, parts, nets, instruments and commands. The recording then opens the schematic editor, searches the Parts palette for resistors and switches between component categories.*

## What comes next

- You can place an ESP32-C3 from **Microcontrollers** in the parts palette (#249). Select it and use the **FIRMWARE** section of the properties inspector to attach an ELF (direct boot), an ESP flash image (ROM boot) or a raw ROM image. The bundled ESP32-C3 demos are in `circuits/demos/` and run in both the desktop picker and `slabvolt run`.
- For the full circuit file specification, see [RFC 0003](https://github.com/slabvolt/slabvolt/blob/main/rfcs/0003-circuit-file.md).
