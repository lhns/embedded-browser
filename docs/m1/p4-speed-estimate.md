# P4 speed estimate in QEMU (before H1)

Roadmap node `plat-p4-speed-emulated`. Question: how fast will the engine be on the ESP32-P4, page by page and phase by phase, measured against H1's targets, before a board arrives? Date: 2026-11-30. Code: `crates/embedded-browser/src/bench.rs` (the suite, feature `bench`), `crates/embedded-browser/src/phase.rs` (the load-phase timers), board feature `speed`, `scripts/qemu-p4-speed-gate.py`, baseline `boards/p4-function-ev/speed-baseline.toml`.

**Everything here is an estimate.** The figures are QEMU instruction counts converted at an assumed 400 MHz and IPC 1.0–0.5, as in docs/m0/emulation-results.md and docs/js/quickjs-emulated.md. H1 on real hardware stays the gate.

## Short answer

| H1 target | estimate (400 MHz, IPC 1.0–0.5) | verdict (estimate only) |
|---|---|---|
| full frame ≤ 1 s (fallback 1–3 s, stop > 3 s) | **0.81–2.40 s** over the corpus (was 0.82–2.45 s). Dashboard 1.20–2.40 s, article 0.84–1.67 s (was 1.23–2.45 s) | **1 s target at risk.** The dashboard still misses it at IPC 1.0 (box shadows, see "Raster speed"); the other pages pass at IPC 1.0 and miss at 0.5. All pages stay inside the 3 s fallback |
| damage re-raster ≤ 100 ms (fallback ≤ 300 ms) | dashboard card **171–343 ms** (was 195–391); links 3–7 ms, article 10–21 ms, bigpage 22–43 ms, textpage 29–58 ms | **at risk.** The dashboard card is still in the fallback range and past 300 ms at IPC 0.5. Small targets pass |
| drag scroll ≥ 20 fps (fallback ≥ 10 fps) | every drag frame is the blit: 2–4 ms (was a 14–98 ms mean, and 37–231 ms for frames with a band). The bands the drag brought into the cache are rasterized after the finger stops: 5 bands in 108–640 ms | **finger drag passes** (estimate). A drag longer than the cache margin shows background until the finger rests. Flings still rasterize a band per tick, so their frames are not measured as passing |

- **Raster is the cost.** On every page a full frame costs more than the whole load (parse to layout): 325–480 M instructions against 25–507 M.
- **Profiled (section "Raster speed"):** text pages spend 78–84 % of a P4 frame in the scene step, and on host most of the scene is vello_cpu's per-glyph work (hinting, outlines, strips), not Blitz's walk. The dashboard spends half its frame in fine raster, about 43 % of its raster in blurred box shadows painted under opaque cards. The 2026-12-01 changes removed waste without changing a pixel; the remaining levers are below our forks or change pixels.
- **The tables below "Per page and phase" are the first baseline (2026-11-30).** The current figures are in "Raster speed" and `speed-baseline.toml`.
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

## Raster speed (2026-12-01)

Roadmap node `eng-raster-speed`. The same suite. The frame and the press are now also split into Blitz's scene (with vello_cpu's flattening and binning, which run while the scene is encoded), vello_cpu's fine raster and the RGB565 conversion (`frame_scene_us`, `frame_fine_us`, `frame_convert_us`, the same for `tap_`; timers in `phase.rs`). P4 QEMU counts in millions of instructions. These are estimates only.

**Where a full frame went before:**

| page | frame | scene | fine | convert |
|---|---|---|---|---|
| dashboard | 485.3 | 206.5 | 246.5 | 29.7 |
| article | 490.8 | 411.3 | 47.0 | 29.9 |
| links | 327.0 | 270.9 | 24.5 | 29.0 |
| bigpage | 382.2 | 298.6 | 50.9 | 30.1 |
| textpage | 363.5 | 305.3 | 25.2 | 30.4 |

- **The suspicion was wrong in its detail.** Blitz already culls elements outside a band. Each band paid for text: every glyph of every paragraph that crossed the band went through vello_cpu. On the P4 the scene is 78–84 % of a text page's frame; on host (callgrind, all pages, SIMD) `draw_glyphs` was 86 % of the scene.
  - A scene built once per frame would not help. vello_cpu does its glyph work while the scene is encoded, so each band would replay it, and the cache would cost memory.
