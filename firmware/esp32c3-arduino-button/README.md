# esp32c3-arduino-button

Two unmodified Arduino-ESP32 3.3.12 push-button sketches for the ESP32-C3
(AGPL-3.0-or-later):

- `button_poll/button_poll.ino` (`button_poll.bin`): reads GPIO9 with internal
  pull-up enabled (pressed = low), drives the LED on GPIO8, and prints
  `poll: <n> <low|high>` on UART0 for every edge.
- `button_irq/button_irq.ino` (`button_irq.bin`): attaches a falling-edge
  interrupt on GPIO9 that toggles GPIO8 and notifies the main task to print
  `irq: <n>` on UART0.

## Build

Needs `arduino-cli` with `esp32:esp32@3.3.12` installed:

```bash
bash ./build.sh
```

Outputs (committed, mode 644): `partitions.bin` (flash `0x8000`),
`button_poll.bin` and `button_irq.bin` (flash `0x10000`).

## Tests

`crates/slabvolt-soc-esp32c3/tests/arduino_button.rs` (needs the fetched ROM
and bootloader).
