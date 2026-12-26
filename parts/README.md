# Parts library

One folder per part: `parts/<category>/<manufacturer>-<part>/part.toml`, or
`parts/<category>/<part>/` for generic parts. The schema is defined in
`crates/slabvolt-parts`; the `[analog]` section maps a part onto solver devices
(`slabvolt_components::analog`, see `AGENTS.md` section 3b). See
[CONTRIBUTING.md](../CONTRIBUTING.md) for how to add a part, and
[LICENSE.md](LICENSE.md) for licensing rules. Under the engine plan
([`docs/design/engine-components.md`](../docs/design/engine-components.md))
each part becomes a component on the engine API, so list every pin,
including supply and ground pins. Instrument profiles (multimeter, scope, PSU, logic analyser) live under `parts/instruments/` as `instrument.toml`. A planned part creator for authoring packs is specified in [`docs/design/part-creator.md`](../docs/design/part-creator.md).

Every part is a **pack** (format 1): top-level `format = 1`, `[part] api` and `capabilities`, `bom = false` for bench equipment, and a `[symbol]` the schematic draws from shape data. The format is described in [`docs/design/component-packs.md`](../docs/design/component-packs.md). `slabvolt validate-parts parts/` checks every pack. Symbols that are not parts (the ground mark) live in `parts/symbols/<name>/symbol.toml`.

Current parts:

| Folder | Part id | Part |
|---|---|---|
| `passives/resistor` | `generic.resistor` | Chip resistor |
| `passives/capacitor-mlcc` | `generic.capacitor-mlcc` | Ceramic chip capacitor (X5R/X7R) |
| `passives/capacitor-tantalum` | `generic.capacitor-tantalum` | Tantalum chip capacitor 22 µF 16 V |
| `leds/red-0603` | `generic.led-red-0603` | LED, red, 0603 |
| `leds/green-0603` | `generic.led-green-0603` | LED, green, 0603 |
| `leds/blue-0603` | `generic.led-blue-0603` | LED, blue, 0603 |
| `discretes/npn-small-signal` | `generic.npn-small-signal` | Small-signal NPN transistor (MMBT3904 class) |
| `discretes/1n4148` | `onsemi.1n4148` | 1N4148 small-signal switching diode, DO-35 (Shockley diode fitted to the typical forward curve in onsemi 1N914/D) |
| `switches/pushbutton-6mm` | `generic.pushbutton` | Tactile push button, 6 mm, SPST-NO (ideal switch: `ron`/`roff`) |
| `passives/bourns-ptv09a` | `bourns.ptv09a-b103` | Potentiometer, 9 mm rotary, 10 kΩ linear (two resistors split at the wiper: `position`) |
| `regulators/ams1117` | `ams.ams1117-3.3` | AMS1117-3.3 1 A LDO, with our own macromodel (`ams1117.lib`) |
| `regulators/torex-xc6206` | `torex.xc6206p332mr` | XC6206P332MR 3.3 V 200 mA LDO, SOT-23, with our own macromodel (`xc6206.lib`, fit to Torex ETR03005-008b) |
| `sensors/bosch-bme280` | `bosch.bme280` | GY-BME280 breakout: BME280 with the module's XC6206 regulator, 10 kΩ pull-ups and 2N7002DW I²C level shifter (Rust model `rust:bme280`; `address`, ambient and trimming parameters) |
| `sensors/bosch-bme280-lga` | `bosch.bme280-lga` | BME280, bare LGA, on I²C (Rust model `rust:bme280-lga`: registers, modes, timing, compensation; ambient `temperature`, `pressure`, `humidity`) |
| `memory/microchip-24lc02b` | `microchip.24lc02b` | 24LC02B 2 Kbit I²C EEPROM, PDIP-8 (Rust model `rust:24lc02b`, fit to DS21709J) |
| `bench/psu` | `bench.psu` | Bench power supply (instrument: CV with a current limit, no variant) |
| `mcu/esp32-c3` | `espressif.esp32-c3` | ESP32-C3 (Rust SoC model; pins including 3V3 and GND) |
| `discretes/2n3904` | `onsemi.2n3904` | 2N3904 NPN, 40 V 200 mA (Gummel-Poon fit to onsemi 2N3904/D) |
| `discretes/2n7002` | `onsemi.2n7002` | 2N7002 N-channel MOSFET, 60 V 115 mA (level 3 fit to onsemi NDS7002A/D, with body diode and nonlinear Cgd) |
| `discretes/bc547b` | `onsemi.bc547b` | BC547B NPN, 45 V 100 mA (Gummel-Poon fit to onsemi BC546/D) |
| `logic/sn74hc00` | `ti.sn74hc00n` | SN74HC00N quad 2-input NAND (behavioural CMOS fit to TI SCLS181H) |
| `logic/sn74hc04` | `ti.sn74hc04n` | SN74HC04N hex inverter (fit to TI SCLS078H) |
| `logic/sn74hc14` | `ti.sn74hc14n` | SN74HC14N hex Schmitt inverter (fit to TI SCLS085L) |
| `logic/sn74hc595` | `ti.sn74hc595n` | SN74HC595N shift register, 3-state output latches (fit to TI SCLS041J) |
| `drivers/l293d` | `ti.l293dne` | L293DNE quadruple half-H driver, 600 mA (behavioural fit to TI SLRS008D) |
| `drivers/tb6612fng` | `toshiba.tb6612fng` | TB6612FNG dual DC-motor driver, SSOP24 (mixed-signal model: control logic plus DMOS half bridges, fitted to the Toshiba TB6612FNG datasheet) |
| `motors/mabuchi-fa-130ra` | `mabuchi.fa-130ra-2270` | FA-130RA-2270 brushed DC motor, 1.5 V (fit to the Mabuchi performance table) |
| `discretes/p2n2222a` | `onsemi.p2n2222a` | P2N2222A NPN, 40 V 600 mA (Gummel-Poon fit to onsemi P2N2222A/D) |
| `optoelectronic/photodiode-bpw34` | `vishay.bpw34` | BPW34 PIN photodiode (diode plus photocurrent; placement `irradiance` in W/m², `wavelength` in nm, `angle` in degrees; pins 1 = K, 2 = A) |
| `timers/ne555` | `ti.ne555` | NE555 precision timer macromodel (`ne555.lib`), checked against TI SLFS022K |
