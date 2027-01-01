/*
 * Slabvolt test firmware: an unmodified ESP-IDF push button, polled.
 *
 * GPIO9 is the button input (pressed = low; internal pull-up enabled),
 * GPIO8 drives the LED. The loop copies the button to the LED as fast as
 * it can with no debouncing, so contact bounce shows on the LED. Each
 * change is counted and printed on UART0 as `poll: <count> <level>`.
 *
 * Copyright (C) 2027 Slabvolt contributors
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

#include <stdio.h>
#include <stdint.h>

#include "driver/gpio.h"

#define BUTTON_GPIO GPIO_NUM_9
#define LED_GPIO GPIO_NUM_8

void app_main(void)
{
    gpio_config_t btn_cfg = {
        .pin_bit_mask = 1ULL << BUTTON_GPIO,
        .mode = GPIO_MODE_INPUT,
        .pull_up_en = GPIO_PULLUP_ENABLE,
        .pull_down_en = GPIO_PULLDOWN_DISABLE,
        .intr_type = GPIO_INTR_DISABLE,
    };
    ESP_ERROR_CHECK(gpio_config(&btn_cfg));

    gpio_config_t led_cfg = {
        .pin_bit_mask = 1ULL << LED_GPIO,
        .mode = GPIO_MODE_OUTPUT,
        .pull_up_en = GPIO_PULLUP_DISABLE,
        .pull_down_en = GPIO_PULLDOWN_DISABLE,
        .intr_type = GPIO_INTR_DISABLE,
    };
    ESP_ERROR_CHECK(gpio_config(&led_cfg));
    ESP_ERROR_CHECK(gpio_set_level(LED_GPIO, 0));

    puts("slabvolt idf button (polling)");
    fflush(stdout);

    int last = gpio_get_level(BUTTON_GPIO);
    uint32_t changes = 0;
    for (;;) {
        int level = gpio_get_level(BUTTON_GPIO);
        gpio_set_level(LED_GPIO, level == 0 ? 1 : 0);
        if (level != last) {
            last = level;
            changes++;
            printf("poll: %lu %s\n", (unsigned long)changes, level == 0 ? "low" : "high");
            fflush(stdout);
        }
    }
}
