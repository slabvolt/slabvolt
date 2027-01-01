# Parts library

One folder per part: `parts/<category>/<manufacturer>-<part>/part.toml`, or
`parts/<category>/<part>/` for generic parts. The schema is defined in
`crates/slabvolt-parts`; the `[analog]` section maps a part onto solver devices
(`slabvolt_components::analog`, see `AGENTS.md` section 3b). See
[CONTRIBUTING.md](../CONTRIBUTING.md) for how to add a part, and
[LICENSE.md](LICENSE.md) for licensing rules. Under the engine plan
([`docs/design/engine-components.md`](../docs/design/engine-components.md))
each part becomes a component on the engine API, so list every pin,
including supply and ground pins. Instrument profiles (multimeter, scope, PSU, logic analyser) live under `parts/instruments/` as `instrument.toml`. The part creator for authoring packs (`slabvolt part` and the `slabvolt-part-creator` window, C1 and C2) is on `main`; its design is specified in [`docs/design/part-creator.md`](../docs/design/part-creator.md).

Every part is a **pack** (format 1): top-level `format = 1`, `[part] api` and `capabilities`, `bom = false` for bench equipment, and a `[symbol]` the schematic draws from shape data. The format is described in [`docs/design/component-packs.md`](../docs/design/component-packs.md). `slabvolt validate-parts parts/` checks every pack. Symbols that are not parts (the ground mark) live in `parts/symbols/<name>/symbol.toml`.

The library has 66 official part packs:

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
| `mcu/esp32-c3-devkitm-1` | `espressif.esp32-c3-devkitm-1` | Espressif ESP32-C3-DevKitM-1, 30-pin (native `rust:esp32c3`) |
| `mcu/esp32-c3-supermini` | `generic.esp32-c3-supermini` | ESP32-C3 SuperMini, 16-pin (native `rust:esp32c3`) |
| `mcu/esp32-devkit-v1` | `doit.esp32-devkit-v1` | DOIT ESP32 DevKit V1, 30-pin, ESP32-WROOM-32 (classic ESP32 via `rust:esp32`; qemu-system-xtensa sidecar only when firmware runs) |
| `mcu/esp32-devkitc` | `espressif.esp32-devkitc-v4` | Espressif ESP32-DevKitC V4, 38-pin, ESP32-WROOM-32 (classic ESP32 via `rust:esp32`) |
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
| `passives/capacitor-electrolytic` | `nichicon.uvr1e101mdd` | Nichicon UVR aluminium electrolytic capacitor, 100 µF 25 V (radial, ±20 %; ESR about 0.4 Ω typical, from the Nichicon UVR datasheet) |
| `passives/inductor` | `bourns.srr1260` | Bourns SRR1260 shielded power inductor, 10 / 47 / 100 µH (±20 %; DCR 95 mΩ max and Isat 3.0 A at 47 µH) |
| `discretes/1n4007` | `onsemi.1n4007` | 1N4007 1000 V 1 A rectifier diode (VF 1.1 V max at 1 A, from onsemi 1N4001..1N4007 Rev. 11) |
| `discretes/ss14` | `vishay.ss14` | SS14 40 V 1 A SMD Schottky diode, SMA (VF 0.5 V max at 1 A, from Vishay SS12..SS16) |
| `discretes/1n5819` | `onsemi.1n5819` | 1N5819 40 V 1 A Schottky diode (VF 0.6 V max at 1 A, from onsemi 1N5817/1N5818/1N5819 Rev. 9) |
| `discretes/bzx84c3v3` | `nexperia.bzx84c3v3` | BZX84-C3V3 3.3 V 250 mW Zener diode (VZ 3.1 to 3.5 V at 5 mA, from Nexperia BZX84 Rev. 6) |
| `discretes/bzx84c5v1` | `nexperia.bzx84c5v1` | BZX84-C5V1 5.1 V 250 mW Zener diode (VZ 4.8 to 5.4 V at 5 mA, from Nexperia BZX84 Rev. 6) |
| `discretes/2n3906` | `onsemi.2n3906` | 2N3906 PNP small-signal transistor, -40 V -200 mA (fit to onsemi 2N3906 Rev. 8) |
| `discretes/bc557b` | `onsemi.bc557b` | BC557B PNP small-signal transistor, -45 V -100 mA (fit to onsemi BC556/BC557/BC558) |
| `discretes/ao3400a` | `aos.ao3400a` | AO3400A 30 V 5.7 A logic-level N-MOSFET |
| `discretes/ao3401a` | `aos.ao3401a` | AO3401A -30 V -4 A logic-level P-MOSFET |
| `discretes/irlz44n` | `infineon.irlz44n` | IRLZ44N 55 V 47 A logic-level power N-MOSFET |
| `leds/yellow-0603` | `kingbright.apt1608syck` | Yellow 0603 LED |
| `leds/white-0603` | `kingbright.apt1608qwf` | White 0603 LED |
| `regulators/ams1117-5.0` | `ams.ams1117-5.0` | AMS1117-5.0 1 A LDO, with the AMS1117 macromodel (`ams1117.lib`) |
| `regulators/tl431` | `ti.tl431` | TL431 programmable shunt voltage reference, with our own macromodel (`tl431.lib`, fit to TI SLVS543Q) |
| `opamps/lm358` | `ti.lm358` | LM358 dual operational amplifier, with our own macromodel (`lm358.lib`, fit to TI SLOS068AA) |
| `opamps/mcp6002` | `microchip.mcp6002` | MCP6002 dual rail-to-rail CMOS op-amp, with our own macromodel (`mcp6002.lib`) |
| `comparators/lm393` | `ti.lm393` | LM393 dual open-collector comparator, with our own macromodel (`lm393.lib`, fit to TI SLCS005AE) |
| `relays/omron-g5le-1-5v` | `omron.g5le-1-5vdc` | G5LE-1 5VDC SPDT power relay (Rust model `rust:relay`: coil, flyback and contacts) |
| `motors/towerpro-sg90` | `towerpro.sg90` | SG90 9g micro PWM servo (Rust model `rust:servo`) |
| `motors/emax-es9051` | `emax.es9051` | ES9051 4.3g digital micro PWM servo (Rust model `rust:servo`) |
| `sensors/tdk-mpu6050` | `tdk.mpu6050` | MPU-6050 6-axis IMU, GY-521 (Rust model `rust:mpu6050`) |
| `sensors/ntc-10k` | `murata.ncp18xh103f03rb` | Murata 10 kΩ NTC thermistor (B3380) |
| `displays/sitronix-st7735` | `sitronix.st7735` | ST7735 128×160 SPI TFT display (Rust model `rust:st7735`) |
| `memory/sd-card-spi` | `generic.sd-card-spi` | SD/SDHC memory card, SPI mode (Rust model `rust:sd_card`) |
| `discretes/bss84` | `onsemi.bss84` | BSS84 P-channel MOSFET, -50 V, SOT-23 |
| `discretes/1n4733a` | `onsemi.1n4733a` | 1N4733A Zener diode, 5.1 V, 1 W |
| `logic/sn74hc02` | `ti.sn74hc02n` | SN74HC02N quadruple 2-input NOR gate |
| `logic/sn74hc08` | `ti.sn74hc08n` | SN74HC08N quadruple 2-input AND gate |
| `logic/sn74hc32` | `ti.sn74hc32n` | SN74HC32N quadruple 2-input OR gate |
| `logic/sn74hc86` | `ti.sn74hc86n` | SN74HC86N quadruple 2-input XOR gate |
