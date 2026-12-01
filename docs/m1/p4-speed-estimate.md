# P4 speed estimate in QEMU (before H1)

Roadmap node `plat-p4-speed-emulated`. Question: how fast will the engine be on the ESP32-P4, page by page and phase by phase, measured against H1's targets, before a board arrives? Date: 2026-11-30. Code: `crates/embedded-browser/src/bench.rs` (the suite, feature `bench`), `crates/embedded-browser/src/phase.rs` (the load-phase timers), board feature `speed`, `scripts/qemu-p4-speed-gate.py`, baseline `boards/p4-function-ev/speed-baseline.toml`.

**Everything here is an estimate.** The figures are QEMU instruction counts converted at an assumed 400 MHz and IPC 1.0–0.5, as in docs/m0/emulation-results.md and docs/js/quickjs-emulated.md. H1 on real hardware stays the gate.

## Short answer

| H1 target | estimate (400 MHz, IPC 1.0–0.5) | verdict (estimate only) |
|---|---|---|
| full frame ≤ 1 s (fallback 1–3 s, stop > 3 s) | **0.82–2.45 s** over the corpus. Dashboard 1.21–2.43 s, article 1.23–2.45 s | **1 s target at risk.** Dashboard and article miss it even at IPC 1.0; every page misses it at IPC 0.5. All pages stay inside the 3 s fallback |
| damage re-raster ≤ 100 ms (fallback ≤ 300 ms) | dashboard card **195–391 ms**; links 7–14 ms, article 20–40 ms, bigpage 31–62 ms, textpage 41–82 ms | **at risk.** The dashboard card, M0's case, is in the fallback range and past 300 ms at IPC 0.5. Small targets pass |
| drag scroll ≥ 20 fps (fallback ≥ 10 fps) | blit from the strip cache: 2–4 ms per frame. A frame that also rasterizes the band entering the cache: 37–231 ms. Mean over the drag: 14–98 ms (10–71 fps) | **The blit passes easily.** The device loop rasterizes one band per tick while scrolling, which puts the article at 10–20 fps on average, and its frames with a band at 4–9 fps |

- **Raster is the cost.** On every page a full frame costs more than the whole load (parse to layout): 327–491 M instructions against 25–507 M.
- **Damage cost seems to follow the bands it touches more than its pixels.** The dashboard card covers 55 k pixels (9 % of the screen) and costs 78 M instructions, 16 % of a full frame. The likely cause is that every band pays Blitz's scene walk for the whole page. That is not profiled yet.
- **The suite caught a re-cut, already fixed on main.** Before PR #36, a press on textpage (cut at 89 of 103 KB) re-cut the page and redrew the whole screen: 614 400 pixels and 355 M instructions (0.89–1.77 s). The symptom matches `eng-defect-cut-note-recut`, fixed in #36. On the merged tree the same press costs 16 M. The baseline is from the merged tree.
- **In the emulator, the malloc threshold of 256 aborts bigpage.** Small blocks fill the 596 KB of internal RAM, and a `pthread_mutex` allocation panics. The emulator's PSRAM shim does not set up the 96 KB internal reserve that real PSRAM init does, so the hardware may survive; it is an H1 watch item (roadmap `plat-p4-malloc-threshold`). The emulator image now uses threshold 0 (all mallocs try PSRAM first), as `boards/s3-qemu-browser` already does.

## Per page and phase

Instructions in millions (M) from `-icount shift=0`, then the time at 400 MHz with IPC 1.0 to 0.5. These are the committed baseline's figures.

| step | dashboard | article | links | bigpage | textpage |
|---|---|---|---|---|---|
| HTML bytes (shown) | 8.7 K | 40 K | 15 K | 656 K | 103 K (89 K, cut) |
| parse | 5.7 M · 14–28 ms | 7.0 M · 17–35 ms | 10.7 M · 27–53 ms | 190.6 M · 0.48–0.95 s | 44.7 M · 112–224 ms |
| style | 3.3 M · 8–16 ms | 3.9 M · 10–19 ms | 8.5 M · 21–43 ms | 55.5 M · 139–278 ms | 33.5 M · 84–168 ms |
| cut (`fit_page`) | 0.1 M · 0.3–0.5 ms | 2.6 M · 6–13 ms | 0.3 M · 1 ms | 70.1 M · 175–350 ms | 6.9 M · 17–35 ms |
| layout | 15.3 M · 38–77 ms | 125.0 M · 0.31–0.63 s | 38.2 M · 95–191 ms | 173.6 M · 0.43–0.87 s | 374.7 M · 0.94–1.87 s |
| load total (incl. the rest) | 24.6 M · 61–123 ms | 138.9 M · 0.35–0.69 s | 58.0 M · 145–290 ms | 507.2 M · 1.27–2.54 s | 461.9 M · 1.15–2.31 s |
| **full frame** (19 bands, RGB565) | **485.3 M · 1.21–2.43 s** | **490.7 M · 1.23–2.45 s** | 327.0 M · 0.82–1.63 s | 382.2 M · 0.96–1.91 s | 363.5 M · 0.91–1.82 s |
| cache fill (8 bands, idle ticks) | none (fits the screen) | 77.8 M | 118.6 M | 202.3 M | 112.6 M |
| press: restyle and relayout tick | 0.8 M · 2–4 ms | 0.8 M · 2–4 ms | 0.9 M · 2–4 ms | 2.6 M · 6–13 ms | 5.6 M · 14–28 ms |
| **press: damage re-raster** | **78.1 M · 195–391 ms** (55 k px) | 8.0 M · 20–40 ms (4.6 k px) | 2.8 M · 7–14 ms (0.9 k px) | 12.5 M · 31–62 ms (40 k px) | 16.4 M · 41–82 ms (40 k px) |
| drag: blit only (render) | n/a (does not scroll) | 0.8 M · 2–4 ms | 0.8 M · 2–4 ms | 0.8 M · 2–4 ms | 0.8 M · 2–4 ms |
| drag: fastest step | n/a | 0.8 M · 2–4 ms | 0.8 M · 2–4 ms | 0.8 M · 2–4 ms | 0.8 M · 2–4 ms |
| **drag: mean step** | n/a | **19.5 M · 49–98 ms** | 9.6 M · 24–48 ms | 5.7 M · 14–28 ms | 7.2 M · 18–36 ms |
| drag: slowest step (one band) | n/a | 46.2 M · 115–231 ms | 25.4 M · 64–127 ms | 14.7 M · 37–74 ms | 18.0 M · 45–90 ms |

