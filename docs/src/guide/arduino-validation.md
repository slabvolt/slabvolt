# Arduino-ESP32 validation suite

Slabvolt tracks the upstream `espressif/arduino-esp32` `tests/validation` suite at release `3.3.12` on target `esp32c3` (`esp32:esp32:esp32c3`).
Each enabled sketch compiles with `arduino-cli` as an unmodified ESP32-C3 image, boots through the fetched ESP32-C3 mask ROM and bootloader on a minimal `.circuit.toml` fixture, and checks deterministic UART and electrical probe assertions.

## Summary

| Metric | Count |
| --- | ---: |
| Upstream sketches tracked | 41 |
| Enabled in Slabvolt harness | 6 |
| Passing | 0 |
| Pending CI run | 6 |
| Failing | 0 |
| Skipped | 35 |

## Running locally

```bash
# 1. Fetch pinned ESP32-C3 ROM and bootloader (never committed)
scripts/fetch-esp-rom-elfs.sh

# 2. Validate fixtures, matrix schema, and harness unit tests offline
cargo run -p slabvolt-cli -- circuit check tests/arduino-validation/fixtures
python3 -m unittest discover -s tests/arduino-validation

# 3. Compile and run enabled upstream sketches (requires arduino-cli + esp32 core)
git clone --depth 1 --branch 3.3.12 https://github.com/espressif/arduino-esp32.git /tmp/arduino-esp32
python3 scripts/arduino_validation.py run --upstream-dir /tmp/arduino-esp32 --slabvolt target/debug/slabvolt
```

## Enabled sketches

| Sketch | Category | Status | Fixture | Window | Notes |
| --- | --- | --- | --- | --- | --- |
| `adc_pwm` | analog | `pending` | `tests/arduino-validation/fixtures/adc_pwm.circuit.toml` | `800ms` | GPIO0 (A0) pot divider, GPIO3 LEDC output, GPIO10 SigmaDelta load. |
| `gpio` | gpio | `pending` | `tests/arduino-validation/fixtures/gpio.circuit.toml` | `800ms` | GPIO10 pushbutton to GND and GPIO4 red LED; upstream interactive sync tokens require host UART stimulus for later stages. |
| `i2c_master` | bus | `pending` | `tests/arduino-validation/fixtures/i2c_master.circuit.toml` | `800ms` | Pin-level I2C0 on GPIO8 (SDA) and GPIO9 (SCL) with 4.7 kohm pull-ups and 0x68 slave. |
| `spi` | bus | `pending` | `tests/arduino-validation/fixtures/spi.circuit.toml` | `800ms` | SPI2 on GPIO4 (SCK), GPIO5 (MISO), GPIO6 (MOSI), GPIO7 (CS) with 100 ohm MOSI-MISO loopback. |
| `timer` | timers | `pending` | `tests/arduino-validation/fixtures/timer.circuit.toml` | `2500ms` | Hardware APB (4 MHz) and XTAL (1 kHz) timer alarm and interrupt Unity suite. |
| `uart` | bus | `pending` | `tests/arduino-validation/fixtures/uart.circuit.toml` | `1000ms` | UART0 Unity reporter with UART1 TX (GPIO19) to RX (GPIO18) 100 ohm loopback. |

## Full compatibility matrix

