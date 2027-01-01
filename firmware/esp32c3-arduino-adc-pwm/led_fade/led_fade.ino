/*
 * Slabvolt test firmware: an unmodified Arduino-ESP32 LEDC hardware fade.
 *
 * Drives an LED on GPIO8 with 5 kHz, 8-bit LEDC PWM and alternates
 * hardware-ramped fades from 0 to 255 and back to 0 over 100 ms using
 * `ledcFadeWithInterrupt`. Each completed fade prints `fade: <n> up` or
 * `fade: <n> down` on UART0.
 *
 * Copyright (C) 2027 Slabvolt contributors
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

#include <Arduino.h>

static constexpr int LED_PIN = 8;
static constexpr int FADE_MS = 100;

static TaskHandle_t g_main_task = nullptr;

void ARDUINO_ISR_ATTR onFadeEnd() {
  BaseType_t woken = pdFALSE;
  if (g_main_task != nullptr) {
    vTaskNotifyGiveFromISR(g_main_task, &woken);
    if (woken) {
      portYIELD_FROM_ISR();
    }
  }
}

void setup() {
  Serial.begin(115200);
  Serial.println("slabvolt arduino led fade");
  Serial.flush();

  g_main_task = xTaskGetCurrentTaskHandle();
  ledcAttach(LED_PIN, 5000, 8);
  ledcWrite(LED_PIN, 0);
}

void loop() {
  static uint32_t n = 0;

  if (ledcFadeWithInterrupt(LED_PIN, 0, 255, FADE_MS, onFadeEnd)) {
    ulTaskNotifyTake(pdTRUE, portMAX_DELAY);
    n++;
    Serial.printf("fade: %lu up\n", (unsigned long)n);
    Serial.flush();
  }

  if (ledcFadeWithInterrupt(LED_PIN, 255, 0, FADE_MS, onFadeEnd)) {
    ulTaskNotifyTake(pdTRUE, portMAX_DELAY);
    n++;
    Serial.printf("fade: %lu down\n", (unsigned long)n);
    Serial.flush();
  }
}
