// The panel of an ESP32-S3 7" board: 800x480, 16-bit parallel RGB565, frame buffer in PSRAM.
// Pins and timings of the Sunton ESP32-8048S070. Unverified: compile-only, no board on hand.
#include "driver/gpio.h"
#include "esp_check.h"
#include "esp_lcd_panel_ops.h"
#include "esp_lcd_panel_rgb.h"
#include "driver/sdspi_host.h"
#include "driver/spi_common.h"
#include "esp_vfs_fat.h"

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

// The microSD slot of the Sunton ESP32-8048S070 (not in esp-bsp). Pins from the Blakadder
// template (templates.blakadder.com/sunton_ESP32-8048S070.html) and the ESP3D page for this
// board (esp3d.io/esp3d-tft/version_1x/hardware/esp32-s3/sunton-70-8048/), two web sources
// that agree, not the schematic: wired for SPI, not SDMMC, so 1-bit: CS GPIO10, MOSI GPIO11,
// SCK GPIO12, MISO GPIO13 on SPI2 (another 7" board, the Waveshare ESP32-S3-Touch-LCD-7, has
// the same three but its CS is behind an I/O expander). None of them is a panel pin (above), the touch's I2C is on 19/20 and the
// backlight is GPIO2. Unverified, as the rest of this file: compile-only, no board on hand.
//
// Mounts the card's FAT at `base` and never formats it. Fills in the volume's size.
esp_err_t eb_board_sd_mount(const char *base, uint64_t *total, uint64_t *free_bytes)
{
    spi_bus_config_t bus = {
        .mosi_io_num = 11,
        .miso_io_num = 13,
        .sclk_io_num = 12,
        .quadwp_io_num = -1,
        .quadhd_io_num = -1,
        .max_transfer_sz = 4096,
    };
    ESP_RETURN_ON_ERROR(spi_bus_initialize(SPI2_HOST, &bus, SPI_DMA_CH_AUTO), TAG, "sd spi bus");

    sdmmc_host_t host = SDSPI_HOST_DEFAULT();
    host.slot = SPI2_HOST;
    sdspi_device_config_t slot = SDSPI_DEVICE_CONFIG_DEFAULT();
    slot.gpio_cs = 10;
    slot.host_id = SPI2_HOST;
    esp_vfs_fat_mount_config_t mount = {
        .format_if_mount_failed = false,
        .max_files = 5,
        .allocation_unit_size = 0,
    };
    sdmmc_card_t *card = NULL;
    esp_err_t err = esp_vfs_fat_sdspi_mount(base, &host, &slot, &mount, &card);
    if (err != ESP_OK) {
        spi_bus_free(SPI2_HOST);
        return err;
    }
    return esp_vfs_fat_info(base, total, free_bytes);
}
