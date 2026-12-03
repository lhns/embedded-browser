# embedded-browser

A web renderer for ESP32 touch panels, built on Servo components (Stylo, html5ever) via [Blitz](https://github.com/DioxusLabs/blitz). Rust, ESP-IDF std targets.

## Status (2026-12-01)

Everything runs on the host and in emulators; **nothing has been flashed to a real board yet** (the hardware gate H1 waits for a P4 board, see the [roadmap](docs/roadmap.md)).

Works on the host (simulator, golden-image tests, `heap-cap` gate in CI):
- Server-rendered HTML/CSS pages through Blitz, drawn in 32 px RGB565 bands with damage tracking, touch scrolling with a strip cache, taps, links, forms, back, and an on-screen keyboard.
- Page caps: pages too big for the heap are cut short with a note, not rejected ([docs/m1/truncate.md](docs/m1/truncate.md)). The P4 tier (12 MB engine heap) and the S3 tier (4 MB, the S3 board's config) are gated in CI; the S3 tier shows dashboards and link lists whole and cuts articles earlier (`article.html` at 32 of 39 KB) ([docs/m1/heap.md](docs/m1/heap.md)).
- Networking in the core, so every `Net` adapter gets it: gzip/deflate decoding, redirects, cookies (including a public-suffix table), an HTTP cache and `back()` through an optional `BlobStore`. API: [docs/api.md](docs/api.md).

JavaScript:
- QuickJS-ng (via `rquickjs`) builds into the P4 and S3 firmware and meets the J1 targets in QEMU; speed on the chips is an estimate until H1 ([docs/js/quickjs-emulated.md](docs/js/quickjs-emulated.md)).
- The script host (J2: DOM facade, events, same-origin fetch, streams; [docs/js/j2-design.md](docs/js/j2-design.md), ADR 0011) is in progress: the script hook in the core, the stream API on `Net` and the QuickJS host have landed; the remaining chunks are open.

Emulator only, untested on hardware: the P4 and S3 firmware (`boards/`), the ESP adapters (`EspNet`, `EspLcdPanel`), touch on a real panel, timings (P4 numbers are QEMU instruction counts and estimates), real PSRAM use, Wi-Fi and TLS on the device (HTTPS runs in QEMU; the images as they would ship build in CI at about 8.2 MiB of the 12 MiB budget, [docs/plat/firmware-size.md](docs/plat/firmware-size.md)).

## Scope

- Server-rendered HTML/CSS pages render, with touch scrolling, taps, links and simple forms; small scripts (custom dashboards, Tasmota, ESPHome v1, htmx) are the J2 target.
- JS single-page apps will not work. Home Assistant is planned through a remote mode (a VNC-style client talking to a companion browser), not on-device, because Blitz has no shadow DOM or custom elements. Remote mode bypasses this renderer and is still only proposed (ADR 0004).
- Excluded: canvas, video, shadow DOM.

## Target boards and memory tiers

| Tier | Board | Display | PSRAM |
|---|---|---|---|
| First | ESP32-P4 (Function-EV, Guition JC1060P470) | 1024x600 DSI, GT911 touch | 32 MB |
| Later | ESP32-S3-BOX-3 | SPI | 8 MB |
| Later | ESP32-S3 7" | 800x480 RGB, GT911 touch | 8 MB |

The S3 8 MB tier needs a peak heap of about 4 MB or less; larger pages are cut short there. No boards are on hand yet, so everything so far is host measurement and emulation.

## Layout

- `crates/embedded-browser`: engine-neutral core (no ESP dependencies)
- `crates/embedded-browser-assets`: fonts, UA stylesheet, ICU data
- `crates/embedded-browser-sim`: host simulator
- `crates/embedded-browser-js`: QuickJS-ng script host and the JS measurement harness
- `crates/embedded-browser-esp`: ESP-IDF adapters (network, panel), outside the host workspace
- `tools/measure`: heap and raster measurement; `tools/js-spike`, `tools/js-bakeoff`: M0 JS experiments
- `boards/`: per-board firmware, outside the host workspace

## Docs

- [Architecture decisions](docs/adr/README.md)
- [Core API](docs/api.md)
- [Roadmap](docs/roadmap.md), generated from `docs/roadmap/nodes.yaml`

## License

MIT OR Apache-2.0. Stylo stays unmodified under MPL-2.0. See ADR 0005.
