# Firmware as it would ship: size, attribution, HTTPS

Date: 2026-12-02. Toolchains, ESP-IDF v5.5.5 and QEMU as in [s3-qemu-browser.md](s3-qemu-browser.md).

## Why

The gated images did not measure what would ship. The P4 images (`p4-function-ev`, `-js`) are the M0
hello firmware without the core. The S3 images (`s3-qemu-browser`, `-js`) use QEMU's Ethernet, so Wi-Fi
is not linked. HTTPS had never run.

## The images as they would ship (compile-only)

`boards/s3-real` and `boards/p4-function-ev-real` share their device loop (`boards/shared-real/app.rs`):
- Wi-Fi from credentials in NVS. The S3 uses its own radio. The P4 uses `espressif/esp_wifi_remote`,
  which pulls in esp-hosted to reach the C6 over SDIO.
- The engine with the QuickJS script host, `EspNet` (HTTP and HTTPS against the full certificate
  bundle), the board's panel and GT911 touch.
- The panels are created in C (`components/eb_board`): the S3 7" 16-bit RGB panel (Sunton
  ESP32-8048S070 pins), and the P4 Function-EV's MIPI-DSI DPI panel (EK79007 timings; the vendor init
  table is not sent).

Nothing on the device path depends on a compile-time constant: credentials and the start page are
read at run time, so LTO keeps the code. CI checks this. `scripts/map-attribution.py --require` fails
the build if Wi-Fi (S3), esp-hosted (P4), mbedTLS, the bundle, lwIP or the LCD driver links nothing.
**No board has run these images**: pins, panel init and Wi-Fi are unverified until H1/H2.

| image (`budget.toml`) | bytes | MiB | against the old 8 MiB | headroom under 12 MiB |
|---|---|---|---|---|
| `p4-function-ev-real` | 8,583,488 | 8.19 | -194,880 (over) | +3,999,424 |
| `s3-real` | 8,651,856 | 8.25 | -263,248 (over) | +3,931,056 |
| `s3-qemu-browser-js` (the old S3 figure) | 8,242,768 | 7.86 | +145,840 | +4,340,144 |
| `s3-qemu-browser` | 7,452,064 | 7.11 | +936,544 | +5,130,848 |

