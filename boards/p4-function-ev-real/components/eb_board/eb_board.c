// The Function-EV's panel: 1024x600 EK79007 over two-lane MIPI-DSI, DPI video mode, RGB565,
// frame buffer in PSRAM. Timings of Espressif's esp_lcd_ek79007 example. Unverified (H1): the
// vendor init table (the esp_lcd_ek79007 component) is not sent, only sleep-out and display-on.
#include "driver/gpio.h"
#include "esp_check.h"
#include "esp_lcd_mipi_dsi.h"
#include "esp_lcd_panel_io.h"
#include "esp_lcd_panel_ops.h"
#include "esp_ldo_regulator.h"
#include "driver/sdmmc_host.h"
#include "esp_vfs_fat.h"
#include "freertos/FreeRTOS.h"
#include "sd_pwr_ctrl_by_on_chip_ldo.h"
#include "freertos/task.h"

static const char *TAG = "eb_board";

esp_err_t eb_board_panel_new(uint16_t width, uint16_t height, esp_lcd_panel_handle_t *out)
{
    // The DSI PHY's supply: LDO channel 3 at 2.5 V.
    esp_ldo_channel_handle_t ldo = NULL;
    esp_ldo_channel_config_t ldo_cfg = {.chan_id = 3, .voltage_mv = 2500};
    ESP_RETURN_ON_ERROR(esp_ldo_acquire_channel(&ldo_cfg, &ldo), TAG, "dsi phy ldo");

    esp_lcd_dsi_bus_handle_t bus = NULL;
    esp_lcd_dsi_bus_config_t bus_cfg = {
        .bus_id = 0,
        .num_data_lanes = 2,
        .phy_clk_src = MIPI_DSI_PHY_CLK_SRC_DEFAULT,
        .lane_bit_rate_mbps = 1000,
    };
    ESP_RETURN_ON_ERROR(esp_lcd_new_dsi_bus(&bus_cfg, &bus), TAG, "dsi bus");

    esp_lcd_panel_io_handle_t io = NULL;
    esp_lcd_dbi_io_config_t dbi_cfg = {.virtual_channel = 0, .lcd_cmd_bits = 8, .lcd_param_bits = 8};
    ESP_RETURN_ON_ERROR(esp_lcd_new_panel_io_dbi(bus, &dbi_cfg, &io), TAG, "dbi io");

    esp_lcd_dpi_panel_config_t dpi_cfg = {
        .virtual_channel = 0,
        .dpi_clk_src = MIPI_DSI_DPI_CLK_SRC_DEFAULT,
        .dpi_clock_freq_mhz = 52,
        .pixel_format = LCD_COLOR_PIXEL_FORMAT_RGB565,
        .num_fbs = 1,
        .video_timing = {
            .h_size = width,
            .v_size = height,
            .hsync_pulse_width = 10,
            .hsync_back_porch = 160,
            .hsync_front_porch = 160,
            .vsync_pulse_width = 1,
            .vsync_back_porch = 23,
            .vsync_front_porch = 12,
        },
    };
    ESP_RETURN_ON_ERROR(esp_lcd_new_panel_dpi(bus, &dpi_cfg, out), TAG, "dpi panel");

    // Panel reset on GPIO27, then sleep-out (0x11) and display-on (0x29).
    gpio_config_t rst = {.pin_bit_mask = 1ULL << 27, .mode = GPIO_MODE_OUTPUT};
    ESP_RETURN_ON_ERROR(gpio_config(&rst), TAG, "reset pin");
    gpio_set_level(27, 0);
    vTaskDelay(pdMS_TO_TICKS(10));
    gpio_set_level(27, 1);
    vTaskDelay(pdMS_TO_TICKS(120));
    ESP_RETURN_ON_ERROR(esp_lcd_panel_io_tx_param(io, 0x11, NULL, 0), TAG, "sleep out");
    vTaskDelay(pdMS_TO_TICKS(120));
    ESP_RETURN_ON_ERROR(esp_lcd_panel_io_tx_param(io, 0x29, NULL, 0), TAG, "display on");
    ESP_RETURN_ON_ERROR(esp_lcd_panel_init(*out), TAG, "dpi init");

    // Backlight on GPIO26.
    gpio_config_t bl = {.pin_bit_mask = 1ULL << 26, .mode = GPIO_MODE_OUTPUT};
    ESP_RETURN_ON_ERROR(gpio_config(&bl), TAG, "backlight");
    return gpio_set_level(26, 1);
}

// The microSD slot: SDMMC slot 0, 4-bit. Pins, LDO channel and defaults are Espressif's BSP for
// this board (esp-bsp, bsp/esp32_p4_function_ev_board: esp32_p4_function_ev_board.c
// `bsp_sdcard_sdmmc_mount`, header BSP_SD_*): slot 0 is IO MUX, so the pins are fixed and not
// set here: CLK GPIO43, CMD GPIO44, D0 GPIO39, D1 GPIO40, D2 GPIO41, D3 GPIO42; no card-detect
// or write-protect line. The card's I/O supply is the on-chip LDO channel 4. The C6 (esp-hosted)
// is on SDMMC slot 1, so the host is shared: esp_vfs_fat_sdmmc_mount leaves it initialised when
// it was. Unverified on hardware.
//
// Mounts the card's FAT at `base` and never formats it. Fills in the volume's size.
esp_err_t eb_board_sd_mount(const char *base, uint64_t *total, uint64_t *free_bytes)
{
    sd_pwr_ctrl_handle_t pwr = NULL;
    sd_pwr_ctrl_ldo_config_t ldo = {.ldo_chan_id = 4};
    ESP_RETURN_ON_ERROR(sd_pwr_ctrl_new_on_chip_ldo(&ldo, &pwr), TAG, "sd ldo");

    sdmmc_host_t host = SDMMC_HOST_DEFAULT();
    host.slot = SDMMC_HOST_SLOT_0;
    host.max_freq_khz = SDMMC_FREQ_HIGHSPEED;
    host.pwr_ctrl_handle = pwr;
    sdmmc_slot_config_t slot = SDMMC_SLOT_CONFIG_DEFAULT();
    slot.width = 4;
    slot.cd = SDMMC_SLOT_NO_CD;
    slot.wp = SDMMC_SLOT_NO_WP;
    esp_vfs_fat_mount_config_t mount = {
        .format_if_mount_failed = false,
        .max_files = 5,
        .allocation_unit_size = 0,
    };
    sdmmc_card_t *card = NULL;
    esp_err_t err = esp_vfs_fat_sdmmc_mount(base, &host, &slot, &mount, &card);
    if (err != ESP_OK) {
        sd_pwr_ctrl_del_on_chip_ldo(pwr);
        return err;
    }
    return esp_vfs_fat_info(base, total, free_bytes);
}