| Sketch | Category | Status | Reason / Notes |
| --- | --- | --- | --- |
| `adc_pwm` | analog | `pending` | GPIO0 (A0) pot divider, GPIO3 LEDC output, GPIO10 SigmaDelta load. |
| `ble` | wireless | `skip` | BLE radio and NimBLE/Bluedroid controller not yet modelled. |
| `bt_classic` | wireless | `skip` | Bluetooth Classic hardware is not present on ESP32-C3. |
| `bt_inuse_override` | wireless | `skip` | Bluetooth controller not yet modelled. |
| `bt_mem_wrap` | wireless | `skip` | Bluetooth controller memory wrapper not yet modelled. |
| `clock` | system | `skip` | Dynamic CPU frequency scaling and PLL clock switching not yet enabled in harness. |
| `console` | system | `skip` | Requires interactive UART0 host input over the serial console. |
| `dac` | analog | `skip` | DAC peripheral is not present on ESP32-C3. |
| `democfg` | system | `skip` | Upstream CI demo configuration fixture, not a peripheral validation sketch. |
| `eeprom` | storage | `skip` | Persistent NVS/EEPROM flash writes across resets not yet exercised in harness. |
| `esp_now` | wireless | `skip` | Wi-Fi / ESP-NOW radio not yet modelled. |
| `ethernet` | networking | `skip` | External Ethernet PHY and MAC peripheral not yet modelled. |
| `fs` | storage | `skip` | SPIFFS / LittleFS / FFat flash filesystem partitions not yet wired in harness. |
| `gpio` | gpio | `pending` | GPIO10 pushbutton to GND and GPIO4 red LED; upstream interactive sync tokens require host UART stimulus for later stages. |
| `hash` | crypto | `skip` | CPU-fed SHA-224 and SHA-256 are modelled, but the hardware SHA accelerator is not yet wired into the harness. |
| `hello_world` | system | `skip` | Baseline print sketch; covered by peripheral suites and eligible for next batch. |
| `i2c_master` | bus | `pending` | Pin-level I2C0 on GPIO8 (SDA) and GPIO9 (SCL) with 4.7 kohm pull-ups and 0x68 slave. |
| `i2s` | audio | `skip` | I2S audio peripheral not yet modelled. |
| `keyboard_layout` | usb | `skip` | USB-OTG HID peripheral is not present on ESP32-C3. |
| `multitasking` | system | `skip` | Multi-core FreeRTOS scheduling tests target dual-core ESP32/ESP32-S3. |
| `network_client` | networking | `skip` | Requires Wi-Fi/Ethernet network stack and external test server. |
| `networking` | networking | `skip` | Requires Wi-Fi/Ethernet network stack not yet modelled. |
| `nvs` | storage | `skip` | Flash NVS write/erase persistence not yet exercised in harness. |
| `openthread` | wireless | `skip` | IEEE 802.15.4 / OpenThread radio is not present on ESP32-C3. |
| `ota` | storage | `skip` | OTA firmware update requires network transport and dual-slot flash writes. |
| `periman` | system | `skip` | Peripheral manager cross-peripheral handoff depends on unmodelled peripherals. |
| `power_management` | power | `skip` | Light-sleep and deep-sleep RTC wake paths not yet modelled. |
| `psram` | memory | `skip` | External PSRAM is not supported on ESP32-C3. |
| `sdcard` | storage | `skip` | SPI SD card model (parts/memory/sd-card-spi) exists but is not yet wired into the harness. |
| `signed_ota` | storage | `skip` | Signed OTA requires secure-boot crypto and network transport. |
| `spi` | bus | `pending` | SPI2 on GPIO4 (SCK), GPIO5 (MISO), GPIO6 (MOSI), GPIO7 (CS) with 100 ohm MOSI-MISO loopback. |
| `ticker` | timers | `skip` | Software Ticker periodic callbacks queued for second validation batch. |
| `timer` | timers | `pending` | Hardware APB (4 MHz) and XTAL (1 kHz) timer alarm and interrupt Unity suite. |
| `tls_http` | networking | `skip` | Requires Wi-Fi network stack and external TLS endpoint. |
| `touch` | analog | `skip` | Capacitive touch peripheral is not present on ESP32-C3. |
| `uart` | bus | `pending` | UART0 Unity reporter with UART1 TX (GPIO19) to RX (GPIO18) 100 ohm loopback. |
| `unity` | system | `skip` | Unity framework self-test; Unity assertions are exercised by the enabled peripheral sketches. |
| `webserver` | networking | `skip` | Requires Wi-Fi network stack and HTTP client host. |
| `wifi` | wireless | `skip` | Wi-Fi radio and TCP/IP stack not yet modelled. |
| `wifi_ap` | wireless | `skip` | Wi-Fi SoftAP radio not yet modelled. |
| `zigbee` | wireless | `skip` | IEEE 802.15.4 / Zigbee radio is not present on ESP32-C3. |