**Both shipping images were over the 8 MiB target.** The owner set the budget to 12 MiB for every
image on both boards (2026-12-03): the factory slot is 12 MiB (owner decision 2026-12-04: it was 14 MiB; the rest of the 16 MB flash is the `storage` FAT partition, 3.9 MiB, ADR 0024) and there is no OTA. Sizes are with the `EspNet` streams (EventSource, WebSocket; #79), which added about
66 KB to each real image (CI run 46908095589; the attribution below is from the same run).

## Web features on the P4 (2026-12-04)

`js-modules` (ES modules, dynamic import), `js-web-components` (custom elements, ElementInternals,
DOM traversal) and `js-shadow-dom` (real Shadow DOM, ADR 0020) are on in `p4-function-ev-real` and in
the `js` feature of `p4-function-ev`. Real P4 image, from CI on the same base (bytes):

| step | image | delta |
|---|---|---|
| before (main 75f225a) | 9,032,512 | |
| + js-modules | 9,072,720 | +40,208 |
| + js-web-components | 9,183,696 | +110,976 |
| + js-shadow-dom | 9,300,336 | +116,640 |
| total | 9,300,336 (8.87 MiB) | +267,824; 3,282,576 under 12 MiB |

`p4-function-ev-js` goes from 7,392,160 to 7,483,472 (+91,312; only Shadow DOM in the core shows
there, the other two are unused by the measurement suite). The S3 is unchanged and has not been
measured with them.

## Attribution

From the linker map (KB = 1024 bytes, in the image). Merged string sections are counted once.
"Rust" is one LTO object: the engine, Stylo, fonts, std and esp-idf-svc. `scripts/size-attribution.py`
splits it by crate.

| group | s3-qemu-browser-js | s3-real | p4-function-ev-real |
|---|---|---|---|
| Rust (LTO object) | 7121 | 7180 | 7026 |
| QuickJS-ng (C) | 364 | 365 | 521 |
| Wi-Fi (esp_wifi, net80211, pp, wpa_supplicant, phy) | **0, not linked** | 294 (24 of it IRAM) | 0 |
| esp-hosted + esp_wifi_remote + SDIO host | 0 | 0 | 166 |
| mbedTLS (mbedtls, mbedx509, mbedcrypto) | 104 | 104 | 125 |
| certificate bundle (full, `x509_crt_bundle`) | **67, linked** | 67 | 67 |
| esp-tls, esp_http_client, tcp_transport | 27 | 29 | 32 |
| lwIP (its `dns.c`, mDNS queries included: 4) | 81 | 81 | 96 |
| Ethernet (open_eth) | 15 | 0 | 0 |
| LCD (esp_lcd, board panel) | 1 | 11 | 9 |
| ESP-IDF other, newlib, libgcc | 236 | 280 | 324 |

So the old S3 figure already contained mbedTLS and the bundle (about 200 KB with esp-tls and the HTTP
client), but not Wi-Fi. Wi-Fi costs about 294 KB, and the real panel, NVS, I2C and Wi-Fi glue add a
little more. The P4's Wi-Fi through esp-hosted costs 166 KB.

**`.local` names** resolve through lwIP's mDNS queries: with `CONFIG_LWIP_DNS_SUPPORT_MDNS_QUERIES=y`
(set in the real images; it is also ESP-IDF's default), `getaddrinfo`, and with it `esp_http_client`,
sends a name ending in `.local` to 224.0.0.251:5353. No mDNS component is linked (it would add a
responder and service browsing, which the browser does not need). The cost is at most `dns.c` as a
whole, 4 KB. The `.local` name has been exercised through `EspNet` directly (below), not yet
through a page load in the core.

Plain `http:` and `ws:` to the LAN: the core has no HTTPS-only policy, and `EspNet` has streams
(EventSource, WebSocket; #79). Private Network Access (#83, docs/api.md) blocks only requests from a
public page to a private host. The embedder's own load of `http://homeassistant.local:8123/` or of a
private IP has no initiator, so it is allowed. A page on a private host (`.local`, a single label, or
an RFC 1918 address) may then fetch and open `ws:` to the LAN. A Home Assistant reached by a public
name that resolves to the LAN counts as public; use its `.local` name or address.

## HTTPS in QEMU (S3)

`scripts/qemu-s3-browser.sh` mode `https`, the last step of the CI job `qemu-s3`:
- `scripts/tls-test-certs.sh` makes a throwaway CA and a server certificate for each run (IP SAN
  10.0.2.2, DNS SAN eb-test.local); nothing is committed.
- The test image (feature `https-test`, ungated) adds the CA to the certificate bundle through
  `CONFIG_MBEDTLS_CUSTOM_CERTIFICATE_BUNDLE` (`sdkconfig.defaults.tls-test`). `EspNet` is unchanged
  and verifies through `crt_bundle_attach`, as for a public server; serial shows
  `esp-x509-crt-bundle: Certificate validated`.
- `scripts/qemu-tls-servers.py` serves `testpages/` over HTTPS on 8443 and answers mDNS queries for
  eb-test.local.

Result: **the dashboard loads over HTTPS through EspNet and matches the golden (0 differing pixels).
`https://eb-test.local:8443/` resolves through mDNS and loads as well.** QEMU's user network passes the
guest's multicast query to the container, and the responder's unicast answer comes back.

The gated S3 images are built without the test CA: in that run, only the https build's sdkconfig
has `CONFIG_MBEDTLS_CUSTOM_CERTIFICATE_BUNDLE`. They share a target dir with it, so this depends on
the https build running last (it does, in `qemu-s3`).

The heap during one fetch is measured with ESP-IDF's local minimum-free monitor, which resets the
low-water mark to the fetch's start. These are peaks above the use before the fetch:

| fetch (8674 bytes) | time | internal RAM peak | PSRAM peak |
|---|---|---|---|
| `http://10.0.2.2:8000/` (baseline, first fetch) | 64-67 ms | +0.3-0.4 KB | +21.5 KB |
| `https://10.0.2.2:8443/` | 391-411 ms | +2.3 KB | +32.3-34.0 KB |
| `https://eb-test.local:8443/` | 311-353 ms | +1.7 KB | +33.8-34.0 KB |

Four CI runs. Internal RAM free before the fetches: 297 KB (`MALLOC_CAP_INTERNAL`, which includes the 96 KB
reserve). mbedTLS allocates in PSRAM (`MBEDTLS_EXTERNAL_MEM_ALLOC`, dynamic buffers), so a TLS
connection costs about 34 KB of PSRAM and 2 KB of internal RAM. The first fetch also makes one-time
allocations, so the HTTP/HTTPS difference is not exactly the cost of TLS. These figures are over
Ethernet in QEMU: internal RAM with Wi-Fi running (its buffers) is not measured, and timings are
emulator wall clock.

## HTTPS in QEMU (P4)

QEMU's `esp32p4` machine takes `-nic user,model=open_eth` (the probe in `cross-p4` lists `open_eth`),
and ESP-IDF's openeth driver has no target restriction. So `boards/p4-qemu-browser` runs the same test
(`scripts/qemu-p4-browser.sh`, CI job `real-p4`). It renders into a frame buffer, because QEMU's P4 has
no panel model, and checks that the frame is not blank. Result: **the dashboard loads over HTTPS and
renders (1024x600, 188 distinct colours sampled); eb-test.local resolves through mDNS.**

| fetch (8674 bytes) | time | internal RAM peak | PSRAM peak |
|---|---|---|---|
| `http://10.0.2.2:8000/` (baseline) | 34-46 ms | +0.4-0.5 KB | +21.3-21.5 KB |
| `https://10.0.2.2:8443/` | 254-309 ms | +17.1 KB | +33.9 KB |
| `https://eb-test.local:8443/` | 217-240 ms | +16.5 KB | +30.8-33.8 KB |

Internal RAM free before: 510 KB. The P4's handshake takes about 17 KB of internal RAM, against 2 KB
on the S3, the same to the byte in every run; the cause is not yet known. One possibility is that the emulator image adds PSRAM by hand
(`heap_caps_add_region`), so allocations that ask for PSRAM-capable or DMA memory fall back to
internal RAM differently than on hardware. The heap report's PSRAM peak (32768 of 32768 KB) is
meaningless for that region: its low-water mark is not tracked.

## P4 PSRAM free at boot (estimate)

QEMU does not settle this. Its esp32p4 fails the PSRAM probe, and the test image adds the 32 MB window by
hand, so its heap figures say nothing about the chip. What follows is an estimate from the linker map
and the sdkconfig of `p4-function-ev-real`, with QEMU measurements where they apply (MiB):

| item | MiB | source |
|---|---|---|
| PSRAM on the Function-EV | 32.00 | |
| static data in PSRAM (`.ext_ram.bss`, XIP from PSRAM) | 0 | map: no ext-RAM sections; sdkconfig: no `SPIRAM_XIP_FROM_PSRAM` or `SPIRAM_ALLOW_BSS_SEG_EXTERNAL_MEMORY` |
| DPI frame buffer, 1024x600 RGB565, `num_fbs = 1` | -1.17 | `components/eb_board` (two buffers: -2.34) |
| engine thread stack | -0.75 | `ENGINE_STACK`, `spawn_psram` |
| EspNet: 2 worker stacks of 24 KB, 2 stream stacks of 32 KB | -0.11 | `EspNetConfig::default()` |
| TLS, about 34 KB per connection, up to 4 | -0.13 | measured above |
| lwIP pbufs and esp-hosted queues placed in PSRAM (`SPIRAM_TRY_ALLOCATE_WIFI_LWIP`) | about -0.2 | estimate; esp-hosted's SDIO buffers are internal DMA RAM |
| **free for engine heap, strip cache and JS** | **about 29.6** (28.5 with two frame buffers) | |

ESP-IDF's own tasks and Wi-Fi state live in internal RAM, so they take nothing from this figure. The
real image keeps `SPIRAM_MALLOC_ALWAYSINTERNAL=256` (as `boards/p4-function-ev`), so allocations under
256 bytes go to internal RAM. That puts the pressure on internal RAM, not PSRAM (roadmap
`plat-p4-malloc-threshold`).

Compared with the plan in docs/m1/heap.md: it keeps 2.4 MiB for frame buffers, 3 MiB for network, JS
and IDF reserves, and then 25-30 % for fragmentation, to arrive at 18 MiB. The measured parts above
leave about 29.6 MiB before any fragmentation margin. So the 18 MiB cap is the plan's fragmentation
policy, not a limit of the chip. An allocation ceiling of roughly 22-24 MiB for engine, strips and JS
would keep a 20-25 % margin. Only H1 can measure the real ceiling: a boot log line with
`heap_caps_get_free_size(MALLOC_CAP_SPIRAM)` after Wi-Fi, the panel and EspNet are up.

## P4 page budget

By owner decision of 2026-12-08 this replaces the estimate above as the P4's budget (the 22–24 MiB ceiling there assumed a 20–25 % fragmentation margin; the 29.39 here differs from 29.6 by the 1 MB large-sites stack and the measured EspNet). Since then the P4 boards (`p4-function-ev-real`, `p4-qemu-browser`) set `Limits::page_heap` to 26 MiB and `Config::strip_margin` to 0 (`boards/shared-real/p4_budget.rs`); before, they took the core's default 9 MB, on which Home Assistant does not load. The S3 boards and the core's defaults are unchanged. MiB:

| item | MiB | source |
|---|---|---|
| PSRAM on the Function-EV | 32.00 | |
| DPI frame buffer, one buffer | −1.17 | above; not in QEMU |
| engine thread stack (1 MB, large-sites preset), EspNet's threads | −1.11 | QEMU `eb: heap after tls`: PSRAM +820 KB over boot with the 768 KB stack and no stream open; +0.25 for the larger stack, +0.06 for two stream threads (spawned per stream) |
| TLS, up to 4 connections | −0.13 | QEMU: +33.1 to 34.6 KB PSRAM peak per HTTPS fetch, freed after |
| lwIP pbufs and esp-hosted queues in PSRAM | −0.20 | estimate; QEMU uses OpenCores Ethernet, no esp-hosted |
| **free for the engine** | **29.39** | |
| strip cache, screen only (`strip_margin` 0) | −1.25 | `Config::strip_cache_bytes` (3.63 at the default 600 rows) |
| on-screen keyboard while shown | −0.47 | 1024x240 RGB565 and a row |
| engine's fixed part outside `page_heap` | −0.50 | 0.40 measured on wasm32 (docs/js/budget-gap.md); `DOC_FIXED` takes 512 KB (ADR 0030) |
| **left for `page_heap`** | **27.17** | |
| margin | −1.17 | TLSF's per-block cost and part of its holes |
| **`page_heap`** | **26.00** | |

- **Home Assistant at 26:** its floors are 24 / 24.5 at 125 / 500 entities; at 26 its device peak is 24.09 / 25.05 MB, strips and fixed part included, and a tap reads 153 / 338 bodies again (docs/js/lazy-functions.md, "When bodies are evicted"). With the P4's other limits below in place of the yardstick's (2 MB, 2 MB, 2 000), the same runs give the same nodes, reads and peaks, refused 0, problems 0.
- **The other limits** (`p4_budget.rs`), derived from the budget rather than from Home Assistant:
  - `script_bytes` 1 MiB: compiling a module peaks at 10.4 to 11.3 times its source in the JS heap (Home Assistant's 618 and 450 KB modules, lazy, 64-bit count), about 13 times with the response and the source string, so one script at the cap compiles within half of 26 MiB. The core's 512 KB refuses Home Assistant's `app.js` (618 KB).
  - `subresource_bytes` 512 KiB (the core's): a stylesheet costs 6 to 16 times its bytes (1.1 to 1.3 KB a rule at 80 to 180 B a rule, docs/m1/heap.md), so a sheet at the cap takes up to about a third of the budget.
  - `subresources` 384: the core's 128 for 9 MB, scaled by 26 / 9. They count `<script src>`, stylesheets, images and fonts, not imported modules (Home Assistant's 134 modules do not count).
  - `js_heap` stays 1.5 MB: it reserves room before scripts start and caps classic and entry-module sources, not imported ones.
- **Strip margin 0 is the owner's decision (2026-12-08):** kept until a real board shows scrolling that judders; then raise it and lower `page_heap` as below.
- **A strip margin above 0** costs its bands out of the same PSRAM: 200 rows above and below make the cache 33 bands of 64 KiB, 2.06 MiB (+0.81), which leaves 26.36 for `page_heap` and the margin, so `page_heap` would go to 25 MiB to keep the margin (Home Assistant at 500 entities then reads 665 bodies a tap instead of 338); 100 rows: 1.63 MiB (+0.38), `page_heap` 25.5; the default 600: 3.63 MiB (+2.38), `page_heap` 23.5, under Home Assistant's floors.
- **The margin is not a fragmentation guarantee for any page.** On Home Assistant TLSF's per-block cost is 0.3–0.4 MB and its holes put the address-space high-water about 1.1 MB above the TLSF peak (docs/js/ha-fit.md), about 1.5 in all: more than the 1.17 margin. Home Assistant fits because its bytes at 26 peak at 24.1 / 25.1 MB with the per-block cost, under the budget; a page whose bytes filled all 26 MB could overshoot by about 0.3. The measured check (ADR 0030) holds the bytes, not the holes.
- **QEMU** (CI `real-p4`, `p4-qemu-browser`): internal RAM 79 KB used of 588 after the TLS fetches; the dashboard loads and renders with the new budget.
- **Not measured** until a board runs the real image (H1, roadmap `plat-p4-psram-ceiling`): esp-hosted's PSRAM, the frame buffer, the real PSRAM probe. If a board shows less free PSRAM, lower `PAGE_HEAP` by the difference.

## WebP decoder (2026-12-08)

`image-webp` 0.2.5 in the core (ADR 0029), on every board. CI, against main `a6436bf` (bytes):

| image | main | with WebP | delta |
|---|---|---|---|
| `p4-function-ev-real` | 9,522,624 | 9,621,504 | +98,880 (96.6 KiB) |
| `s3-real` | 8,927,072 | 9,035,856 | +108,784 (106.2 KiB) |
| `s3-qemu-browser` | 7,504,720 | 7,614,960 | +110,240 |
| `s3-qemu-browser-js` | 8,338,048 | 8,449,232 | +111,184 |

`p4-function-ev` and `-js` do not link the core and are unchanged. Both shipping images stay over 2.9 MiB under 12 MiB. The S3 keeps it on for now; leaving it off there would need a core feature (the owner's call). The P4 QEMU HTTPS test loads `testpages/webp.html` after the dashboard: 9 shown, 0 grey, 3.45 s in QEMU.

## Rerun

```sh
BOARD=s3-real MAP_REQUIRE="wi-fi mbedtls cert lwip lcd" scripts/build-s3-hello.sh
FEATURES=https-test MODES=https OUT_DIR="$PWD/out/qemu-s3-browser-https" scripts/qemu-s3-browser.sh
python3 scripts/map-attribution.py out/s3-real-esp32s3/firmware.map
```