- **Dashboard:** callgrind with vello_cpu forced onto its scalar path, as on the P4, puts 43 % of the dashboard's raster in the blurred box-shadow painter (`BlurredRoundedRectFiller`, `powf` included).
  - Blitz draws an opaque box's outer shadow unclipped, so the blur is computed under the whole card and then covered.
  - The card press is 51 % shadow on the same profile.
- **The press paid for a new renderer for each damage size.** The renderer was rebuilt whenever the canvas size changed (a damage rect, a fixed box, back to a band), which threw away vello's hinting and outline caches.

**Changes.** All are pixel-identical: the host goldens regenerate unchanged, and an exact dump of every corpus page matches main bit for bit, drag and rest frames included.

1. **Glyph cull (Blitz fork):** glyph runs whose conservative ink box misses the canvas are not drawn (ADR 0009 amendment). The article's scene dropped from 411 to 262 M.
2. **One renderer**, resized instead of rebuilt (`ImageRenderer::resize` keeps the caches). The dashboard press dropped from 78 to 69 M.
3. **RGB565 conversion by tables** (8 KB of static data; `convert_row`, tested against `to_rgb565` for every input). The RGBA canvas is no longer cleared, since vello_cpu overwrites all of it. Conversion dropped from 30 to 22 M per frame.
4. **Drag:**
   - A `tick` in which the finger moved the page since the previous tick is a frame, and only blits.
   - The bands entering the cache window are rasterized by the ticks after the finger stops, or by a tick between frames with no move, one band per tick.
   - A fling (finger up) still rasterizes one band per tick, as before. Otherwise a flick past the cache would leave the whole screen to the first render at rest (up to a full frame); `a_fling_past_the_cache_keeps_filling_one_band_per_tick` checks this. Fling frames that carry a band are therefore as slow as drag frames were.
   - `Config::scroll_raster_budget_us` (default 0) lets a moving tick rasterize a band when the last band took at most that long, for a loop with time to spare.
   - The suite reports the catch-up as `drag_catchup_us` and `drag_catchup_bands`.

**Before and after** (millions of instructions, then the time at 400 MHz with IPC 1.0–0.5):

| page | full frame | press re-raster | drag frame (mean / slowest) | catch-up after the drag |
|---|---|---|---|---|
| dashboard | 485.3 → **479.7** · 1.20–2.40 s | card 78.1 → **68.5** · 171–343 ms | n/a | n/a |
| article | 490.7 → **334.5** · 0.84–1.67 s | 8.0 → **4.1** · 10–21 ms | 19.5 / 46.2 → **0.8 / 0.8** · 2–4 ms | 127.9 (5 bands) · 0.32–0.64 s |
| links | 327.0 → **325.5** · 0.81–1.63 s | 2.8 → **1.3** · 3–7 ms | 9.6 / 25.4 → **0.8 / 0.8** | 79.4 · 0.20–0.40 s |
| bigpage | 382.2 → **324.5** · 0.81–1.62 s | 12.5 → **8.6** · 22–43 ms | 5.7 / 14.7 → **0.8 / 0.8** | 43.1 · 108–215 ms |
| textpage | 363.5 → **337.8** · 0.84–1.69 s | 16.4 → **11.6** · 29–58 ms | 7.2 / 18.0 → **0.8 / 0.8** | 57.4 · 143–287 ms |

After the changes, scene / fine / convert per frame: dashboard 207 / 247 / 24, article 262 / 47 / 24, links 276 / 24 / 24, bigpage 247 / 51 / 25, textpage 286 / 25 / 25.

- **Memory:** there is no scene cache. There is still one renderer, whose caches now survive a size change, plus 8 KB of static conversion tables in flash. A 1 KB table that leaves an add and a compare per channel cost 15 M instructions per frame more on the P4. Heap-cap, main to this change: the worst case rose by 0.01 MB engine (11.51 to 11.52 MB) and 0.02 MB device (15.13 to 15.15 MB), since the renderer's caches survive a damage rect. Pages with much text off the bands got cheaper, because fewer glyphs pass through vello's caches: heap-cap-pre 8.81 to 6.32 MB, heap-cap-inline 9.17 to 7.94, heap-cap-prose 10.02 to 9.42.
- **Links barely moved.** Each list item is its own inline root, which Blitz already culled, so its cost is the visible glyphs themselves.

