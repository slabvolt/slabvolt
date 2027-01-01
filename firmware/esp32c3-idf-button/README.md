# esp32c3-idf-button

Two unmodified ESP-IDF v5.3.2 push-button apps for the ESP32-C3
(AGPL-3.0-or-later):

- `main/button_poll.c` (`button_poll.bin`): polls GPIO9 with internal pull-up
  enabled (pressed = low), drives GPIO8, and prints `poll: <n> <low|high>` on
  UART0 on every change.
- `main/button_irq.c` (`button_irq.bin`): installs the GPIO ISR service on
  GPIO9 (falling edge), toggles GPIO8 in the ISR, and notifies the main task to
  print `irq: <n>` on UART0.

## Build

Needs ESP-IDF **v5.3.2** (`idf.py` after `export.sh`), or Docker:

```bash
docker run --rm -v "$PWD/../..:/project" -w /project/firmware/esp32c3-idf-button \
  -e SOURCE_DATE_EPOCH=1767225600 espressif/idf:v5.3.2 ./build.sh
```

Use the Docker command above when updating the committed binaries. CI rebuilds them in that image and compares the bytes; a local ESP-IDF installation can produce different binaries, depending on its version of esptool and other tools.

Outputs (committed, mode 644): `partitions.bin` (flash `0x8000`),
`button_poll.bin` and `button_irq.bin` (flash `0x10000`). Do not commit
`build/` or `sdkconfig`.

## Tests

`crates/slabvolt-soc-esp32c3/tests/idf_button.rs` (needs the fetched ROM and
bootloader).
