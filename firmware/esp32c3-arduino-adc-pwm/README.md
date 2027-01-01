# esp32c3-arduino-adc-pwm

Two unmodified Arduino-ESP32 3.3.12 ADC and PWM sketches for the ESP32-C3
(AGPL-3.0-or-later):

- `pot_dimmer/pot_dimmer.ino` (`pot_dimmer.bin`): reads the potentiometer
  wiper on GPIO2 (ADC1 channel 2, 11 dB attenuation) every 5 ms, sets a
  1 kHz, 10-bit LEDC PWM duty on GPIO8 (0 to 2500 mV maps to 0 to 1024), and
  prints `adc: <mV> duty: <duty>` on UART0.
- `led_fade/led_fade.ino` (`led_fade.bin`): drives GPIO8 with 5 kHz, 8-bit
  LEDC PWM and alternates hardware fades between 0 and 255 over 100 ms using
  `ledcFadeWithInterrupt`, printing `fade: <n> up` and `fade: <n> down` on
  UART0.

## Build

Needs `arduino-cli` with `esp32:esp32@3.3.12` installed:

```bash
bash ./build.sh
```

Outputs (committed, mode 644): `partitions.bin` (flash `0x8000`),
`pot_dimmer.bin` and `led_fade.bin` (flash `0x10000`).

## Tests

`crates/slabvolt-soc-esp32c3/tests/arduino_adc_pwm.rs` (needs the fetched ROM
and bootloader).