**Open levers:**
- **Dashboard shadows**, the largest (43 % of its raster on the scalar profile, a ring around each box stays). Done in the follow-up below (owner decision): the Blitz fork draws an opaque box's blurred shadow only around a whole-pixel hole under its background.
  - Host scalar counts: dashboard frame −15 %, card press −36 % on top of the renderer change.
  - It is not bit-exact. vello_cpu's shadow painter accumulates its position from the start of each span, so the clip seams move rare pixels by one RGB565 step: 3 pixels of 1.8 M on a synthetic shadow page, none in the corpus.
- **Per-glyph cost:** vello_cpu reruns hinting and strip generation for every glyph it draws.
  - Its glyph atlas (`set_glyph_caching`) changes the goldens.
  - A cache of hinted outlines would be exact, but it belongs in glifo or vello_cpu, outside our forks.
- **Taller bands** would cut the glyphs drawn twice at band edges, but they change pixels: a band and a full canvas round glyph edges differently.

### Follow-up: the shadow hole (owner decision 2026-12-01)

The owner accepted the shadow shortcut: Blitz fork `97958da9` (ADR 0009 amendment). The corpus goldens, host and S3 QEMU, are unchanged; on a synthetic page of 60 shadowed boxes at fractional positions, 3 of 1.8 M pixels move by one RGB565 step. P4 counts (estimates): dashboard frame 479.7 → 421.1 M (1.05–2.11 s), fine raster 246.5 → 181.2 M; card press 68.5 → 48.2 M (121–241 ms). The other pages do not change. The baseline is regenerated.

## Effects (2026-12-01)

Roadmap node `eng-paint-fidelity-effects`; the rules are ADR 0015 (exact, invisible, visible tiers). These are P4 QEMU estimates.

**The effects page** (`testpages/effects.html`, new in the suite and the baseline) has the following:
- tiles with 32 px blurred shadows;
- a glowing text shadow;
- radial and three-stop linear gradients;
- group opacity over overlapping and over separate children;
- a translucent bar with a 48 px shadow;
- a 200 ms background transition on the pressed tile.

The suite now steps a transition to its end and gates the mean cost of a frame: `tap_anim_frame_us`, plus `tap_anim_frames`, `tap_anim_px` and `tap_anim_span`. `effects-simplified` is the same page with `PaintQuality::Simplified`.

**Where it went** (scalar callgrind on host, effects page):
- Blurred shadows: 56 % of a full frame and 62 % of each transition frame.
- Gradients: 8 %.
- Opacity layers: 1.5–3.6 %.
- Text shadows: 1.5 %.

Only shadows and transitions were worth optimising. Opacity layers, gradients and text shadows do not show up, so they are left as they are.

**Before the changes**, each transition frame re-rastered the tile's whole visual rect, its 48 px shadow reach included (82 k px). That cost 118 M per frame, so only 3 frames fit into the 200 ms transition.

**Changes:**
1. **Damage narrowing** (engine, invisible tier):
   - A restyled box with a shadow or outline repaints only its border box, when the box kept its place and what it paints outside the border box. "Outside" is a hash of its shadows, its outline and its colour.
   - A canvas that cuts through a blur rounds a few pixels one step differently. On the effects press: 13 frames, largest step 1, 8 476 differing pixels summed over the frames, of about 35 k damaged per frame.
   - Boxes without a shadow or outline keep their damage as before.
2. **Shadow cross** (Blitz fork `c8f0e2a2`, invisible tier): the hole under an opaque box is now a cross, so only the corner squares stay under the blur.
   - Against the exact path, over three frames per page: 120 differing pixels on effects and 66 on the synthetic shadow page, both at most one step. The corpus pages do not change.
   - For comparison, the single hole differed by 6 and 3 pixels.
3. **`PaintQuality::Simplified`** (visible tier, off by default): a user-agent sheet sets `box-shadow`, `text-shadow`, `transition` and `animation` to none. Its goldens are `dashboard-simplified.png` and `effects-simplified.png`, for the owner to look at.

**Before and after** (millions of instructions; time at 400 MHz, IPC 1.0–0.5):

