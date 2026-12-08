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
| p4-function-ev-real (ESP32-P4-Function-EV-Board) | SDMMC slot 0, 4-bit, no card-detect | IO MUX: CLK 43, CMD 44, D0 39, D1 40, D2 41, D3 42; I/O supply from on-chip LDO channel 4 | esp-bsp `bsp/esp32_p4_function_ev_board` (`bsp_sdcard_sdmmc_mount`, `BSP_SD_*`). The C6 (esp-hosted) is on slot 1; `sdmmc_host_init` returns OK when the host is already up, and `sdmmc_host_deinit_slot` counts initialised slots and tears the host down only when the last one goes (ESP-IDF v5.5.5 `sdmmc_host.c`), so a failed or absent card does not take esp-hosted down. The mount also runs before Wi-Fi starts. |
| s3-real (Sunton ESP32-8048S070) | SPI2, 1-bit | CS 10, MOSI 11, SCK 12, MISO 13 | Blakadder template and ESP3D page for this board (two web sources that agree, not the schematic); **unverified on hardware**. Another 7" board (Waveshare ESP32-S3-Touch-LCD-7) shares MOSI/SCK/MISO but not CS. Not panel pins (`eb_board.c`), touch is I2C on 19/20. |
| s3-qemu-browser | none | | flash only; the QEMU job needs the `eb: store: flash cap` line |

There is no Guition JC1060P470 board directory; the S3-BOX-3 has no slot. A board without a slot passes `None` to `mount_store` and uses flash only.

## What CI covers, what it cannot

- Host tests: the layer (newest wins across boots, falls through on a failing tier, a full tier does not spill, class order, pins), `ThreadStore`, `FolderStore` eviction by class, and the choice and caps (`crates/embedded-browser-esp/src/store_plan.rs`: SD ok, no card, mount error, no slot).
- The S3 in QEMU (feature `store-fat`): the flash tier mounts and formats, and the run logs `eb: store: flash cap ...`.
- **Needs a board:** the real card (the 4-bit bus, the LDO, the Sunton pins), hot unplug of a mounted card (the layer treats failed reads and writes as misses and writes go to flash; **a pinned compiled-code entry that fails mid-page stops that page's scripts** as any failed body read does, j2-design section 21; a dead tier is skipped for 30 s after its first failure and probed again then; how long that first failing call takes on a real card is not measured), the SDMMC host shared with esp-hosted on the P4, and flash writes from the store thread on real silicon.

## Cost of one file per entry

FatFS finds a name by reading the directory from its start, one sector per read, with no cache. So `FolderStore` on SD reads the folder on every get and put, and its mount grows with the square of the file count: 330 000 sector reads at 1000 files. These are counts on ESP-IDF's FatFS, not timings on a board. Whether `lstat` works on ESP-IDF (the mount's per-file stat) is also open. The counts, the desktop's figures and the pack tier that would replace this layout are in [pack-store.md](pack-store.md) and ADR 0028 (Proposed).
