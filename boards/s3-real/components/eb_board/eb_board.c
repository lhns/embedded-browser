// The panel of an ESP32-S3 7" board: 800x480, 16-bit parallel RGB565, frame buffer in PSRAM.
// Pins and timings of the Sunton ESP32-8048S070. Unverified: compile-only, no board on hand.
#include "driver/gpio.h"
#include "esp_check.h"
#include "esp_lcd_panel_ops.h"
#include "esp_lcd_panel_rgb.h"

static const char *TAG = "eb_board";

esp_err_t eb_board_panel_new(uint16_t width, uint16_t height, esp_lcd_panel_handle_t *out)
{
    esp_lcd_rgb_panel_config_t cfg = {
        .clk_src = LCD_CLK_SRC_DEFAULT,
        .timings = {
            .pclk_hz = 16 * 1000 * 1000,
            .h_res = width,
            .v_res = height,
            .hsync_pulse_width = 30,
            .hsync_back_porch = 16,
            .hsync_front_porch = 210,
            .vsync_pulse_width = 13,
            .vsync_back_porch = 10,
            .vsync_front_porch = 22,
            .flags.pclk_active_neg = 1,
        },
        .data_width = 16,
        .bits_per_pixel = 16,
        .num_fbs = 1,
        .hsync_gpio_num = 39,
        .vsync_gpio_num = 40,
        .de_gpio_num = 41,
        .pclk_gpio_num = 42,
        .disp_gpio_num = -1,
        // B0-B4, G0-G5, R0-R4.
        .data_gpio_nums = {15, 7, 6, 5, 4, 9, 46, 3, 8, 16, 1, 14, 21, 47, 48, 45},
        .flags.fb_in_psram = 1,
    };
    ESP_RETURN_ON_ERROR(esp_lcd_new_rgb_panel(&cfg, out), TAG, "rgb panel");
    ESP_RETURN_ON_ERROR(esp_lcd_panel_reset(*out), TAG, "reset");
    ESP_RETURN_ON_ERROR(esp_lcd_panel_init(*out), TAG, "init");
    // Backlight on GPIO2.
    gpio_config_t bl = {.pin_bit_mask = 1ULL << 2, .mode = GPIO_MODE_OUTPUT};
    ESP_RETURN_ON_ERROR(gpio_config(&bl), TAG, "backlight");
    return gpio_set_level(2, 1);
}
