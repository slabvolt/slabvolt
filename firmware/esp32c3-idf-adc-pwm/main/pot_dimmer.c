/*
 * Slabvolt test firmware: an unmodified ESP-IDF pot-to-LED dimmer.
 *
 * Reads the potentiometer wiper on GPIO2 (ADC1_CH2, 12 dB attenuation,
 * curve-fitting calibration) and drives an LED on GPIO8 with 1 kHz,
 * 10-bit LEDC PWM proportional to the wiper voltage (0 mV = off,
 * >= 2500 mV = full duty). Prints `adc: <mV> duty: <duty>` on UART0.
 *
 * Copyright (C) 2027 Slabvolt contributors
 * SPDX-License-Identifier: AGPL-3.0-or-later
 */

#include <stdio.h>
#include <stdint.h>

#include "driver/ledc.h"
#include "esp_adc/adc_cali.h"
#include "esp_adc/adc_cali_scheme.h"
#include "esp_adc/adc_oneshot.h"
#include "freertos/FreeRTOS.h"
#include "freertos/task.h"

#define POT_CHANNEL ADC_CHANNEL_2
#define LED_GPIO GPIO_NUM_8
#define FULL_MV 2500U
#define FULL_DUTY (1U << 10)

void app_main(void)
{
    puts("slabvolt idf pot dimmer");
    fflush(stdout);

    adc_oneshot_unit_handle_t adc_handle = NULL;
    adc_oneshot_unit_init_cfg_t unit_cfg = {
        .unit_id = ADC_UNIT_1,
        .ulp_mode = ADC_ULP_MODE_DISABLE,
    };
    ESP_ERROR_CHECK(adc_oneshot_new_unit(&unit_cfg, &adc_handle));

    adc_oneshot_chan_cfg_t chan_cfg = {
        .atten = ADC_ATTEN_DB_12,
        .bitwidth = ADC_BITWIDTH_12,
    };
    ESP_ERROR_CHECK(adc_oneshot_config_channel(adc_handle, POT_CHANNEL, &chan_cfg));

    adc_cali_handle_t cali_handle = NULL;
    adc_cali_curve_fitting_config_t cali_cfg = {
        .unit_id = ADC_UNIT_1,
        .chan = POT_CHANNEL,
        .atten = ADC_ATTEN_DB_12,
        .bitwidth = ADC_BITWIDTH_12,
    };
    bool has_cali = (adc_cali_create_scheme_curve_fitting(&cali_cfg, &cali_handle) == ESP_OK);

    ledc_timer_config_t timer_cfg = {
        .speed_mode = LEDC_LOW_SPEED_MODE,
        .duty_resolution = LEDC_TIMER_10_BIT,
        .timer_num = LEDC_TIMER_0,
        .freq_hz = 1000,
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

    for (;;) {
        int raw = 0;
        ESP_ERROR_CHECK(adc_oneshot_read(adc_handle, POT_CHANNEL, &raw));
        int mv_signed = 0;
        if (has_cali) {
            ESP_ERROR_CHECK(adc_cali_raw_to_voltage(cali_handle, raw, &mv_signed));
        } else {
            mv_signed = (raw * 2500) / 4095;
        }
        uint32_t mv = mv_signed > 0 ? (uint32_t)mv_signed : 0U;
        uint32_t clamped = mv > FULL_MV ? FULL_MV : mv;
        uint32_t duty = (clamped * FULL_DUTY) / FULL_MV;
        ESP_ERROR_CHECK(ledc_set_duty(LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0, duty));
        ESP_ERROR_CHECK(ledc_update_duty(LEDC_LOW_SPEED_MODE, LEDC_CHANNEL_0));
        printf("adc: %lu duty: %lu\n", (unsigned long)mv, (unsigned long)duty);
        fflush(stdout);
        vTaskDelay(pdMS_TO_TICKS(5));
    }
}
