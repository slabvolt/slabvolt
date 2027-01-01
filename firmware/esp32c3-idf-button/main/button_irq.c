/*
 * Slabvolt test firmware: an unmodified ESP-IDF push button on a GPIO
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

#include <stdio.h>
#include <stdint.h>

#include "driver/gpio.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define BUTTON_GPIO GPIO_NUM_9
#define LED_GPIO GPIO_NUM_8

static volatile uint32_t g_presses = 0;
static volatile int g_led = 0;
static TaskHandle_t g_main_task = NULL;

static void IRAM_ATTR on_button(void *arg)
{
    (void)arg;
    g_led = !g_led;
    gpio_set_level(LED_GPIO, g_led);
    g_presses = g_presses + 1;
    BaseType_t woken = pdFALSE;
    if (g_main_task != NULL) {
        vTaskNotifyGiveFromISR(g_main_task, &woken);
        if (woken) {
            portYIELD_FROM_ISR();
        }
    }
}

void app_main(void)
{
    gpio_config_t led_cfg = {
        .pin_bit_mask = 1ULL << LED_GPIO,
        .mode = GPIO_MODE_OUTPUT,
        .pull_up_en = GPIO_PULLUP_DISABLE,
        .pull_down_en = GPIO_PULLDOWN_DISABLE,
        .intr_type = GPIO_INTR_DISABLE,
    };
    ESP_ERROR_CHECK(gpio_config(&led_cfg));
    ESP_ERROR_CHECK(gpio_set_level(LED_GPIO, 0));

    gpio_config_t btn_cfg = {
        .pin_bit_mask = 1ULL << BUTTON_GPIO,
        .mode = GPIO_MODE_INPUT,
        .pull_up_en = GPIO_PULLUP_ENABLE,
        .pull_down_en = GPIO_PULLDOWN_DISABLE,
        .intr_type = GPIO_INTR_NEGEDGE,
    };
    ESP_ERROR_CHECK(gpio_config(&btn_cfg));

    g_main_task = xTaskGetCurrentTaskHandle();
    ESP_ERROR_CHECK(gpio_install_isr_service(0));
    ESP_ERROR_CHECK(gpio_isr_handler_add(BUTTON_GPIO, on_button, NULL));

    puts("slabvolt idf button (interrupt)");
    fflush(stdout);

    uint32_t seen = 0;
    for (;;) {
        ulTaskNotifyTake(pdTRUE, portMAX_DELAY);
        uint32_t n = g_presses;
        if (n != seen) {
            seen = n;
            printf("irq: %lu\n", (unsigned long)n);
            fflush(stdout);
        }
    }
}
