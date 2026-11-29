# The engine on the S3 in QEMU (node `plat-esp-adapters-s3-qemu`)

Date: 2026-11-29. Same toolchain and QEMU as docs/m0/emulation-results.md (`eb-s3` image: esp toolchain
1.95.0.0, ESP-IDF v5.5.5, esp-idf-svc 0.54.2, Espressif QEMU 9.2.2-20261109), software-atomics target and the
fearless_simd fork (ADR 0007).

## What runs

`boards/s3-qemu-browser` is the core crate (`Browser`, as on the host) plus the ESP adapters in
`crates/embedded-browser-esp`, on an ESP32-S3 with 8 MB octal PSRAM:

1. Starts QEMU's OpenCores Ethernet (`-nic user,model=open_eth`) and waits for DHCP.
2. Probes `http://10.0.2.2:8000/dashboard.html` (the container, through QEMU's user network) with `EspNet`. If it
   answers 200, the browser loads that URL; otherwise it loads `flash:///dashboard.html`, the copy of
   `testpages/dashboard.html` built into the image.
3. The engine thread (512 KB stack in PSRAM) loads, ticks until idle and renders once into an `EspLcdPanel` over
   QEMU's virtual RGB panel at 800x480 (the S3 7" size). Serial prints load and render times and the heap peaks.
4. `scripts/qemu-s3-browser.sh` builds it, scans the ELF for stack realignment, boots it twice (no HTTP server,
   then with `python3 -m http.server` serving `testpages/`), and compares both screendumps with
   `boards/s3-qemu-browser/golden/dashboard-800x480.png` (ImageMagick `compare -fuzz 2%`, at most 0.1 % of pixels).

S3 tier settings (`src/main.rs`): bands of 32 rows, `strip_margin` 64, limits well under the P4 defaults
(document 512 KB, subresources 256 KB, images 256 KB and 800x480 px, 32 subresources, 5000 nodes).

## Adapters (`crates/embedded-browser-esp`)

- **`EspLcdPanel`**: `DrawTarget<Color = Rgb565>` over any `esp_lcd_panel_handle_t`, so `Browser::render` sends
  each damaged band straight to the panel; no full framebuffer. Bands live in PSRAM, which panel DMA often cannot
  read (QEMU's cannot, quirk 3), so rows go through a bounce buffer in internal DMA RAM (16 rows, 25 KB at 800 px),
  one `esp_lcd_panel_draw_bitmap` per chunk. `swap_bytes` for big-endian SPI controllers. Verified on QEMU's panel
  only. RGB and DSI panels copy synchronously in `draw_bitmap`; SPI and I80 IO queue the transfer and need a wait
  on `on_color_trans_done` before the buffer is reused (not done).
- **`EspNet`**: the core `Net` over `esp_http_client` (esp-idf-svc `EspHttpConnection`), HTTPS against the mbedTLS
  certificate bundle. `fetch` queues; worker threads (2, 24 KB stacks in PSRAM) do the blocking I/O; `poll`
  drains completions on the engine thread. Queues are `Mutex` + `Condvar`, not `std::sync::mpsc`, whose
  64-byte-aligned `CachePadded` would hit the Xtensa realignment bug. It follows redirects itself (so `Response::url`
  is the final URL), enforces `max_bytes` while reading, and sends no `Accept-Encoding` (no gzip decoder yet).
  `file:` URLs are read like `FileNet`. HTTP verified in QEMU; HTTPS compiles and links but is untested.
- **`touch`**: `TouchController` trait, `TouchTracker` (down/move/up from successive reads) and minimal FT6x36 and
  GT911 drivers over `embedded_hal::i2c::I2c`. **Unverified**: compile-checked only; QEMU has no I2C touch model.
- `spawn_psram` (thread with its stack in PSRAM) and `HeapReport` (internal and PSRAM use and peak).

## Results

RESULTS

## Rerun

```sh
scripts/qemu-s3-browser.sh                  # build, scan, both runs, compare
scripts/qemu-s3-browser.sh --update-golden  # rewrite the golden from the flash run
MODES=flash scripts/qemu-s3-browser.sh      # one run only
```
