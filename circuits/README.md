# Circuit files

Circuit files (`*.circuit.toml`) describe a circuit for both the simulation and
the schematic: placed parts with typed parameters, firmware by path and
SHA-256, nets in router order, per-instance schematic geometry, keepouts and
probes. The format is [RFC 0003](../rfcs/0003-circuit-file.md) (`format = 1`).

The desktop demos live in `demos/` (engine phase E4b,
[#48](https://github.com/slabvolt/slabvolt/issues/48)): `blink`, `dimmer`,
`fade`, `button` and `button-irq`. They name the firmware under `firmware/` by
path and SHA-256 and give the ESP32-C3 its datasheet supply current
(`quiescent_a`: 23 mA with the CPU running at 160 MHz, 16 mA for
`button-irq`, which sleeps in `wfi`; datasheet v2.5 Table 5-8). `slabvolt-circuit` embeds
them (feature `demos`), and the desktop app draws and runs them (its only
path since engine phase E4d).

`ne555-astable` (LED flasher), `ne555-monostable` (button one-shot) and
`ne555-pwm-dimmer` (two-diode duty control on a pot) are 555
circuits with no microcontroller. The astable starts cold
(`[sim] uic = true`: every net at 0 V and the supply applied at t = 0), since
an astable has no DC operating point; `[sim] ic = { net = volts }` sets
chosen nets at t = 0. The desktop picker runs all three: a 555 painter draws
the file's own layout (route goldens in
`crates/slabvolt-ui/src/wiring/goldens/ne555-*.routes.txt`), every routed pin is a
meter probe point, and the scope and multimeter come from the file's
`[[instrument]]` tables.

`esp32c3-555-clock` feeds a 555 astable (about 97 Hz) to an ESP32-C3 that
counts its edges (`firmware/esp32c3-clock-counter`, our own assembly, direct
boot with no ROM) and prints the frequency on UART0. An NE555 needs at least
4.5 V, so the circuit is wired like a 5 V C3 dev board: the 555 runs on the
5 V input, an AMS1117-3.3 LDO (22 µF tantalum on its output) makes the C3's
3.3 V, and a 10k/33k divider brings the 555 output down to about 3.1 V at
GPIO4 (above V_IH, below VDD + 0.3 V; R3 also limits clamp current). A CMOS
TLC555 on the 3.3 V rail would avoid the divider, but there is no part model
for it yet. The file has a scope on the clock and the timing capacitor, a
logic analyser on GPIO4 and TX (GPIO21) and a UART console on TX.

The five 0.2 schematic editor starter examples live in `examples/` (Editor E7,
[#170](https://github.com/slabvolt/slabvolt/issues/170)): `led-resistor`,
`zener-regulator`, `npn-led-switch`, `lm358-amplifier`, and `hc08-and-gate`.
They use analog and logic parts from `parts/` (no microcontroller firmware),
open from the desktop **Examples** menu or welcome panel as read-only views
that fork into an unsaved copy on first edit, and pass `slabvolt circuit check`,
`slabvolt circuit fmt --check`, ERC checks, and headless `slabvolt run` smoke
tests.

`examples/esp32-devkit-blinky.circuit.toml` (#280) puts a classic ESP32 DevKit V1
in the same folder, with a red LED on GPIO2 through 330 Ω. Open it with **Open
circuit...** in the desktop app. Its firmware is a 32-byte placeholder classic
ESP32 image header, not a compiled blink program. The circuit opens and checks
without QEMU; running it needs Espressif's `qemu-system-xtensa`.

The bus examples in `buses/` are `i2c-mpu6050`, `spi-sd-card` and `uart1-tx`.

The desktop's header and scope follow the probe named `LED current` (or
`Load current`). It names the load from what the probe measures: the LED or
motor itself, or the one in series with a probed resistor, so a motor board
reads `Motor on`, not `LED on`. Each LED glows by its own current and in its
own colour (its pack's `wavelength`).

A pin left open on purpose (a datasheet NC pin, or an output nothing reads)
goes in the component's `nc` list, for example `nc = ["3Y", "4Y"]`, instead
of on a net or behind a terminating resistor. The engine gives each one its
own node with a 1 TΩ tie to ground (about 5 pA at 5 V), so it behaves as
unconnected. Supply pins cannot be no-connect, and an `nc` pin cannot also be
on a net.

Run one headless (the ROM-booted demos need `scripts/fetch-esp-rom-elfs.sh`):

```powershell
cargo run -p slabvolt-cli -- run circuits/demos/blink.circuit.toml --until 3ms --uart
cargo run -p slabvolt-cli -- run circuits/demos/dimmer.circuit.toml --until 20ms --out dimmer.csv
```

Check and format files with the CLI:

```powershell
cargo run -p slabvolt-cli -- circuit check circuits              # every *.circuit.toml below circuits/
cargo run -p slabvolt-cli -- circuit fmt --check circuits        # fails if a file is not in canonical form
cargo run -p slabvolt-cli -- circuit fmt circuits                # rewrite in canonical form
cargo run -p slabvolt-cli -- circuit fmt --update-hashes FILE    # firmware changed on purpose: record the new SHA-256
```

Errors are printed as `file:line:column: message`. `fmt` does not keep
comments; put anything worth keeping in a `description` or `note` field.

Everything in this folder is CC-BY-SA-4.0 ([LICENSE.md](LICENSE.md)).
