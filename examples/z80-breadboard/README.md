# Z80 breadboard computer example

A Grant Searle 32K-RAM compatible Z80 breadboard computer built from a Z84C0008PEC CMOS Z80, W27C512-12 parallel ROM, HM62256 32 KB SRAM, 74HCT04/74HCT32 glue logic, 74HC574 8-bit LED latch, and HD63B50P 6850 ACIA UART.

## Memory and I/O map

| Range | Device | Decode |
|---|---|---|
| `0x0000..0x7FFF` | U2 W27C512-12 ROM (pin 1 A15 tied to GND) | `/CE = A15 OR /MREQ` (U4.1) |
| `0x8000..0xFFFF` | U3 HM62256 32 KB SRAM | `/CS = (NOT A15) OR /MREQ` (U5.1, U4.2) |
| I/O write `0x00..0x7F` | U7 74HC574 LED latch | `CLK = (/IORQ OR /WR) OR A7` (U4.3, U4.4) |
| I/O `0x80 / 0x81` | U6 HD63B50P 6850 ACIA | `E = NOT /IORQ` (U5.2), `CS0 = /M1`, `CS1 = A7`, `/CS2 = A6`, `RS = A0`, `R/W = /WR` |

## Hardware and simulation design notes

1. **ACIA data clock within spec (`fc <= 1.5 MHz`):** The HD63B50P / MC68B50 datasheet limits `RXCLK`/`TXCLK` to 1.5 MHz maximum. Rather than feeding the 3.6864 MHz CPU clock directly (which violates the 1.5 MHz rating), this example clocks `U6` from `X2` at **921.6 kHz** (exact `/4` of 3.6864 MHz), giving 57600 baud with the ACIA's `/16` divider. The `hitachi.hd63b50p` pack declares `fc.max = 1.5e6 Hz` and the digital model emits a warning if exceeded.
2. **RXD pull-up (`R11 = 10 kΩ`):** When no external USB-TTL adapter is plugged into `J1`, `rxd` must not read as a fake idle-high. `R11` pulls `rxd` to `VCC`, and `U6` warns if `RXDATA` is left floating.
3. **Volatile power-up state:** `U3` (HM62256 SRAM) and `U7` (74HC574) power up `Logic::Unknown` or deterministically seeded rather than zero-cleared, so the firmware's RAM test exercises real writes and reads.
4. **ACIA `R/W` hold against `E` (`t_AH`):** Because `R/W = /WR` and `E = NOT /IORQ`, `/WR` and `/IORQ` rise together on T3 falling, so `E` falls one 74HCT04 propagation delay (~10 ns) after `R/W` has already risen. The digital model preserves real gate delays and surfaces this `t_AH` hold observation rather than hiding it with zero-delay gates.
5. **74HC574 cascaded OR-gate clock path:** `latch_clk` passes through two 74HCT32 stages (~24 ns total), comfortably inside the Z84C00's ~60 ns data hold after `/WR` rises at 3.6864 MHz. A single 3-input OR (74HCT4075) would reduce this to one gate delay.
6. **Z84C00 CMOS clock level:** `U1.CLK` requires `VIH >= VCC - 0.6 V` (4.4 V at 5 V). Use a 5 V CMOS oscillator can, not a TTL-only can.
7. **LED current:** 4.7 kΩ series resistors limit LED current to ~0.6 mA (red) or ~0.3 mA (blue), keeping `U7` lightly loaded.

## Running the simulation tests

```sh
cargo test -p slabvolt-cpu-z80
cargo test -p slabvolt-circuit --test z80_breadboard_example
```
