# The engine on the S3 in QEMU (node `plat-esp-adapters-s3-qemu`)

Date: 2026-11-29. Same toolchain and QEMU as docs/m0/emulation-results.md (`eb-s3` image: esp toolchain
1.95.0.0, ESP-IDF v5.5.5, esp-idf-svc 0.54.2, Espressif QEMU 9.2.2-20261109), software-atomics target and the
fearless_simd fork (ADR 0007).

## What runs

`boards/s3-qemu-browser` is the core crate (`Browser`, as on the host) plus the ESP adapters in
`crates/embedded-browser-esp`, on an ESP32-S3 with 8 MB octal PSRAM:

1. Starts QEMU's OpenCores Ethernet (`-nic user,model=open_eth`) and waits for DHCP.
2. Loads `http://10.0.2.2:8000/dashboard.html` (the container, through QEMU's user network) with `EspNet`. If
   `Browser::load_status()` is not `Loaded` afterwards, it loads `flash:///dashboard.html`, the copy of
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
- **`EspNet`** (passes on `etag`, `last-modified`, `cache-control`, `expires`, `date`, `vary`, `content-encoding`, `location` and every `set-cookie` to the core): the core `Net` over `esp_http_client` (driven through esp-idf-sys, with an event handler that collects every response header, repeated `Set-Cookie` included), HTTPS against the mbedTLS
  certificate bundle. `fetch` queues; worker threads (2, 24 KB stacks in PSRAM) do the blocking I/O; `poll`
  drains completions on the engine thread. Queues are `Mutex` + `Condvar`, not `std::sync::mpsc`, whose
  64-byte-aligned `CachePadded` would hit the Xtensa realignment bug. It does not follow redirects (the core does, `wire.rs`), enforces `max_bytes` while reading, and sends no `Accept-Encoding` (no gzip decoder yet).
  `file:` URLs are read like `FileNet`. HTTP and HTTPS verified in QEMU (HTTPS against a test CA in the bundle, [firmware-size.md](firmware-size.md)).
- **`touch`**: `TouchController` trait, `TouchTracker` (down/move/up from successive reads) and minimal FT6x36 and
  GT911 drivers over `embedded_hal::i2c::I2c`. **Unverified**: compile-checked only; QEMU has no I2C touch model.
- `spawn_psram` (thread with its stack in PSRAM) and `HeapReport` (internal and PSRAM use and peak).

## Results

**The engine renders the dashboard on the S3 in QEMU, and the screenshot is bit-identical to the host simulator**
(`embedded-browser-sim --headless testpages/dashboard.html --size 800x480`, ImageMagick AE 0 at fuzz 0), from flash
and over HTTP alike. That golden is therefore the host render, dithering included (main at ba8b77d).

| | flash run | http run |
|---|---|---|
| QEMU start to `READY` (wall clock) | 49 s | 50 s |
| Ethernet up (DHCP from QEMU's slirp) | 1.3 s | 1.2 s |
| HTTP load (measured with the earlier probe) | `ESP_ERR_HTTP_CONNECT` (no server, as intended), then the flash copy | 200, 8674 bytes, same as the flash copy |
| `load` to idle (parse, style, layout) | 6.1 s | 4.5 s |
| first `render` (15 bands, one 800x480 rect, through the bounce buffer) | 15.6 s | 20.7 s |

Times are emulator wall clock on a busy Windows host (Docker Desktop) and vary run to run. On the GitHub runner
(CI, same image) the same firmware takes 0.33-0.37 s to load and 1.76 s to render, about 10x less, which shows how
much the host load dominates. Neither says anything about the device. There is no instruction count: the S3's `-icount` mode hangs after the bootloader (emulation-results.md).

Heap (`HeapReport`; internal totals include the 96 KB `SPIRAM_MALLOC_RESERVE_INTERNAL` pool, see
esp-build-results.md):

| | internal used / peak of 479 KB | PSRAM used / peak of 8192 KB |
|---|---|---|
| boot (after IDF, before Ethernet) | 129 / 225 KB | 4 KB |
| after load | 183 / 278 KB | 1305 / 1313 KB |
| after render | 183 / 278 KB | **2528 / 2528 KB** |

The PSRAM peak, 2.5 MB, includes the engine heap, the strip cache (screen plus 64 rows above and below in 32-row
bands: at most 1.0 MB), the raster scratch, the 512 KB engine stack and the HTTP workers' stacks. It is within the S3
tier's 4 MB engine budget (the host heap-cap gate measures the dashboard at about 2.4 MB at 1024x600).

App image 7,508,416 bytes (7.16 MiB; 7.06 MiB before the BlobStore merge), 51 % of the 14 MB factory partition, under the 8 MiB budget
(`budget.toml`, `[s3-qemu-browser]`, checked in CI). That is the full Noto fonts, all three image codecs, lwIP,
Ethernet, esp_http_client, mbedTLS and the certificate bundle; Wi-Fi is not linked (QEMU has none), so the image as it would
ship is larger ([firmware-size.md](firmware-size.md): `s3-real`, over 8 MiB). The realign
scan finds 0 functions, so std's `CachePadded` and the rest of the new code are clear of the Xtensa bug.

### Internal RAM: malloc threshold 0

The first working build used the P4 board's `SPIRAM_MALLOC_ALWAYSINTERNAL=256`. It rendered, but internal RAM was
at 472 of 479 KB after the render, and when the engine thread then returned, a `pthread_mutex_init` failed (a panic
inside a panic); that is consistent with FreeRTOS objects, which are always internal, no longer fitting. With
threshold 0 every malloc tries PSRAM first, and internal use after render dropped from 468 KB to 183 KB; the render
got no slower in QEMU (QEMU does not model PSRAM latency, so H2 has to time it). The same build also stopped tearing
the browser down (the engine thread keeps ticking after `READY`, as a device would), so dropping `Browser` and
`EspNet` is no longer exercised. The P4 board keeps 256.

The heap lines are printed right after the first render, before the post-`READY` ticks fill the strip margin
(64 rows above and below, at most another 0.2 MB of PSRAM).

### OpenCores Ethernet

`emulation-results.md` listed open_eth only as a capability. It works: `CONFIG_ETH_USE_OPENETH`,
`EthDriver::new_openeth` and `-nic user,model=open_eth` give a DHCP lease (10.0.2.15) in about 1.3 s, and the guest
reaches the container's loopback at 10.0.2.2. IDF logs harmless `esp_eth` errors at start (`remove mac address from
filter not supported`). HTTPS runs too, against a per-run test CA added to the bundle of a test image
([firmware-size.md](firmware-size.md)).

### Not verified

- POST bodies, redirects and `TooLarge` through `EspNet` (code paths written, only a 200 GET ran).
- Touch drivers (no I2C touch model in QEMU).
- `EspLcdPanel` on real RGB, DSI, SPI or I80 panels; SPI/I80 need a transfer-done wait first.
- Real-hardware timing and the S32C1I-on-PSRAM behaviour (H2).

## Rerun

```sh
scripts/qemu-s3-browser.sh                  # build, scan, both runs, compare
scripts/qemu-s3-browser.sh --update-golden  # rewrite the golden from the flash run
MODES=flash scripts/qemu-s3-browser.sh      # one run only
```
