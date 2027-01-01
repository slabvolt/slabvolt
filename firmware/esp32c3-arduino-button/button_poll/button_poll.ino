/*
 * Slabvolt test firmware: an unmodified Arduino-ESP32 push button, polled.
 *
 * GPIO9 is the button input (pressed = low; internal pull-up enabled),
 * GPIO8 drives the LED. The loop copies the button to the LED as fast as
 * it can with no debouncing, so contact bounce shows on the LED. Each
 * change is counted and printed on UART0 as `poll: <count> <level>`.
 *
 * Copyright (C) 2027 Slabvolt contributors
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

#include <Arduino.h>

static constexpr int BUTTON_PIN = 9;
static constexpr int LED_PIN = 8;

void setup() {
  pinMode(BUTTON_PIN, INPUT_PULLUP);
  pinMode(LED_PIN, OUTPUT);
  digitalWrite(LED_PIN, LOW);
  Serial.begin(115200);
  Serial.println("slabvolt arduino button (polling)");
  Serial.flush();
}

void loop() {
  int last = digitalRead(BUTTON_PIN);
  uint32_t changes = 0;
  for (;;) {
    int level = digitalRead(BUTTON_PIN);
    digitalWrite(LED_PIN, level == LOW ? HIGH : LOW);
    if (level != last) {
      last = level;
      changes++;
      Serial.printf("poll: %lu %s\n", (unsigned long)changes, level == LOW ? "low" : "high");
      Serial.flush();
    }
  }
}
