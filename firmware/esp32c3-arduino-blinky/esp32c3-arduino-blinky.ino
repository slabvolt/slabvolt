/*
 * Slabvolt test firmware: an unmodified Arduino-ESP32 blinky for the ESP32-C3.
 *
 * Built with Arduino-ESP32 3.3.12 (esp32:esp32:esp32c3) and flashed as a
 * normal app (partition table at 0x8000, app at 0x10000). The simulator runs
 * the full boot path: ROM, the ESP-IDF second-stage bootloader, then this
 * sketch from flash. It prints a banner on UART0 and toggles GPIO8 every
 * 500 us.
 *
 * Copyright (C) 2027 Slabvolt contributors
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

#include <Arduino.h>

static constexpr int LED_PIN = 8;
static constexpr unsigned int HALF_PERIOD_US = 500;

void setup() {
  pinMode(LED_PIN, OUTPUT);
  digitalWrite(LED_PIN, LOW);
  Serial.begin(115200);
  Serial.println("slabvolt arduino blinky");
  Serial.flush();
}

void loop() {
  static bool level = false;
  level = !level;
  digitalWrite(LED_PIN, level ? HIGH : LOW);
  delayMicroseconds(HALF_PERIOD_US);
}
