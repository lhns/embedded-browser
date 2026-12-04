# Storage on the boards

The browser's one `BlobStore` is a `TieredStore` (ADR 0024, `crates/embedded-browser/src/tiered_store.rs`) over, in order, the SD card (if a card mounts) and the `storage` flash partition. The sim uses the same layer over one folder. Compiled code, the HTTP cache, cookies, `localStorage` and IndexedDB all go through it, each with a class (`Cache` < `Code` < `Data`) that decides what a full store evicts first.

## Flash

- The 16 MB boards: `nvs` 24 KB, `phy_init` 4 KB, `factory` 0xC00000 (12 MiB, the size gate's budget) at 0x10000, `storage` 0x3F0000 (3.94 MiB) at 0xC10000, `data, fat`. Formatted at the first boot when empty; wear-levelled; cap 7/8 of the FAT's size (the cap counts file sizes, FAT allocates 4 KB clusters).
- `CONFIG_FATFS_LFN_HEAP=y` and `CONFIG_FATFS_MAX_LFN=64` in the board's `sdkconfig.defaults`: keys are up to 37 characters, and without long names every one fails to open, silently.
- **Flash is written from a thread of its own** (`ThreadStore`, internal-RAM stack): ESP-IDF aborts a flash write from the engine thread's PSRAM stack. Mounting also runs on the main task.

## SD card

`eb_board_sd_mount` in each real board's `components/eb_board/eb_board.c`; the SDMMC and LDO setup are macros and headers the Rust bindings lack. A card with data is never formatted; the store is the folder `eb`; the cap is half of the card's free space plus what the store already holds, at most 256 MB. No card or a mount error: flash alone (`eb: store: sd: ...` in the log). A card put in later is used at the next boot.

| Board | Slot | Pins | Source |
|---|---|---|---|
| p4-function-ev-real (ESP32-P4-Function-EV-Board) | SDMMC slot 0, 4-bit, no card-detect | IO MUX: CLK 43, CMD 44, D0 39, D1 40, D2 41, D3 42; I/O supply from on-chip LDO channel 4 | esp-bsp `bsp/esp32_p4_function_ev_board` (`bsp_sdcard_sdmmc_mount`, `BSP_SD_*`). The C6 (esp-hosted) is on slot 1; `sdmmc_host_init` returns OK when the host is up, and a failed mount deinits only its own slot (ESP-IDF v5.5.5 `vfs_fat_sdmmc.c`, `sdmmc_host.c`). |
| s3-real (Sunton ESP32-8048S070) | SPI2, 1-bit | CS 10, MOSI 11, SCK 12, MISO 13 | the board's schematic and community pin lists; **unverified**. Not panel pins (`eb_board.c`), touch is I2C on 19/20. |
| s3-qemu-browser | none | | flash only; the QEMU job needs the `eb: store: flash cap` line |

There is no Guition JC1060P470 board directory; the S3-BOX-3 has no slot. A board without a slot passes `None` to `mount_store` and uses flash only.

## What CI covers, what it cannot

- Host tests: the layer (newest wins across boots, falls through on a failing tier, a full tier does not spill, class order, pins), `ThreadStore`, `FolderStore` eviction by class, and the choice and caps (`crates/embedded-browser-esp/src/store_plan.rs`: SD ok, no card, mount error, no slot).
- The S3 in QEMU (feature `store-fat`): the flash tier mounts and formats, and the run logs `eb: store: flash cap ...`.
- **Needs a board:** the real card (the 4-bit bus, the LDO, the Sunton pins), hot unplug of a mounted card (the layer treats failures as misses; FAT may log errors), the SDMMC host shared with esp-hosted on the P4, and flash writes from the store thread on real silicon.