| step | before | after |
|---|---|---|
| dashboard full frame | 421.1 | **385.2** · 0.96–1.93 s |
| dashboard card press | 48.2 | **34.9** · 87–174 ms |
| effects full frame | 545.4 | **510.0** · 1.27–2.55 s |
| effects transition frame | about 118 (3 frames in 200 ms) | **26.7** · 67–133 ms (9 frames) |
| effects full frame, simplified | n/a | **206.3** · 0.52–1.03 s |
| effects press, simplified (no transition) | n/a | **18.3** · 46–92 ms |

- **Memory:** no cache. The engine keeps one hash per box with a shadow or outline (a few dozen on these pages). Heap-cap is green.
- **Open:** the remaining shadow cost is the outer ring and the corners on first paint. Approximating it, for example with a cached corner or a blur at lower resolution, would mean porting vello's shadow field and adding a cache that costs heap and flash. Not done.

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

## Body reloads from a store (`js-reload`, 2026-12-04)

Until now nothing in this suite read an evicted function body back from a store: the board mounts no store, the JS suite's corpus runs keep their blobs in RAM and evict only after their last call, and no `js:` line is gated. The changes planned in docs/js/code-to-store.md change what a body's record holds and what a reload rebuilds, so they need a gate on exactly that.

- **The case** (`crates/embedded-browser-js/src/bench/reload.rs`, run by the JS suite in lazy builds): a script of 600 functions compiled through an in-RAM `BlobStore` that pins, with a secret, so its bytecode is kept in the store and every body read is MAC-checked as from a card (without the card's I/O). Their records average about 570 B with about 18 atoms each that no other function uses, a tagged template in every third (half held by the page, half not) and a nested function in every fourth: shaped on the code census. No async functions or generators: today they are never evicted.
- **Measured:** every function is called once, then a pass with every body resident (`warm_us`) and a pass after evicting all of them (753 bodies read again); `reload_us` is the difference, so the functions' own run time is left out. The line also gives `bodies`, the record `bytes` read, and the time per body (`body_ns`) and per KiB (`kb_ns`).
- **Gated:** `reload_us` and `warm_us` of page `js-reload` with a **5 %** limit (`PAGE_MAX_RISE` in the gate script) instead of 15 %, and the 0.5 M floor. The workload is fixed, so `reload_us` is the time per body; per KiB is reported but not gated, since moving bytes into the record makes records longer and can make the time per KiB fall while a reload gets slower.
- **Baseline history:** 18 189 before the stub/record mechanism; chunk 1 (#133) measured 18 766 (+3.2 %) under the old baseline. With names in the record on for the P4 (owner decision 2026-12-07, #137) it was re-written to 30 554 (+68 % on 18 189; body_ns 40 576), the cost accepted for 0.55 MB at the peak.
- **Baseline:** the `[js-reload]` section was added by hand from the CI run (`--write` would rewrite every page).
- **First P4 figures** (QEMU instruction counts, 1 us = 1000 instructions): 753 bodies and 429 623 B of records read again per pass. `reload_us` = 18 189 (18.2 M instructions): **24.2 k instructions per body and 43.4 k per KiB**, 45 to 91 us per body at 400 MHz and IPC 1.0 to 0.5. The resident pass (`warm_us`) is 21 550. 5 % of `reload_us` is 0.91 M, above the 0.5 M floor.

## Open

- **H1:** every figure is an estimate. The IPC range is an assumption, and the panel push and real PSRAM latency are not in the count. The hardware gate decides.
- **Full frame:**
  - Profile where a frame's instructions go first (scene walk per band, vello_cpu, the RGBA to RGB565 conversion). Options if H1 confirms the risk: cull the scene once per frame rather than once per band, use taller bands for full frames, or skip the RGBA intermediate.
  - The 1 s target is about the first paint after a load. Scrolling and taps reuse the strips.
- **Damage re-raster:** a card costs a sixth of a frame, likely because each band it touches pays the scene walk. The same remedies as for the full frame apply.
- **Drag:** done 2026-12-01 ("Raster speed"). Drag frames only blit, and the cache catches up after the finger stops. A drag past the cache margin shows background until then; the second core could fill it during the drag. Flings still rasterize one band per tick.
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
