/*
 * Slabvolt test firmware: an unmodified Arduino-ESP32 pot-to-LED dimmer.
 *
 * Reads the potentiometer wiper on GPIO2 (ADC1_CH2, 11 dB attenuation)
 * and drives an LED on GPIO8 with 1 kHz, 10-bit LEDC PWM proportional to
 * the wiper voltage (0 mV = off, >= 2500 mV = full duty). Each sample is
 * printed on UART0 as `adc: <mV> duty: <duty>`.
 *
 * Copyright (C) 2027 Slabvolt contributors
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

#include <Arduino.h>

static constexpr int POT_PIN = 2;
static constexpr int LED_PIN = 8;
static constexpr uint32_t FULL_MV = 2500;
static constexpr uint32_t FULL_DUTY = 1U << 10;

void setup() {
  Serial.begin(115200);
  Serial.println("slabvolt arduino pot dimmer");
  Serial.flush();

  analogReadResolution(12);
  analogSetPinAttenuation(POT_PIN, ADC_11db);
  ledcAttach(LED_PIN, 1000, 10);
  ledcWrite(LED_PIN, 0);
}

void loop() {
  uint32_t mv = analogReadMilliVolts(POT_PIN);
  uint32_t clamped = mv > FULL_MV ? FULL_MV : mv;
  uint32_t duty = (clamped * FULL_DUTY) / FULL_MV;
  ledcWrite(LED_PIN, duty);
  Serial.printf("adc: %lu duty: %lu\n", (unsigned long)mv, (unsigned long)duty);
  Serial.flush();
  delay(5);
}
