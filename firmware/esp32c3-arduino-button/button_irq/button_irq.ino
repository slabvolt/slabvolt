/*
 * Slabvolt test firmware: an unmodified Arduino-ESP32 push button on a GPIO
 * interrupt.
 *
 * GPIO9 is the button input (pressed = low; internal pull-up enabled),
 * GPIO8 drives the LED. Every falling edge on GPIO9 raises the GPIO
 * interrupt; the ISR toggles the LED, increments the press count, and
 * notifies the main task so it can print `irq: <count>` on UART0.
 *
 * Copyright (C) 2027 Slabvolt contributors
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

#include <Arduino.h>

static constexpr int BUTTON_PIN = 9;
static constexpr int LED_PIN = 8;

static volatile uint32_t g_presses = 0;
static volatile bool g_led = false;
static TaskHandle_t g_main_task = nullptr;

void ARDUINO_ISR_ATTR onButton() {
  g_led = !g_led;
  digitalWrite(LED_PIN, g_led ? HIGH : LOW);
  g_presses = g_presses + 1;
  BaseType_t woken = pdFALSE;
  if (g_main_task != nullptr) {
    vTaskNotifyGiveFromISR(g_main_task, &woken);
    if (woken) {
      portYIELD_FROM_ISR();
    }
  }
}

void setup() {
  pinMode(BUTTON_PIN, INPUT_PULLUP);
  pinMode(LED_PIN, OUTPUT);
  digitalWrite(LED_PIN, LOW);
  g_main_task = xTaskGetCurrentTaskHandle();
  attachInterrupt(digitalPinToInterrupt(BUTTON_PIN), onButton, FALLING);
  Serial.begin(115200);
  Serial.println("slabvolt arduino button (interrupt)");
  Serial.flush();
}

void loop() {
  static uint32_t seen = 0;
  ulTaskNotifyTake(pdTRUE, portMAX_DELAY);
  uint32_t n = g_presses;
  if (n != seen) {
    seen = n;
    Serial.printf("irq: %lu\n", (unsigned long)n);
    Serial.flush();
  }
}