- **Load:** layout dominates on text (article, textpage); bigpage spends most of its load in parse, cut and layout of a 656 KB page. Each load ran in one tick: the corpus has no external subresources (article's images are `data:` URLs).
- **Load has no H1 target.** bigpage and textpage take 1.2–2.5 s from bytes to a laid-out page, before the 0.9–1.9 s first frame.
- **Press:** what the user sees is the restyle tick plus the re-raster. The restyle is 2–28 ms; the re-raster dominates.
- **Drag:** a step is what a device loop does per frame: the touch move, a `tick` and a `render`. The tick rasterizes one band whenever the cache window gained one, which is every other 16 px step. The blit is the same 0.8 M on every page: 1024x600 RGB565 rows copied from the strips.
- **Host reference** (`cargo run -p measure --release -- speed`, x86_64, busy host): full frames take 20–31 ms there, and the P4 estimate is 30–120x that.

## Method

- **The suite** (`embedded_browser::bench`, feature `bench`) runs each page through the public `Browser` API, from memory (no network). Each step is timed with `Instant`, and nothing prints, sleeps or waits inside a timed step. Per page:
  1. **Load:** `load`, then `tick` until idle. Parse, style, cut and layout are summed over every resolve of the load by timers around `on_document`, `resolve_stylist`, `fit_page` and Blitz's `resolve` (`phase.rs`, compiled out without the feature). "Layout" includes any restyle the cut causes; the rest of the load is reported as `rest`.
  2. **Full frame:** the first `render_raw` after the load, which rasterizes every visible band (19 bands of 32 rows) into the strip cache, converts to RGB565 with dithering and copies to the framebuffer. The suite checks that it wrote all 614 400 pixels.
  3. **Cache fill:** idle ticks until the strip cache window is full (informative).
  4. **Press:** a touch down at the centre of the target, then one `tick` (restyle and relayout) and one `render_raw` (the damage). The suite fails if nothing was damaged. The corpus has no `:active` rules, so the suite adds one (`#target:active { background: #ffd54f }`) to the page's head at run time; the corpus files are unchanged. (At the end of the document it would be lost when the page is cut.)
     - Targets: a card on the dashboard (M0's highlight case), the first link on article and links (the suite adds an id to it), and the first heading on bigpage and textpage. Their first links are inline in long paragraphs, where the box centre misses the link.
  5. **Drag:** the same finger leaves the tap slop (this cancels the press), the cache refills, then 10 steps of 16 px (320 px/s at 20 fps), each a move, a `tick` and a `render_raw`. Reported: the mean, fastest and slowest step, and the blit (the render alone). A page that cannot scroll the whole 160 px (the dashboard) reports no drag figures.
- **Config:** the P4 defaults (`Config::default()`: 1024x600, 32-row bands, `page_heap` 9 MB), except a strip margin of 256 rows instead of 600. That is enough cache ahead of the drag and keeps the emulator run short. Only the cache fill depends on it.
- **Firmware:** `boards/p4-function-ev` with features `qemu js-bench speed` and no default features. The default `phase-log` feature (Blitz and vello_cpu printing their phase and frame times) would print inside the timed steps. The corpus pages are embedded with `include_str!`. The suite runs after the hello page and the JS suite, on its own thread with a 512 KB PSRAM stack.
- **Emulator image only:** the `speed` feature is off by default and no hardware image uses it. The hardware images (`measured-set`, `measured-set js-bench`) are built from the same features as before. `embedded-browser` is an optional dependency of the board, and its lock entries are additions only. The emulator image is 8 496 240 bytes, which is over the 8 MiB hardware budget; it has no size gate, and the factory partition is 14 MiB.
- **Main moved during this work** (PRs 31–36). Merging 31–35 moved every step by under 0.5 %. #36 (the styled cut waits for subresources, skips the cost walk when nothing layout-relevant changed, and no longer re-cuts its note) cut textpage's press from 355 M to 16 M and its layout by 8 %; the rest moved by under 0.3 % except the press restyle (10–22 % less). Cut and layout stay separate phases: `fit_page` is timed on its own and returns before layout when the first cut waits. The committed baseline is from the tree merged with #36.
- **Counting:** with `-icount shift=0`, QEMU advances guest time by 1 ns per executed instruction, so a guest microsecond is 1000 instructions, summed over both cores. The second core idles in `wfi`, which executes nothing, but tick interrupts count. Two local runs agreed within 0.1 % on every step (most to the microsecond).
- **Conversion:** 400 MHz at IPC 1.0 (in-order core, cache hits) to 0.5 (PSRAM and flash cache misses). The count does not include:
  - the panel push (MIPI-DSI);
  - touch input latency;
  - the network;
  - real PSRAM and flash latency beyond what IPC 0.5 covers. The strip cache, framebuffer and page heap are all in PSRAM.
- **Malloc threshold:** the emulator image sets `CONFIG_SPIRAM_MALLOC_ALWAYSINTERNAL=0` (`sdkconfig.defaults.qemu`). With the hardware default of 256, bigpage aborted in a `pthread_mutex` allocation once internal RAM was full of small blocks. That was in the emulator, whose PSRAM shim lacks the internal reserve real PSRAM init sets aside. The setting mostly moves blocks. It changed the JS counts by nothing, the hello page's paint by 0.1 % and the small allocation-heavy steps by up to 11 % (the dashboard's parse: 6.4 M with 256, 5.7 M with 0). On the device it means more PSRAM traffic, which IPC 0.5 is meant to cover.

## CI gate

- **`cross-p4`** builds the emulator image with `qemu js-bench speed` (replacing the former `qemu js-bench` image, so no extra build) and runs it in QEMU with `SPEED=1`. `scripts/qemu-p4-hello-blitz.sh` then runs `scripts/qemu-p4-speed-gate.py` over the serial log.
- **The gate fails** if a timed step of a page rose by more than 15 % over `boards/p4-function-ev/speed-baseline.toml` and by more than 0.5 M instructions (an absolute floor for the tiny steps), or if a page, a step or `speed: done` is missing, or if a page printed `FAIL`. Faster is never a failure.
- **Its table** (every step, baseline, change, time estimate) goes to the job summary and the `speed.md` artifact.
- **The baseline** comes from a local run. When a change is meant to cost more (or got cheaper and should hold the gain), regenerate it from the run's log:

  ```sh
  python3 scripts/qemu-p4-speed-gate.py boards/p4-function-ev/speed-baseline.toml serial.txt --write
  ```

- **Run time:** the hello page, the JS suite and the speed suite together took 28 s in QEMU on the CI runner (5.5 minutes on the busy local host).

## Open

- **H1:** every figure is an estimate. The IPC range is an assumption, and the panel push and real PSRAM latency are not in the count. The hardware gate decides.
- **Full frame:**
  - Profile where a frame's instructions go first (scene walk per band, vello_cpu, the RGBA to RGB565 conversion). Options if H1 confirms the risk: cull the scene once per frame rather than once per band, use taller bands for full frames, or skip the RGBA intermediate.
  - The 1 s target is about the first paint after a load. Scrolling and taps reuse the strips.
- **Damage re-raster:** a card costs a sixth of a frame, likely because each band it touches pays the scene walk. The same remedies as for the full frame apply.
- **Drag:** the device loop rasterizes a band in the same tick as a drag frame. Doing prefetch only when the frame has time left, or on the second core, would leave the 2–4 ms blit per frame.
- **`plat-p4-malloc-threshold`:** the hardware sdkconfig keeps `SPIRAM_MALLOC_ALWAYSINTERNAL=256`, which aborted bigpage in the emulator but may hold on hardware (internal reserve). CI no longer runs 256. If H1 shows the abort, threshold 0, as on the S3 board, is the likely fix. It is a platform change for the hardware image, not made here.

## Rerun

```sh
# Emulator image with JS and the speed suite (own target dir), then QEMU with an instruction count
MSYS_NO_PATHCONV=1 docker run --rm -v "$(pwd -W):/repo" -v eb-p4-cargo-registry:/opt/rust/cargo/registry \
  -v eb-p4-target-qemu:/tmp/eb-target -e FEATURES="qemu js-bench speed" -e NO_DEFAULT_FEATURES=1 \
  -e OUT_DIR=/repo/out/qemu -e ESP_IDF_SDKCONFIG_DEFAULTS="sdkconfig.defaults;sdkconfig.defaults.qemu" \
  eb-p4-build bash /repo/scripts/build-firmware.sh
EB_QEMU_IMAGE=eb-p4-build JS=1 SPEED=1 ICOUNT=0 TIMEOUT=2400 scripts/qemu-p4-hello-blitz.sh "$(pwd -W)/out/qemu/p4-function-ev-esp32p4"

# Host reference (real time)
cargo run -p measure --release -- speed
```
