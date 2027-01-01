# esp32c3-idf-adc-pwm

Two unmodified ESP-IDF v5.3.2 ADC and PWM apps for the ESP32-C3
(AGPL-3.0-or-later):

- `main/pot_dimmer.c` (`pot_dimmer.bin`): reads GPIO2 (ADC1 channel 2,
  12 dB attenuation, curve-fitting calibration) every 5 ms, sets a 1 kHz,
  10-bit LEDC PWM duty on GPIO8 (0 to 2500 mV maps to 0 to 1024), and prints
  `adc: <mV> duty: <duty>` on UART0.
- `main/led_fade.c` (`led_fade.bin`): drives GPIO8 with 5 kHz, 8-bit LEDC PWM
  and alternates hardware fades between 0 and 255 over 100 ms using
  `ledc_set_fade_time_and_start` with `LEDC_FADE_WAIT_DONE`, printing
  `fade: <n> up` and `fade: <n> down` on UART0.

## Build

Needs ESP-IDF **v5.3.2** (`idf.py` after `export.sh`), or Docker:

```bash
docker run --rm -v "$PWD/../..:/project" -w /project/firmware/esp32c3-idf-adc-pwm \
  -e SOURCE_DATE_EPOCH=1767225600 espressif/idf:v5.3.2 ./build.sh
```

Use the Docker command above when updating the committed binaries. CI rebuilds them in that image and compares the bytes; a local ESP-IDF installation can produce different binaries, depending on its version of esptool and other tools.

Outputs (committed, mode 644): `partitions.bin` (flash `0x8000`),
`pot_dimmer.bin` and `led_fade.bin` (flash `0x10000`). Do not commit
`build/` or `sdkconfig`.

## Tests

`crates/slabvolt-soc-esp32c3/tests/idf_adc_pwm.rs` (needs the fetched ROM and
bootloader).
