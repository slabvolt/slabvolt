/*
 * Slabvolt test firmware: an unmodified ESP-IDF LEDC hardware fade.
 *
 * Drives an LED on GPIO8 with 5 kHz, 8-bit LEDC PWM and alternates
 * hardware-ramped fades from 0 to 255 and back to 0 over 100 ms using
 * `ledc_set_fade_time_and_start` with `LEDC_FADE_WAIT_DONE`. Each
 * completed fade prints `fade: <n> up` or `fade: <n> down` on UART0.
 *
 * Copyright (C) 2027 Slabvolt contributors
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

#include <stdio.h>
#include <stdint.h>

#include "driver/ledc.h"

#define LED_GPIO GPIO_NUM_8
#define FADE_MS 100

void app_main(void)
{
    puts("slabvolt idf led fade");
    fflush(stdout);

    ledc_timer_config_t timer_cfg = {
        .speed_mode = LEDC_LOW_SPEED_MODE,
        .duty_resolution = LEDC_TIMER_8_BIT,
        .timer_num = LEDC_TIMER_0,
        .freq_hz = 5000,
        .clk_cfg = LEDC_USE_APB_CLK,
    };
    ESP_ERROR_CHECK(ledc_timer_config(&timer_cfg));

    ledc_channel_config_t ledc_cfg = {
        .gpio_num = LED_GPIO,
        .speed_mode = LEDC_LOW_SPEED_MODE,
        .channel = LEDC_CHANNEL_0,
        .intr_type = LEDC_INTR_DISABLE,
        .timer_sel = LEDC_TIMER_0,
        .duty = 0,
        .hpoint = 0,
    };
    ESP_ERROR_CHECK(ledc_channel_config(&ledc_cfg));
    ESP_ERROR_CHECK(ledc_fade_func_install(0));

    uint32_t n = 0;
    for (;;) {
        ESP_ERROR_CHECK(ledc_set_fade_time_and_start(
            LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0, 255, FADE_MS, LEDC_FADE_WAIT_DONE));
        n++;
        printf("fade: %lu up\n", (unsigned long)n);
        fflush(stdout);

        ESP_ERROR_CHECK(ledc_set_fade_time_and_start(
            LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0, 0, FADE_MS, LEDC_FADE_WAIT_DONE));
        n++;
        printf("fade: %lu down\n", (unsigned long)n);
        fflush(stdout);
    }
}
