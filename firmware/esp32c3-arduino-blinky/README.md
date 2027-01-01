# esp32c3-arduino-blinky

Unmodified Arduino-ESP32 3.3.12 blinky for the ESP32-C3 (AGPL-3.0-or-later).

Prints `slabvolt arduino blinky` on UART0 and toggles GPIO8 every 500 µs. The
simulator boots it through the real mask ROM and espflash's ESP-IDF
second-stage bootloader.

## Build

Needs `arduino-cli` with `esp32:esp32@3.3.12` installed:

```bash
bash ./build.sh
```

Outputs (committed, mode 644): `partitions.bin` (flash `0x8000`), `app.bin`
(flash `0x10000`).

## Tests

`crates/slabvolt-soc-esp32c3/tests/arduino_blinky.rs` (needs the fetched ROM
and bootloader).
